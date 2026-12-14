//! DASH indirme motoru: manifest → segmentler → birleşik dosya.
//!
//! `crate::dash` manifesti saf olarak çözer; bu modül ağ işini yapar.
//! Ses ve video ayrı akışlardaysa **iki dosya** üretilir (birleştirme ffmpeg
//! gerektirir); çağıran taraf bunu kullanıcıya söyler.

use super::fetch::{fetch_bytes, fetch_range};
use super::http::RequestHeaders;
use super::{CancelToken, RateLimiter};
use crate::dash::{self as manifest, DashTrack, TrackKind};
use futures_util::StreamExt;
use reqwest::Client;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::{Mutex, Notify};

/// Aynı anda indirilecek segment sayısı.
pub const SEGMENT_CONCURRENCY: usize = 6;
/// Tek segment için üst sınır (bozuk manifest diskleri doldurmasın).
const MAX_SEGMENT_BYTES: u64 = 512 * 1024 * 1024;
/// Sıralama tamponundaki (henüz yazılamayan) bayt bütçesi: 64 MiB.
/// Gerekçe: tipik DASH segmentleri birkaç MiB; 64 MiB kabaca erken segment
/// gecikirken birikebilecek ~10-20 segmenti RAM'de tutar ama sınırsız
/// birikmeyi keser. Yazılacak sıradaki segment bütçeye bakılmadan her
/// zaman kabul edilir, böylece ilk segment geç gelse bile ilerleme sürer
/// (kilitleme yok); tek başına bütçeyi aşan dev segment de kabul edilir.
pub const PENDING_BYTE_BUDGET: u64 = 64 * 1024 * 1024;

/// Sıralama tamponu durumu: yazılmayı bekleyen toplam bayt + sıradaki indeks.
#[derive(Debug, Default)]
struct PendingBudget {
    pending_bytes: u64,
    next_to_write: usize,
}

/// Bir tamamlanan segment tampona girmeden önce bütçe kapısından geçer mi?
/// Saf karar: sıradaki segment her zaman geçer (ilerleme güvencesi);
/// tampon boşsa tek segment her zaman geçer (dev segment kilitlenmesin);
/// yoksa toplam bütçeyi aşmamalı.
fn budget_admits(pending_bytes: u64, chunk_len: u64, is_next_to_write: bool) -> bool {
    is_next_to_write
        || pending_bytes == 0
        || pending_bytes.saturating_add(chunk_len) <= PENDING_BYTE_BUDGET
}

/// Tamamlanan segmenti bütçe doluyken bekletir; yazıcı tamponu boşalttıkça
/// (ve sıradaki segment değişince) haberdar olur. İptalde hemen döner:
/// bekleyen görev yazıcıyı kilitlemez.
async fn await_pending_budget(
    budget: &Arc<Mutex<PendingBudget>>,
    notify: &Arc<Notify>,
    index: usize,
    chunk_len: u64,
    cancel: &CancelToken,
) -> Result<(), DashError> {
    loop {
        // `notified` önce kurulup etkinleştirilir; kontrolle yarışta
        // bildirim kaçırılmaz (tokio Notify deseni).
        let notified = notify.notified();
        tokio::pin!(notified);
        let _ = notified.as_mut().enable();
        {
            let mut state = budget.lock().await;
            if budget_admits(state.pending_bytes, chunk_len, index == state.next_to_write) {
                state.pending_bytes = state.pending_bytes.saturating_add(chunk_len);
                return Ok(());
            }
        }
        tokio::select! {
            _ = cancel.cancelled() => return Err(DashError::Cancelled),
            _ = &mut notified => {}
        }
    }
}

#[derive(Debug)]
pub enum DashError {
    Cancelled,
    Message(String),
}

impl std::fmt::Display for DashError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DashError::Cancelled => write!(f, "İndirme iptal edildi"),
            DashError::Message(text) => write!(f, "{text}"),
        }
    }
}

/// Manifest özeti: kaç akış, kaç segment, tahmini boyut yok (bilinmiyor).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashProbe {
    pub video_id: Option<String>,
    pub audio_id: Option<String>,
    pub segments: usize,
    pub height: Option<u64>,
    /// Ses ayrı akışta mı? (kullanıcıya söylenir)
    pub separate_audio: bool,
}

/// MPD'yi indirip seçilecek akışları raporlar.
pub async fn probe(
    client: &Client,
    mpd_url: &str,
    headers: RequestHeaders<'_>,
) -> Result<DashProbe, String> {
    let parsed = load_manifest(client, mpd_url, headers).await?;
    let (video, audio) = manifest::pick_tracks(&parsed, None);
    Ok(DashProbe {
        video_id: video.as_ref().map(|track| track.id.clone()),
        audio_id: audio.as_ref().map(|track| track.id.clone()),
        segments: video
            .as_ref()
            .map(|track| track.segments.len())
            .unwrap_or(0),
        height: video.as_ref().and_then(|track| track.height),
        separate_audio: video.is_some() && audio.is_some(),
    })
}

async fn load_manifest(
    client: &Client,
    mpd_url: &str,
    headers: RequestHeaders<'_>,
) -> Result<manifest::DashManifest, String> {
    let bytes = fetch_bytes(client, mpd_url, headers, Some(16 * 1024 * 1024)).await?;
    let text = String::from_utf8_lossy(&bytes).to_string();
    manifest::parse_mpd(&text, mpd_url)
}

/// Bir akışı indirir: init + segmentler → `output` dosyası.
///
/// Geçici dosya **indirme kimliğine ve akışa özgüdür**
/// (`<hedef>.<owner>.hydra-tmp`; eski `{kök}.part` adı aynı adlı iki
/// indirmede çakışırdı). Hedef adı indirme **sonunda**
/// `util::publish_unique_file` ile atomik sahiplenilir; dönen yol
/// gerçekten yayınlanan hedeftir ("ad (1).ext" olabilir). Her hata
/// yolunda (iptal dahil) geçici dosya silinir.
#[allow(clippy::too_many_arguments)]
async fn download_track(
    client: &Client,
    track: &DashTrack,
    headers: RequestHeaders<'_>,
    output: &Path,
    owner: &str,
    cancel: &CancelToken,
    limiter: &RateLimiter,
    progress: &(impl Fn(usize, usize, u64) + Send + Sync),
) -> Result<(u64, PathBuf), DashError> {
    let temp = crate::util::temp_path_for(output, owner);
    let result = download_track_inner(
        client, track, headers, output, &temp, cancel, limiter, progress,
    )
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&temp).await;
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn download_track_inner(
    client: &Client,
    track: &DashTrack,
    headers: RequestHeaders<'_>,
    output: &Path,
    temp: &Path,
    cancel: &CancelToken,
    limiter: &RateLimiter,
    progress: &(impl Fn(usize, usize, u64) + Send + Sync),
) -> Result<(u64, PathBuf), DashError> {
    use tokio::io::AsyncWriteExt;

    let mut file = tokio::fs::File::create(&temp)
        .await
        .map_err(|e| DashError::Message(format!("dosya oluşturulamadı: {e}")))?;
    let mut total = 0u64;

    // Init parçası (fMP4 başlığı) önce yazılır.
    if let Some(init) = &track.init {
        let bytes = fetch_range(
            client,
            &init.url,
            headers,
            init.range.unwrap_or((0, None)),
            None,
        )
        .await
        .map_err(DashError::Message)?;
        limiter.consume(bytes.len() as u64).await;
        file.write_all(&bytes)
            .await
            .map_err(|e| DashError::Message(format!("init yazılamadı: {e}")))?;
        total += bytes.len() as u64;
    }

    let done = Arc::new(AtomicU64::new(0));
    let written = Arc::new(AtomicU64::new(0));
    // Bayt bütçesi durumu (P5): tamamlanan segmentler bu kapıdan geçmeden
    // sıralama tamponuna giremez; erken segment gecikirse sonrakiler
    // sınırsız birikmek yerine bekler.
    let budget = Arc::new(Mutex::new(PendingBudget::default()));
    let budget_notify = Arc::new(Notify::new());
    let count = track.segments.len();

    // Segmentler paralel indirilir, ama **sırayla** diske yazılır: DASH segmentleri
    // birbirine bağımlı olabilir, sıra bozulursa dosya bozulur.
    let mut pending: std::collections::BTreeMap<usize, Vec<u8>> = std::collections::BTreeMap::new();
    let mut next_to_write = 0usize;

    // İş listesi sahiplenilmiş (owned): async bloklarda ödünç referans taşımıyoruz.
    // Aksi hâlde `&PathBuf`/`&RequestHeaders` yakalanınca future `Send` olmuyor.
    let jobs: Vec<(usize, String, Option<crate::dash::ByteRange>)> = track
        .segments
        .iter()
        .enumerate()
        .map(|(index, segment)| (index, segment.url.clone(), segment.range))
        .collect();
    let referer = headers.referer.map(|value| value.to_string());
    let cookie = headers.cookie.map(|value| value.to_string());
    // Ek başlıklar da sahiplenilir taşınır (segment işlerine aynen gitmeli).
    let extra: Option<Vec<(String, String)>> = headers.extra.map(|list| list.to_vec());

    let results = futures_util::stream::iter(jobs.into_iter().map(|(index, url, range)| {
        let client = client.clone();
        let range = range.unwrap_or((0, None));
        let cancel: &CancelToken = cancel;
        let limiter: &RateLimiter = limiter;
        let done = done.clone();
        let written = written.clone();
        let budget = budget.clone();
        let budget_notify = budget_notify.clone();
        let referer = referer.clone();
        let cookie = cookie.clone();
        let extra = extra.clone();
        let progress = &progress;
        async move {
            if cancel.is_cancelled() {
                return Err(DashError::Cancelled);
            }
            let headers =
                RequestHeaders::with_extra(referer.as_deref(), cookie.as_deref(), extra.as_deref());
            let bytes = fetch_range(&client, &url, headers, range, Some(MAX_SEGMENT_BYTES))
                .await
                .map_err(DashError::Message)?;
            limiter.consume(bytes.len() as u64).await;
            let finished = done.fetch_add(1, Ordering::Relaxed) as usize + 1;
            let so_far =
                written.fetch_add(bytes.len() as u64, Ordering::Relaxed) + bytes.len() as u64;
            progress(finished, count, so_far);
            // Tampon bütçesi: doluysa bu segment yazıcı boşaltana kadar
            // bekler (bellekte yalnız bu görev tutar; yeni indirme
            // başlayamaz çünkü eşzamanlılık sınırı dolu kalır).
            await_pending_budget(&budget, &budget_notify, index, bytes.len() as u64, cancel)
                .await?;
            Ok::<(usize, Vec<u8>), DashError>((index, bytes))
        }
    }))
    .buffer_unordered(SEGMENT_CONCURRENCY);

    let mut stream = Box::pin(results);
    while let Some(result) = stream.next().await {
        let (index, bytes) = result?;
        pending.insert(index, bytes);
        // Yazılabildiği kadarını sırayla yaz.
        while let Some(chunk) = pending.remove(&next_to_write) {
            file.write_all(&chunk)
                .await
                .map_err(|e| DashError::Message(format!("segment yazılamadı: {e}")))?;
            total += chunk.len() as u64;
            next_to_write += 1;
            // Bayt bütçesi: yazılan segmentin payını düş, sıradakini ilerlet.
            {
                let mut state = budget.lock().await;
                state.pending_bytes = state.pending_bytes.saturating_sub(chunk.len() as u64);
                state.next_to_write = next_to_write;
            }
        }
        // Bekleyen indirme görevlerini uyandır (yeni sıradaki segment
        // bütçeye bakılmadan geçebilir, boşalan pay başkalarına yer açar).
        budget_notify.notify_waiters();
    }
    file.flush()
        .await
        .map_err(|e| DashError::Message(format!("diske yazılamadı: {e}")))?;
    drop(file);
    // Hedef adi burada, atomik sahiplenmeyle secilir: onceden secilmis
    // bir yol yazilmaz, ayni adli baska indirme ezilmez.
    let parent = output.parent().unwrap_or_else(|| Path::new("."));
    let desired = output
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("download");
    let published = crate::util::publish_unique_file(parent, desired, temp)
        .map_err(|e| DashError::Message(format!("dosya taşınamadı: {e}")))?;
    Ok((total, published))
}

/// İndirme sonucu: oluşan dosyalar (video önce).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DashOutput {
    pub video: Option<PathBuf>,
    pub audio: Option<PathBuf>,
    pub video_bytes: u64,
    pub audio_bytes: u64,
    /// Seçilen akışın yüksekliği (varsa).
    pub height: Option<u64>,
}

/// MPD'yi indirir, seçilen (ya da en iyi) video (+ varsa otomatik ses)
/// akışını indirir.
///
/// `chosen_format` `dash:{adaptation}/{repId}` şemasında (`crate::dash`)
/// bir seçim olabilir; bozuk/uyumsuzsa otomatik en yüksek bant seçilir —
/// ses her durumda otomatik eşleşir. `stem` çıktı dosya köküdür; uzantı
/// mime'a göre seçilir. `owner` indirme kimliğidir: akış başına ayrı
/// kimlikli geçici dosya adları bundan türetilir.
#[allow(clippy::too_many_arguments)]
pub async fn download<P>(
    client: &Client,
    mpd_url: &str,
    headers: RequestHeaders<'_>,
    out_dir: &Path,
    stem: &str,
    owner: &str,
    chosen_format: Option<&str>,
    cancel: &CancelToken,
    limiter: &RateLimiter,
    progress: P,
) -> Result<DashOutput, DashError>
where
    P: Fn(usize, usize, u64) + Send + Sync,
{
    let parsed = load_manifest(client, mpd_url, headers)
        .await
        .map_err(DashError::Message)?;
    let (video, audio) = manifest::pick_tracks(&parsed, chosen_format);
    if video.is_none() && audio.is_none() {
        return Err(DashError::Message("MPD'de indirilebilir akış yok.".into()));
    }

    let extension = |track: &DashTrack| -> &'static str {
        let mime = track.mime.to_ascii_lowercase();
        match (track.kind, mime.contains("webm")) {
            (TrackKind::Video, true) => "webm",
            (TrackKind::Video, false) => "mp4",
            (TrackKind::Audio, true) => "weba",
            (TrackKind::Audio, false) => "m4a",
        }
    };

    let mut output = DashOutput {
        video: None,
        audio: None,
        video_bytes: 0,
        audio_bytes: 0,
        height: video.as_ref().and_then(|track| track.height),
    };

    if let Some(track) = &video {
        let path = out_dir.join(format!("{stem}.{}", extension(track)));
        let video_owner = format!("{owner}-video");
        let (bytes, published) = download_track(
            client,
            track,
            headers,
            &path,
            &video_owner,
            cancel,
            limiter,
            &progress,
        )
        .await?;
        output.video_bytes = bytes;
        output.video = Some(published);
    }
    if let Some(track) = &audio {
        let path = out_dir.join(format!("{stem}.ses.{}", extension(track)));
        let silent = |_done: usize, _total: usize, _bytes: u64| {};
        let audio_owner = format!("{owner}-audio");
        let (bytes, published) = download_track(
            client,
            track,
            headers,
            &path,
            &audio_owner,
            cancel,
            limiter,
            &silent,
        )
        .await?;
        output.audio_bytes = bytes;
        output.audio = Some(published);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uzanti_mime_gore_secilir() {
        // `download` içindeki kapalı fonksiyonun kuralını burada doğruluyoruz.
        let pick = |kind: TrackKind, mime: &str| -> &'static str {
            let mime = mime.to_ascii_lowercase();
            match (kind, mime.contains("webm")) {
                (TrackKind::Video, true) => "webm",
                (TrackKind::Video, false) => "mp4",
                (TrackKind::Audio, true) => "weba",
                (TrackKind::Audio, false) => "m4a",
            }
        };
        assert_eq!(pick(TrackKind::Video, "video/mp4"), "mp4");
        assert_eq!(pick(TrackKind::Video, "video/webm"), "webm");
        assert_eq!(pick(TrackKind::Audio, "audio/mp4"), "m4a");
        assert_eq!(pick(TrackKind::Audio, "audio/webm"), "weba");
    }

    #[test]
    fn butce_sabiti_64_mib_olarak_sabitli() {
        assert_eq!(PENDING_BYTE_BUDGET, 64 * 1024 * 1024);
        // Tek segment butceyi asarsa bile sistem kurulu kalmali (MAX_SEGMENT_BYTES >= butce);
        // sabitler arasi iliski derleme zamaninda test amacli runtime assert yerine:
        const _: () = assert!(PENDING_BYTE_BUDGET <= MAX_SEGMENT_BYTES);
    }

    #[test]
    fn butce_karari_siradakini_ve_bos_tamponu_her_zaman_gecirir() {
        // Sıradaki segment bütçe ne olursa olsun geçer (ilerleme güvencesi).
        assert!(budget_admits(u64::MAX, 1, true));
        assert!(budget_admits(PENDING_BYTE_BUDGET, u64::MAX, true));
        // Boş tampon tek başına dev segmenti de alır (kilitlenme olmasın).
        assert!(budget_admits(0, u64::MAX, false));
        // Tam sınır: sığan geçer, taşan bekler.
        assert!(budget_admits(PENDING_BYTE_BUDGET - 10, 10, false));
        assert!(!budget_admits(PENDING_BYTE_BUDGET - 10, 11, false));
        assert!(!budget_admits(PENDING_BYTE_BUDGET, 1, false));
        // Taşma saturating: MAX + MAX paniklemez, yine de reddeder.
        assert!(!budget_admits(u64::MAX, u64::MAX, false));
        assert!(budget_admits(5, 0, false));
    }

    #[test]
    fn ilk_segment_gecikse_bile_sira_korumali_ilerleme_surur() {
        use std::collections::BTreeMap;

        fn drain(
            pending: &mut BTreeMap<usize, u64>,
            pending_bytes: &mut u64,
            next_to_write: &mut usize,
            written: &mut Vec<usize>,
        ) {
            while let Some(len) = pending.remove(next_to_write) {
                *pending_bytes -= len;
                written.push(*next_to_write);
                *next_to_write += 1;
            }
        }

        let chunk = PENDING_BYTE_BUDGET / 2;
        let mut pending: BTreeMap<usize, u64> = BTreeMap::new();
        let mut pending_bytes = 0u64;
        let mut next_to_write = 0usize;
        let mut written: Vec<usize> = Vec::new();

        // Segment 1 ve 2 önce tamamlanır: bütçeye ikisi de sığar.
        assert!(budget_admits(pending_bytes, chunk, false));
        pending.insert(1, chunk);
        pending_bytes += chunk;
        assert!(budget_admits(pending_bytes, chunk, false));
        pending.insert(2, chunk);
        pending_bytes += chunk;
        drain(
            &mut pending,
            &mut pending_bytes,
            &mut next_to_write,
            &mut written,
        );
        assert!(written.is_empty(), "0 gelmeden hiçbir şey yazılamaz");

        // Segment 3 bütçeyi taşıracağı için bekler (indirilen görevde kalır).
        assert!(!budget_admits(pending_bytes, chunk, false));

        // Geciken 0. segment sıradaki olduğu için bütçeye bakmadan geçer
        // ve tampon sırayla boşalır: 0, 1, 2 yazılır, kilitlenme yok.
        assert!(budget_admits(pending_bytes, chunk, true));
        pending.insert(0, chunk);
        pending_bytes += chunk;
        drain(
            &mut pending,
            &mut pending_bytes,
            &mut next_to_write,
            &mut written,
        );
        assert_eq!(written, vec![0, 1, 2]);
        assert_eq!(pending_bytes, 0);

        // Boşalan bütçe bekleyen 3'ü geçirir; içerik sırası bozulmadan biter.
        assert!(budget_admits(pending_bytes, chunk, next_to_write == 3));
        pending.insert(3, chunk);
        pending_bytes += chunk;
        drain(
            &mut pending,
            &mut pending_bytes,
            &mut next_to_write,
            &mut written,
        );
        assert_eq!(written, vec![0, 1, 2, 3]);
        assert_eq!(pending_bytes, 0);
    }
}
