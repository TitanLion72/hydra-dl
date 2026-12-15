//! HLS (`.m3u8`) indirme — yt-dlp olmadan.
//!
//! Kapsam bilinçli olarak dar tutuldu:
//! - **VOD medya playlist'i** (segment listesi) indirilir.
//! - **Canlı akış** (ENDLIST yok) desteklenir: playlist yoklanır, yeni segmentler
//!   geldikçe indirilir (ENDLIST / iptal / 6 saat sınırı).
//! - Master playlist verilirse en yüksek bant genişlikli varyant seçilir.
//! - `EXT-X-KEY` ile **AES-128** şifre çözme yapılır (standart HLS şifrelemesi).
//! - `SAMPLE-AES` / FairPlay / Widevine gibi **DRM yöntemleri reddedilir** — bu proje
//!   DRM kırmaz (bkz. README "Yasal not").
//! - `EXT-X-BYTERANGE` desteklenir: aynı dosyadan dilimler `Range` ile istenir ve
//!   offset verilmezse önceki parçanın bitişinden devam edilir.
//!
//! Her segment `parts/<id>/seg-00001.part` olarak yazılır. Dosya varsa segment
//! bitmiş sayılır: duraklatma/devam ve süreç yeniden başlaması bu sayede çalışır.

use super::fetch::fetch_bytes;
use super::http::RequestHeaders;
use super::{CancelToken, RateLimiter};
use futures_util::StreamExt;
use reqwest::Client;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Aynı anda indirilecek segment sayısı.
pub const SEGMENT_CONCURRENCY: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsKey {
    /// Anahtarın mutlak adresi.
    pub uri: String,
    /// `IV=0x…` verilmişse; yoksa segment sırasından türetilir.
    pub iv: Option<[u8; 16]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsSegment {
    pub url: String,
    pub key: Option<HlsKey>,
    /// `EXT-X-BYTERANGE:<uzunluk>[@<baslangic>]` — ayni dosyadan bir dilim.
    /// `(offset, length)`. Yoksa segment dosyanin tamamidir.
    pub range: Option<(u64, u64)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HlsPlaylist {
    pub segments: Vec<HlsSegment>,
    /// `EXT-X-MAP:URI="init.mp4"` — fMP4 akışlarında ilk parça.
    pub init: Option<String>,
    /// Canlı akış işareti (`#EXT-X-ENDLIST` yoksa true).
    pub live: bool,
}

/// Göreli adresi tabana göre çözer (`resolve_url` ile aynı davranış).
fn resolve(base: &str, reference: &str) -> Option<String> {
    let base = url::Url::parse(base).ok()?;
    let joined = base.join(reference.trim()).ok()?;
    Some(joined.to_string())
}

fn parse_iv(text: &str) -> Option<[u8; 16]> {
    let hex = text
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    if hex.len() != 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// `#EXT-X-KEY:METHOD=AES-128,URI="key.bin",IV=0x…` satırını çözer.
/// Desteklenmeyen yöntemlerde (DRM) açık hata döner.
fn parse_key(line: &str, base: &str) -> Result<Option<HlsKey>, String> {
    let rest = line
        .strip_prefix("#EXT-X-KEY:")
        .ok_or_else(|| "anahtar satırı değil".to_string())?;
    let mut method = String::new();
    let mut uri: Option<String> = None;
    let mut iv: Option<[u8; 16]> = None;

    // Değerler virgülle ayrılır; URI/IV tırnak içinde olabilir.
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for ch in rest.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                current.push(ch);
            }
            ',' if !in_quotes => parts.push(std::mem::take(&mut current)),
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }

    for part in parts {
        let Some((name, value)) = part.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        match name.trim().to_ascii_uppercase().as_str() {
            "METHOD" => method = value.to_string(),
            "URI" => uri = Some(value.to_string()),
            "IV" => iv = parse_iv(value),
            _ => {}
        }
    }

    match method.to_ascii_uppercase().as_str() {
        "NONE" => Ok(None),
        "AES-128" => {
            let uri = uri.ok_or_else(|| "AES-128 anahtarı için URI yok".to_string())?;
            let resolved =
                resolve(base, &uri).ok_or_else(|| format!("anahtar adresi çözülemedi: {uri}"))?;
            Ok(Some(HlsKey { uri: resolved, iv }))
        }
        other => Err(format!(
            "Bu akış {other} ile şifrelenmiş (DRM). Hydra DL DRM korumalı içerik indirmez."
        )),
    }
}

/// Playlist çözümünün sonucu: master ise varyant adresi, değilse segment listesi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedPlaylist {
    Master(String),
    Media(HlsPlaylist),
}

/// Master playlist'teki tek varyant (`#EXT-X-STREAM-INF` + adres satırı).
/// Adres tabana göre çözülmüş mutlak `http(s)` adresidir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsVariant {
    pub url: String,
    /// `BANDWIDTH` (bit/sn); yoksa/bozuksa 0.
    pub bandwidth: u64,
    /// `RESOLUTION=genislikxyukseklik` varsa yükseklik.
    pub height: Option<u32>,
    /// `CODECS="..."` (tırnak içi, virgül içerebilir).
    pub codecs: Option<String>,
    /// `NAME="..."` varsa varyant adı.
    pub name: Option<String>,
}

/// `#EXT-X-STREAM-INF:...` nitelik listesini çözer: `(AD, değer)` çiftleri,
/// değerler tırnaklardan arındırılır. Virgül tırnak içindeyse bölünmez
/// (`CODECS="avc1…,mp4a…"` gibi).
fn stream_inf_attrs(rest: &str) -> Vec<(String, String)> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for ch in rest.chars() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                current.push(ch);
            }
            ',' if !in_quotes => parts.push(std::mem::take(&mut current)),
            _ => current.push(ch),
        }
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
        .iter()
        .filter_map(|part| part.split_once('='))
        .map(|(name, value)| {
            (
                name.trim().to_ascii_uppercase(),
                value.trim().trim_matches('"').to_string(),
            )
        })
        .collect()
}

/// Master playlist metninden varyant listesini çıkarır (playlist sırasıyla).
/// Medya playlist'inde (varyant yoksa) boş liste döner; çözülemeyen adresler
/// atlanır. Saf fonksiyondur, ağ yok.
pub fn parse_master_variants(text: &str, base: &str) -> Vec<HlsVariant> {
    /// Bekleyen `#EXT-X-STREAM-INF` öznitelikleri: (bant, yükseklik, codecs, name).
    type PendingAttrs = (u64, Option<u32>, Option<String>, Option<String>);
    let mut out = Vec::new();
    let mut pending: Option<PendingAttrs> = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let attrs = stream_inf_attrs(rest);
            let get = |key: &str| {
                attrs
                    .iter()
                    .find(|(name, _)| name == key)
                    .map(|(_, value)| value.clone())
            };
            let bandwidth = get("BANDWIDTH")
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(0);
            let height = get("RESOLUTION").and_then(|value| {
                value
                    .rsplit_once(['x', 'X'])
                    .and_then(|(_, h)| h.trim().parse::<u32>().ok())
            });
            pending = Some((bandwidth, height, get("CODECS"), get("NAME")));
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((bandwidth, height, codecs, name)) = pending.take() {
            if let Some(url) = resolve(base, line) {
                out.push(HlsVariant {
                    url,
                    bandwidth,
                    height,
                    codecs,
                    name,
                });
            }
        }
    }
    out
}

/// En yüksek bant genişlikli varyant; eşitlikte ilki kazanır (eski
/// `parse_playlist` davranışıyla aynı: yalnız `>` ile değişir; `max_by_key`
/// eşitlikte sonuncuyu verdiği için burada bilinçli kullanılmaz).
pub fn best_variant(variants: &[HlsVariant]) -> Option<&HlsVariant> {
    variants
        .iter()
        .fold(None::<&HlsVariant>, |best, variant| match best {
            None => Some(variant),
            Some(current) if variant.bandwidth > current.bandwidth => Some(variant),
            Some(current) => Some(current),
        })
}

/// `format` bir varyant adresi mi? Yalnız mutlak `http(s)` adresi kabul
/// edilir; yt-dlp kimlikleri (`137`), eski yapay kimlikler (`hls`) ve göreli
/// adresler varyant sayılmaz.
pub fn is_variant_url(format: &str) -> bool {
    let Ok(parsed) = url::Url::parse(format.trim()) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https") && parsed.host().is_some()
}

/// İndirmenin başlayacağı adres: `format` geçerli bir varyant adresi ise o
/// adres (master seçimi atlanır), değilse verilen playlist adresi.
///
/// Geçersiz format HLS yolunda **yoksayılır** ve otomatik seçim yapılır:
/// eski istemciler `format` göndermez, yt-dlp kimliği taşıyan kayıtlar da
/// HLS adresiyle birleşebilir; ikisinde de hata vermek yerine en yüksek
/// bant genişlikli varyanta düşmek geriye uyumluluğu korur.
pub fn chosen_start_url(playlist_url: &str, format: Option<&str>) -> String {
    match format {
        Some(value) if is_variant_url(value) => value.trim().to_string(),
        _ => playlist_url.to_string(),
    }
}

/// Medya playlist'ini çözer. Master playlist verilirse en yüksek varyantın
/// adresini döndürür (indirmeyi çağıran taraf yapar).
pub fn parse_playlist(text: &str, base: &str) -> Result<ParsedPlaylist, String> {
    if text.contains("#EXT-X-STREAM-INF") {
        // Master: en yüksek bant genişliği (BANDWIDTH) olan varyantı seç.
        let variants = parse_master_variants(text, base);
        let url = best_variant(&variants)
            .ok_or_else(|| "master playlist'te varyant bulunamadı".to_string())?
            .url
            .clone();
        return Ok(ParsedPlaylist::Master(url));
    }

    let mut segments = Vec::new();
    let mut key: Option<HlsKey> = None;
    let mut init: Option<String> = None;
    let mut ended = false;
    let mut pending_duration = false;
    // `EXT-X-BYTERANGE` bir sonraki segment satirina uygulanir: (acik offset?, uzunluk).
    let mut pending_range: Option<(Option<u64>, u64)> = None;
    // Offset verilmemis BYTERANGE onceki parcanin bitisinden devam eder; bu yalniz
    // ayni dosya icinde anlamlidir, dosya degisince sifirlanir.
    let mut previous_end: u64 = 0;
    let mut previous_url: Option<String> = None;

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-KEY:") {
            key = parse_key(&format!("#EXT-X-KEY:{rest}"), base)?;
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-MAP:") {
            if let Some(uri) = rest
                .split(',')
                .find_map(|part| part.trim().strip_prefix("URI="))
                .map(|value| value.trim_matches('"'))
            {
                init = resolve(base, uri);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            // `<uzunluk>[@<baslangic>]`; baslangic yoksa onceki segmentin
            // bitisinden devam eder (RFC 8216 §4.3.2.2).
            pending_range = parse_byterange(rest);
            continue;
        }
        if line == "#EXT-X-ENDLIST" {
            ended = true;
            continue;
        }
        if line.starts_with("#EXTINF") {
            pending_duration = true;
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        // Segment adresi: bir önceki satır #EXTINF olmalı.
        if !pending_duration {
            continue;
        }
        pending_duration = false;
        let Some(url) = resolve(base, line) else {
            continue;
        };
        // Offset verilmemis BYTERANGE: onceki segmentin bitisinden devam
        // (yalniz ayni URL icinde; farkli dosyaya gecince bastan).
        let range = pending_range.take().map(|(offset, length)| {
            let start = match offset {
                Some(value) => value,
                None => {
                    if previous_url.as_deref() == Some(url.as_str()) {
                        previous_end
                    } else {
                        0
                    }
                }
            };
            (start, length)
        });
        if let Some((offset, length)) = range {
            previous_end = offset.saturating_add(length);
            previous_url = Some(url.clone());
        } else {
            previous_url = None;
            previous_end = 0;
        }
        segments.push(HlsSegment {
            url,
            key: key.clone(),
            range,
        });
    }

    if segments.is_empty() {
        return Err("Playlist'te segment bulunamadı (canlı akış olabilir).".into());
    }
    Ok(ParsedPlaylist::Media(HlsPlaylist {
        segments,
        init,
        live: !ended,
    }))
}

/// `"<uzunluk>[@<baslangic>]"` → `(acik offset?, uzunluk)`. Bozuksa `None`.
fn parse_byterange(text: &str) -> Option<(Option<u64>, u64)> {
    let raw = text.trim();
    let (length_text, offset_text) = match raw.split_once('@') {
        Some((len, offset)) => (len, Some(offset)),
        None => (raw, None),
    };
    let length: u64 = length_text.trim().parse().ok()?;
    if length == 0 {
        return None;
    }
    let offset = match offset_text {
        Some(value) => Some(value.trim().parse::<u64>().ok()?),
        None => None,
    };
    Some((offset, length))
}

/// AES-128-CBC + PKCS7 şifre çözme.
pub fn decrypt_aes128(data: &[u8], key: &[u8], iv: &[u8; 16]) -> Result<Vec<u8>, String> {
    use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
    type Decryptor = cbc::Decryptor<aes::Aes128>;

    if key.len() != 16 {
        return Err(format!(
            "AES-128 anahtarı 16 bayt olmalı, {} geldi",
            key.len()
        ));
    }
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err(format!(
            "Şifreli veri 16'nın katı olmalı, {} bayt geldi",
            data.len()
        ));
    }
    let mut buffer = data.to_vec();
    let plain = Decryptor::new(key.into(), iv.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buffer)
        .map_err(|_| "Şifre çözme başarısız (anahtar/IV hatalı olabilir)".to_string())?;
    Ok(plain.to_vec())
}

/// Segment sırasından türetilen IV (HLS belirtimi: 128-bit big-endian sayaç).
pub fn iv_from_sequence(sequence: u64) -> [u8; 16] {
    let mut iv = [0u8; 16];
    iv[8..].copy_from_slice(&sequence.to_be_bytes());
    iv
}

fn part_path(parts_dir: &Path, index: usize) -> PathBuf {
    parts_dir.join(format!("seg-{index:05}.part"))
}

/// VOD yeniden kullanım kararı — **saf** (R6b): diskteki dosya yalnız
/// boyutu beklentiyle uyuşuyorsa "bitmiş" sayılır. Beklenti yalnız
/// şifresiz BYTERANGE segmentinde kesindir (uzunluk = düz metin boyu);
/// şifreli segmentte düz metin boyu PKCS7 dolgusu kadar değişir, o
/// yüzden `>0` yeterli sayılır (belgeli sınır). Dosya yok `None` → hayır.
fn vod_segment_reusable(disk_len: Option<u64>, segment: &HlsSegment) -> bool {
    let Some(len) = disk_len else {
        return false;
    };
    if len == 0 {
        return false;
    }
    if segment.key.is_none() {
        if let Some((_, expected)) = segment.range {
            return len == expected;
        }
    }
    true
}

#[derive(Debug)]
pub enum HlsError {
    Cancelled,
    Message(String),
}

impl std::fmt::Display for HlsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HlsError::Cancelled => write!(f, "İndirme iptal edildi"),
            HlsError::Message(text) => write!(f, "{text}"),
        }
    }
}

struct SegmentJob {
    index: usize,
    segment: HlsSegment,
    /// Bu segmentte kullanılacak IV (açık IV yoksa sıra numarası).
    iv: [u8; 16],
}

/// Playlist ön kontrolü: indirme eklerken segment sayısını ve türünü öğrenmek için.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HlsProbe {
    pub segments: usize,
    pub live: bool,
    /// Birleştirilmiş dosyanın uzantısı (`ts` veya `mp4`).
    pub ext: &'static str,
}

/// Playlist'i (ve gerekiyorsa varyantını) indirip özet çıkarır.
pub async fn probe_playlist(
    client: &Client,
    playlist_url: &str,
    headers: RequestHeaders<'_>,
) -> Result<HlsProbe, String> {
    let mut url = playlist_url.to_string();
    for _ in 0..3 {
        let bytes = fetch_bytes(client, &url, headers, Some(8 * 1024 * 1024)).await?;
        let text = String::from_utf8_lossy(&bytes).to_string();
        match parse_playlist(&text, &url)? {
            ParsedPlaylist::Master(variant) => url = variant,
            ParsedPlaylist::Media(list) => {
                let ext = if list
                    .segments
                    .first()
                    .map(|seg| {
                        let lower = seg.url.to_ascii_lowercase();
                        lower.contains(".m4s") || lower.contains(".mp4")
                    })
                    .unwrap_or(false)
                {
                    "mp4"
                } else {
                    "ts"
                };
                return Ok(HlsProbe {
                    segments: list.segments.len(),
                    live: list.live,
                    ext,
                });
            }
        }
    }
    Err("Playlist varyantı çözülemedi (iç içe master listesi).".into())
}

/// Playlist'i indirir ve segmentleri paralel çeker, sıralı birleştirir.
///
/// Dönen değer yazılan toplam bayt. `on_progress(done, total)` her biten
/// segmentte çağrılır (toplam segment sayısı bilindiği için yüzde hesaplanabilir).
#[allow(clippy::too_many_arguments)]
pub async fn download_playlist(
    client: &Client,
    playlist_url: &str,
    headers: RequestHeaders<'_>,
    parts_dir: &Path,
    cancel: &CancelToken,
    limiter: &RateLimiter,
    on_progress: impl Fn(usize, usize, u64) + Send + Sync,
) -> Result<u64, HlsError> {
    tokio::fs::create_dir_all(parts_dir)
        .await
        .map_err(|e| HlsError::Message(format!("klasör oluşturulamadı: {e}")))?;

    // Master playlist ise en yüksek varyantı takip et (en fazla 2 seviye).
    let mut playlist_url = playlist_url.to_string();
    let mut media: Option<HlsPlaylist> = None;
    for _ in 0..3 {
        let text = fetch_bytes(client, &playlist_url, headers, Some(8 * 1024 * 1024))
            .await
            .map_err(HlsError::Message)?;
        let text = String::from_utf8_lossy(&text).to_string();
        match parse_playlist(&text, &playlist_url).map_err(HlsError::Message)? {
            ParsedPlaylist::Master(variant) => playlist_url = variant,
            ParsedPlaylist::Media(list) => {
                media = Some(list);
                break;
            }
        }
    }
    let playlist = media.ok_or_else(|| {
        HlsError::Message("Playlist varyantı çözülemedi (iç içe master listesi).".into())
    })?;

    // Canlı akış: playlist'i yoklayıp yeni segmentleri geldikçe indir.
    // (`#EXT-X-ENDLIST` görülünce ya da kullanıcı iptal edince durur.)
    //
    // R6c ENDLIST geçişi: yeniden açılışta playlist artık ENDLIST
    // içeriyorsa bile canlı manifesto varsa VOD yoluna **girmez** —
    // canlı yol manifesto indekslerini sürdürür (pencere kaymışsa eski
    // segmentler kaybolmaz, indeksler kaymaz), son playlist'i işleyip
    // orada durur.
    let has_live_residue = live_manifest_has_entries(parts_dir).await;
    let total = if playlist.live || has_live_residue {
        download_live(
            client,
            &playlist_url,
            headers,
            parts_dir,
            cancel,
            limiter,
            &on_progress,
        )
        .await?
    } else {
        // Şifreleme anahtarlarını bir kez çek (aynı URI tekrar indirilmesin).
        let mut keys: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
        for segment in &playlist.segments {
            let Some(key) = &segment.key else { continue };
            if keys.contains_key(&key.uri) {
                continue;
            }
            let bytes = fetch_bytes(client, &key.uri, headers, Some(1024))
                .await
                .map_err(HlsError::Message)?;
            if bytes.len() != 16 {
                return Err(HlsError::Message(format!(
                    "AES anahtarı 16 bayt olmalı, {} geldi",
                    bytes.len()
                )));
            }
            keys.insert(key.uri.clone(), bytes);
        }

        // fMP4 init parçası (varsa) ilk sıraya yazılır.
        if let Some(init) = &playlist.init {
            let target = parts_dir.join("seg-init.part");
            let bytes = fetch_bytes(client, init, headers, Some(32 * 1024 * 1024))
                .await
                .map_err(HlsError::Message)?;
            tokio::fs::write(&target, &bytes)
                .await
                .map_err(|e| HlsError::Message(format!("init yazılamadı: {e}")))?;
        }

        let jobs: Vec<SegmentJob> = playlist
            .segments
            .iter()
            .enumerate()
            .map(|(index, segment)| SegmentJob {
                index,
                iv: segment
                    .key
                    .as_ref()
                    .and_then(|key| key.iv)
                    .unwrap_or_else(|| iv_from_sequence(index as u64)),
                segment: segment.clone(),
            })
            .collect();

        let total = jobs.len();
        let done = Arc::new(AtomicU64::new(0));
        let written = Arc::new(AtomicU64::new(0));
        let on_progress = Arc::new(on_progress);
        // Biten segment sayısı için ilerleme: diskteki mevcut dosyalar da sayılır.
        let already: usize = {
            let mut count = 0;
            for job in &jobs {
                let len = tokio::fs::metadata(part_path(parts_dir, job.index))
                    .await
                    .map(|m| m.len())
                    .ok();
                if vod_segment_reusable(len, &job.segment) {
                    count += 1;
                }
            }
            count
        };
        on_progress(already, total, 0);
        done.store(already as u64, Ordering::Relaxed);

        let outcome = futures_util::stream::iter(jobs.into_iter().map(|job| {
            let client = client.clone();
            let parts_dir = parts_dir.to_path_buf();
            let cancel: &CancelToken = cancel;
            let limiter: &RateLimiter = limiter;
            let done = done.clone();
            let written = written.clone();
            let on_progress = on_progress.clone();
            let keys = keys.clone();
            async move {
                if cancel.is_cancelled() {
                    return Err(HlsError::Cancelled);
                }
                let target = part_path(&parts_dir, job.index);
                let disk_len = tokio::fs::metadata(&target).await.map(|m| m.len()).ok();
                if vod_segment_reusable(disk_len, &job.segment) {
                    return Ok(());
                }
                // BYTERANGE varsa ayni dosyadan yalniz o dilim istenir.
                let raw = match job.segment.range {
                    Some((offset, length)) => crate::engine::fetch::fetch_range_end(
                        &client,
                        &job.segment.url,
                        headers,
                        offset,
                        length,
                        Some(256 * 1024 * 1024),
                    )
                    .await
                    .map_err(HlsError::Message)?,
                    None => {
                        fetch_bytes(&client, &job.segment.url, headers, Some(256 * 1024 * 1024))
                            .await
                            .map_err(HlsError::Message)?
                    }
                };
                limiter.consume(raw.len() as u64).await;
                let plain = match &job.segment.key {
                    Some(key) => {
                        let material = keys
                            .get(&key.uri)
                            .ok_or_else(|| HlsError::Message("anahtar bulunamadı".to_string()))?;
                        decrypt_aes128(&raw, material, &job.iv).map_err(HlsError::Message)?
                    }
                    None => raw,
                };
                if cancel.is_cancelled() {
                    return Err(HlsError::Cancelled);
                }
                // Yarım dosya "tamam" sayılmasın: önce geçici ada yaz, sonra taşı.
                let temp = target.with_extension("tmp");
                tokio::fs::write(&temp, &plain)
                    .await
                    .map_err(|e| HlsError::Message(format!("segment yazılamadı: {e}")))?;
                tokio::fs::rename(&temp, &target)
                    .await
                    .map_err(|e| HlsError::Message(format!("segment taşınamadı: {e}")))?;
                let finished = done.fetch_add(1, Ordering::Relaxed) as usize + 1;
                let so_far =
                    written.fetch_add(plain.len() as u64, Ordering::Relaxed) + plain.len() as u64;
                on_progress(finished, total, so_far);
                Ok::<(), HlsError>(())
            }
        }))
        .buffer_unordered(SEGMENT_CONCURRENCY)
        .collect::<Vec<_>>();

        for result in outcome.await {
            result?;
        }

        total
    };

    // Sıralı birleştirme (VOD ve canlı akış için ortak).
    let mut total_bytes = 0u64;
    let mut file = tokio::fs::File::create(parts_dir.join("hls.part"))
        .await
        .map_err(|e| HlsError::Message(format!("çıktı oluşturulamadı: {e}")))?;
    use tokio::io::AsyncWriteExt;
    let init_path = parts_dir.join("seg-init.part");
    if tokio::fs::metadata(&init_path).await.is_ok() {
        let bytes = tokio::fs::read(&init_path)
            .await
            .map_err(|e| HlsError::Message(format!("init okunamadı: {e}")))?;
        file.write_all(&bytes)
            .await
            .map_err(|e| HlsError::Message(format!("init yazılamadı: {e}")))?;
        total_bytes += bytes.len() as u64;
    }
    for index in 0..total {
        let path = part_path(parts_dir, index);
        let bytes = tokio::fs::read(&path)
            .await
            .map_err(|e| HlsError::Message(format!("{}. segment okunamadı: {e}", index + 1)))?;
        file.write_all(&bytes)
            .await
            .map_err(|e| HlsError::Message(format!("birleştirme hatası: {e}")))?;
        total_bytes += bytes.len() as u64;
    }
    file.flush()
        .await
        .map_err(|e| HlsError::Message(format!("diske yazılamadı: {e}")))?;
    Ok(total_bytes)
}

/// Tek bir segmenti indirir, sifresini cozer (VOD ve canli akis ortak).
async fn fetch_segment_plain(
    client: &Client,
    segment: &HlsSegment,
    headers: RequestHeaders<'_>,
    keys: &std::collections::HashMap<String, Vec<u8>>,
    index: usize,
) -> Result<Vec<u8>, HlsError> {
    let raw = match segment.range {
        Some((offset, length)) => crate::engine::fetch::fetch_range_end(
            client,
            &segment.url,
            headers,
            offset,
            length,
            Some(256 * 1024 * 1024),
        )
        .await
        .map_err(HlsError::Message)?,
        None => fetch_bytes(client, &segment.url, headers, Some(256 * 1024 * 1024))
            .await
            .map_err(HlsError::Message)?,
    };
    match &segment.key {
        Some(key) => {
            let material = keys
                .get(&key.uri)
                .ok_or_else(|| HlsError::Message("anahtar bulunamadı".to_string()))?;
            let iv = key.iv.unwrap_or_else(|| iv_from_sequence(index as u64));
            decrypt_aes128(&raw, material, &iv).map_err(HlsError::Message)
        }
        None => Ok(raw),
    }
}

/// Canlı oturum manifesi: her yazılan segment için bir JSON satırı
/// (`{"i":index,"n":bayt,"f":dosyaadi,"h":url-ozeti,"r":[baslangic,uzunluk]|null}`).
/// Duraklat/devam ve süreç yeniden başlaması bu dosyadan `seen` kümesini ve
/// sonraki yazma indeksini geri yükler (Faz A10) — VOD yolundaki "diskte
/// varsa bitmiş say" deseninin canlı karşılığı. Manifest elle silinirse
/// indeks diskteki `seg-*.part` dosyalarından ilerletilir (çakışma olmaz).
///
/// R6: **tam URL diskte saklanmaz** — sorgu parametrelerindeki geçici
/// erişim bilgileri (token/imza) manifestoya yazılmaz. Kaydırmalı pencere
/// devamında hangi segmentlerin görüldüğünü bilmek için URL kimliği
/// gerekir; o yüzden URL'in FNV-1a özeti (`h`) tutulur (eşleşen segment
/// playlist'ten yeniden çözülür, adrese gerek yoktur). Eski `u` alanlı
/// satırlar yüklemede özete çevrilir (yalnız bellek içi göç).
const LIVE_MANIFEST: &str = "live-segments.jsonl";

/// Bir segmentin canlı oturumdaki kimliği: (URL özeti, byte-range).
type LiveKey = (String, Option<(u64, u64)>);

/// URL'in kararlı FNV-1a (64-bit) özeti — dedup anahtarı; tersi alınamaz,
/// sorgudaki sırlar (token/imza) manifestoya girmez (R6).
fn live_url_hash(url: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in url.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn live_key(segment: &HlsSegment) -> LiveKey {
    (live_url_hash(&segment.url), segment.range)
}

/// Manifest satırını çözer — **saf**. Bozuk/yarım satır (crash anı) `None`.
/// Yeni biçim `h` (özet) ister; eski `u` (tam URL) bellek içi özete göçer.
fn parse_live_manifest_line(line: &str) -> Option<(usize, u64, LiveKey)> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let index = value.get("i")?.as_u64()? as usize;
    let len = value.get("n")?.as_u64()?;
    let hash = match value.get("h").and_then(|v| v.as_str()) {
        Some(h) if !h.is_empty() => h.to_string(),
        _ => live_url_hash(value.get("u")?.as_str()?),
    };
    let range = match value.get("r")? {
        serde_json::Value::Null => None,
        serde_json::Value::Array(pair) if pair.len() == 2 => {
            Some((pair[0].as_u64()?, pair[1].as_u64()?))
        }
        _ => return None,
    };
    Some((index, len, (hash, range)))
}

/// Yazılan segmenti manifestoya ekler (tek `write_all`; yarım satır
/// okunurken yok sayılır ve indeks disk taramasıyla ilerletilir).
async fn append_live_manifest(
    parts_dir: &Path,
    index: usize,
    segment: &HlsSegment,
    len: u64,
) -> Result<(), HlsError> {
    use tokio::io::AsyncWriteExt;
    let (hash, range) = live_key(segment);
    let filename = part_path(parts_dir, index)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let line = serde_json::json!({"i": index, "n": len, "f": filename, "h": hash, "r": range});
    let mut text = line.to_string();
    text.push('\n');
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(parts_dir.join(LIVE_MANIFEST))
        .await
        .map_err(|e| HlsError::Message(format!("canlı kayıt tutulamadı: {e}")))?;
    file.write_all(text.as_bytes())
        .await
        .map_err(|e| HlsError::Message(format!("canlı kayıt tutulamadı: {e}")))?;
    Ok(())
}

/// Manifestoyu verilen satırlarla yeniden yazar (Faz F3/R6): kesilmiş
/// kuyruk ve yinelenen satırlar diskten düşer, yalnız geçerli önek kalır.
/// Önce geçici ada yazıp rename eder (yarım manifesto bırakmaz);
/// best-effort — hata yalnız loglanır, oturum yüklemesi yine de sürer.
async fn rewrite_live_manifest(parts_dir: &Path, valid: &[(usize, u64, LiveKey)]) {
    let mut text = String::new();
    for (index, len, (hash, range)) in valid {
        let filename = part_path(parts_dir, *index)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let line = serde_json::json!({"i": index, "n": len, "f": filename, "h": hash, "r": range});
        text.push_str(&line.to_string());
        text.push('\n');
    }
    let target = parts_dir.join(LIVE_MANIFEST);
    let temp = parts_dir.join(format!("{LIVE_MANIFEST}.tmp"));
    if let Err(err) = tokio::fs::write(&temp, text.as_bytes()).await {
        eprintln!("[hydra] canlı manifesto yeniden yazılamadı: {err}");
        return;
    }
    if let Err(err) = tokio::fs::rename(&temp, &target).await {
        eprintln!("[hydra] canlı manifesto taşınamadı: {err}");
        let _ = tokio::fs::remove_file(&temp).await;
    }
}

/// Canlı oturum durumu: görülmüş segmentler + sonraki yazma indeksi +
/// yazılan bayt toplamı.
struct LiveSession {
    seen: std::collections::HashSet<LiveKey>,
    next_index: usize,
    written_bytes: u64,
}

/// Oturumu manifestodan + diskteki segment dosyalarından geri yükler.
///
/// R6 boyut doğrulaması: manifesto girdisi yalnız diskteki dosya boyuyla
/// **uyuşuyorsa** `seen`'e girer ve geçerli ön eki uzatır. İlk uyuşmazlık/
/// eksiklikte ön ek kesilir: sonraki yazma o indeksten sürer, bozuk dosya
/// temp+rename ile üzerine yazılır (yeniden indirme) — yarım segment
/// "bitmiş" sayılmaz. Manifesto yoksa/boşsa eski davranış: indeks diskten
/// ilerletilir (kimlik bilinemez, dedup yapılamaz).
///
/// Rename→manifesto arası çökme (R6d): dosyası olup girdisi olmayan
/// segment ön eki keser; aynı segment playlist'ten gelince aynı indekse
/// **yeniden yazılır** (idempotent: içerik aynı kaynaktan, üzerine yazma
/// zararsız) ve yinelenen segment birleşmeye girmez.
async fn load_live_session(parts_dir: &Path) -> LiveSession {
    // Diskteki segment dosyaları: indeks → boy.
    let mut disk: std::collections::HashMap<usize, u64> = std::collections::HashMap::new();
    if let Ok(mut entries) = tokio::fs::read_dir(parts_dir).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(rest) = name
                .strip_prefix("seg-")
                .and_then(|s| s.strip_suffix(".part"))
            else {
                continue;
            };
            let Ok(index) = rest.parse::<usize>() else {
                continue;
            };
            if let Ok(meta) = entry.metadata().await {
                disk.insert(index, meta.len());
            }
        }
    }

    let mut manifest: Vec<(usize, u64, LiveKey)> = Vec::new();
    if let Ok(text) = tokio::fs::read_to_string(parts_dir.join(LIVE_MANIFEST)).await {
        for line in text.lines() {
            if let Some(entry) = parse_live_manifest_line(line) {
                manifest.push(entry);
            }
        }
    }

    if manifest.is_empty() {
        // Manifesto yok: kimlikler bilinemez; indeks disk üstünden sürer
        // (eski davranış, `canli_manifesto...` belgeli).
        let next_index = disk.keys().max().map(|m| m + 1).unwrap_or(0);
        let written_bytes = disk.values().sum();
        return LiveSession {
            seen: std::collections::HashSet::new(),
            next_index,
            written_bytes,
        };
    }

    // İndekse göre SON girdi kazanır (Faz F3/R6 savunması): eski onarım
    // akışı aynı indekse yinelenen satır bırakmış olabilir; dosya sırası
    // (kararlı sıralama korur) son yazılanı geçerli sayar, diğerleri göçer.
    manifest.sort_by_key(|(index, _, _)| *index);
    let mut by_index: std::collections::HashMap<usize, (u64, LiveKey)> =
        std::collections::HashMap::new();
    for (index, len, key) in manifest {
        by_index.insert(index, (len, key));
    }

    let mut seen: std::collections::HashSet<LiveKey> = std::collections::HashSet::new();
    let mut valid: Vec<(usize, u64, LiveKey)> = Vec::new();
    let mut written_bytes = 0u64;
    let mut index = 0usize;
    while let Some((len, key)) = by_index.get(&index) {
        if disk.get(&index) != Some(len) {
            break; // eksik/bozuk/boyutu uymayan segment: ön ek burada kesilir
        }
        seen.insert(key.clone());
        valid.push((index, disk[&index], key.clone()));
        written_bytes += len;
        index += 1;
    }
    // Faz F3/R6 manifesto bütünlüğü: geçerli öneki belirledikten sonra
    // manifesto dosyasını da yalnız geçerli satırlarla yeniden yaz. Kesik
    // kuyruk (ilk bozuk indeks ve sonrası) manifestoda kalırsa sonraki
    // devam aynı indeksi o eski satırla eşleştirip segmenti yineler
    // (ACDCE senaryosu). Yazım best-effort: hata oturumu bozmaz (sonraki
    // yüklemede aynı kesme kuralı yeniden uygulanır). Önek boşsa dosya
    // korunur: boş manifesto "hiç kayıt yok" legacy yolunu tetiklerdi;
    // kesme kuralı her yüklemede zaten yeniden uygulanır.
    if !valid.is_empty() {
        rewrite_live_manifest(parts_dir, &valid).await;
    }
    LiveSession {
        seen,
        next_index: index,
        written_bytes,
    }
}

/// Canlı manifesto dosyasında geçerli girdi var mı? (ENDLIST geçişi, R6c)
async fn live_manifest_has_entries(parts_dir: &Path) -> bool {
    match tokio::fs::read_to_string(parts_dir.join(LIVE_MANIFEST)).await {
        Ok(text) => text.lines().any(|l| parse_live_manifest_line(l).is_some()),
        Err(_) => false,
    }
}

/// Canli akis: playlist'i yoklar, yeni segmentleri geldikce indirir.
///
/// Durma kosullari: ENDLIST goruldu, kullanici iptal etti, ya da guvenlik
/// siniri (6 saat / 20 000 segment) asildi. Donen deger yazilan segment sayisi.
/// Duraklat/devamda oturum durumu manifestodan sürer (Faz A10): aynı
/// segment iki kez yazılmaz, yazma indeksi kaldığı yerden devam eder.
#[allow(clippy::too_many_arguments)]
async fn download_live(
    client: &Client,
    playlist_url: &str,
    headers: RequestHeaders<'_>,
    parts_dir: &Path,
    cancel: &CancelToken,
    limiter: &RateLimiter,
    on_progress: &(impl Fn(usize, usize, u64) + Send + Sync),
) -> Result<usize, HlsError> {
    /// Yoklama araligi: segment suresi genelde 2-6 sn; 2 sn iyi bir denge.
    const POLL_INTERVAL: Duration = Duration::from_secs(2);
    /// Canli kaydin guvenlik siniri: 6 saat.
    const MAX_LIVE_SECONDS: u64 = 6 * 3600;
    // Oturum durumu diskten sürer (Faz A10): devamda `seen` boş ve indeks
    // sıfır başlamaz — pencere kaymışsa bile eski segmentler korunur.
    let session = load_live_session(parts_dir).await;
    let mut seen = session.seen;
    let mut keys: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
    let mut index = session.next_index;
    let mut written_bytes = session.written_bytes;
    let started = std::time::Instant::now();

    loop {
        if cancel.is_cancelled() {
            return Err(HlsError::Cancelled);
        }
        if started.elapsed().as_secs() > MAX_LIVE_SECONDS {
            return Err(HlsError::Message(
                "Canlı kayıt süresi sınırına ulaşıldı (6 saat).".into(),
            ));
        }

        let bytes = fetch_bytes(client, playlist_url, headers, Some(8 * 1024 * 1024))
            .await
            .map_err(HlsError::Message)?;
        let text = String::from_utf8_lossy(&bytes).to_string();
        let ParsedPlaylist::Media(list) =
            parse_playlist(&text, playlist_url).map_err(HlsError::Message)?
        else {
            tokio::time::sleep(POLL_INTERVAL).await;
            continue;
        };

        // fMP4 init parçası (VOD deseninde olduğu gibi, bir kez): devamda
        // diskte varsa yeniden çekilmez.
        if let Some(init) = &list.init {
            let target = parts_dir.join("seg-init.part");
            if tokio::fs::metadata(&target).await.is_err() {
                let bytes = fetch_bytes(client, init, headers, Some(32 * 1024 * 1024))
                    .await
                    .map_err(HlsError::Message)?;
                let temp = target.with_extension("tmp");
                tokio::fs::write(&temp, &bytes)
                    .await
                    .map_err(|e| HlsError::Message(format!("init yazılamadı: {e}")))?;
                tokio::fs::rename(&temp, &target)
                    .await
                    .map_err(|e| HlsError::Message(format!("init taşınamadı: {e}")))?;
            }
        }

        for segment in &list.segments {
            let key = live_key(segment);
            if !seen.insert(key) {
                continue;
            }
            if let Some(k) = &segment.key {
                if !keys.contains_key(&k.uri) {
                    let material = fetch_bytes(client, &k.uri, headers, Some(1024))
                        .await
                        .map_err(HlsError::Message)?;
                    if material.len() != 16 {
                        return Err(HlsError::Message(format!(
                            "AES anahtarı 16 bayt olmalı, {} geldi",
                            material.len()
                        )));
                    }
                    keys.insert(k.uri.clone(), material);
                }
            }
            let plain = fetch_segment_plain(client, segment, headers, &keys, index).await?;
            limiter.consume(plain.len() as u64).await;
            if cancel.is_cancelled() {
                return Err(HlsError::Cancelled);
            }
            let target = part_path(parts_dir, index);
            let temp = target.with_extension("tmp");
            tokio::fs::write(&temp, &plain)
                .await
                .map_err(|e| HlsError::Message(format!("segment yazılamadı: {e}")))?;
            tokio::fs::rename(&temp, &target)
                .await
                .map_err(|e| HlsError::Message(format!("segment taşınamadı: {e}")))?;
            // Oturumu kalıcı tut: devam bu segmenti yeniden yazmaz ve
            // sonraki indeks bunun arkasından gelir (Faz A10).
            append_live_manifest(parts_dir, index, segment, plain.len() as u64).await?;
            index += 1;
            written_bytes += plain.len() as u64;
            // Toplam bilinmiyor (canli): 0 gec, arayuz yuzde yerine bayt gosterir.
            on_progress(index, 0, written_bytes);
            if index >= 20_000 {
                return Ok(index);
            }
        }

        if !list.live {
            return Ok(index);
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// HLS indirmesi için zaman aşımı tanımlı istemci (segmentler kısa sürer).
#[allow(dead_code)] // arayüz/ileride kullanım için sabit; şimdilik bilgi amaçlı.
pub fn segment_timeout() -> Duration {
    Duration::from_secs(60)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Canlı akış: playlist her istekte büyür, bitince ENDLIST gelir.
    /// İndirme yeni segmentleri bir kez almalı ve sırayla birleştirmeli.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn canli_akis_yeni_segmentleri_indirir() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let hits = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits_server = hits.clone();

        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let hits = hits_server.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();

                    let (body, content_type) = if path.ends_with(".m3u8") {
                        let round = hits.fetch_add(1, Ordering::SeqCst) + 1;
                        // Tur 1: seg1, Tur 2: seg1+seg2, Tur 3: seg1..seg3 + ENDLIST
                        let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:3\n");
                        for index in 1..=round.min(3) {
                            text.push_str(&format!("#EXTINF:2.0,\nhttp://{addr}/seg{index}.ts\n"));
                        }
                        if round >= 3 {
                            text.push_str("#EXT-X-ENDLIST\n");
                        }
                        (text, "application/vnd.apple.mpegurl")
                    } else {
                        // Segment gövdesi: adından türetilmiş sabit 16 bayt.
                        let index = path
                            .trim_start_matches("/seg")
                            .trim_end_matches(".ts")
                            .parse::<u8>()
                            .unwrap_or(0);
                        (String::from_utf8(vec![index; 16]).unwrap(), "video/mp2t")
                    };

                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.write_all(body.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        let playlist_url = format!("http://{addr}/live.m3u8");
        let client = crate::engine::http::build_client();
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);

        let bytes = download_playlist(
            &client,
            &playlist_url,
            RequestHeaders::default(),
            &parts,
            &cancel,
            &limiter,
            |_done, _total, _bytes| {},
        )
        .await
        .expect("canli akis indirilmeli");

        // 3 segment x 16 bayt; ayni segment iki kez indirilmemeli.
        assert_eq!(bytes, 48, "uc segment birlesmeli, tekrarsiz");
        let merged = tokio::fs::read(parts.join("hls.part")).await.unwrap();
        assert_eq!(merged.len(), 48);
        assert_eq!(&merged[0..16], &vec![1u8; 16][..], "sira korunmali (seg1)");
        assert_eq!(&merged[16..32], &vec![2u8; 16][..], "sira korunmali (seg2)");
        assert_eq!(&merged[32..48], &vec![3u8; 16][..], "sira korunmali (seg3)");
        assert!(hits.load(Ordering::SeqCst) >= 3, "playlist yoklanmali");
    }

    /// Faz A10 + R6: manifest satırı gidiş-dönüşü ve bozuk satır reddi (saf).
    /// Tam URL yerine özet tutulur; eski `u` satırı bellekte özete göçer.
    #[test]
    fn canli_manifesto_satiri_cozulur_bozuk_satir_atlanir() {
        let line = r#"{"i":3,"n":128,"f":"seg-00003.part","h":"abc123","r":[100,50]}"#;
        assert_eq!(
            parse_live_manifest_line(line),
            Some((3, 128, ("abc123".to_string(), Some((100, 50)))))
        );
        // Eski biçim: tam URL yüklemede özete çevrilir.
        let eski = r#"{"i":0,"n":16,"u":"https://x/a.ts","r":null}"#;
        assert_eq!(
            parse_live_manifest_line(eski),
            Some((0, 16, (live_url_hash("https://x/a.ts"), None)))
        );
        let plain = r#"{"i":0,"n":16,"h":"deadbeef","r":null}"#;
        assert_eq!(
            parse_live_manifest_line(plain),
            Some((0, 16, ("deadbeef".to_string(), None)))
        );
        assert_eq!(
            parse_live_manifest_line("{\"i\":1,\"n\":"),
            None,
            "yarım satır atlanmalı"
        );
        assert_eq!(parse_live_manifest_line("{}"), None);
        assert_eq!(parse_live_manifest_line(""), None);
    }

    /// Faz A10: canlı akışta duraklat/devam — ilk oturum A,B'yi yazdı,
    /// playlist penceresi kaydı (A artık listede yok). Devam B'yi yeniden
    /// yazmamalı ve C,D'yi 2,3 indekslerinden sürdürmeli; birleşen dosya
    /// A,B,C,D olmalı (eski davranış B'yi 0'a yazıp A'yı kaybederdi).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn canli_devam_indeksi_cakistirmaz_ve_pencereyi_korur() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let hits = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits_server = hits.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let hits = hits_server.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let (body, content_type) = if path.ends_with(".m3u8") {
                        let round = hits.fetch_add(1, Ordering::SeqCst) + 1;
                        // Tur 1: B; Tur 2: B,C; Tur 3: B,C,D + ENDLIST.
                        let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:3\n");
                        let upto = (round + 1).min(4);
                        for index in 2..=upto {
                            text.push_str(&format!("#EXTINF:2.0,\nhttp://{addr}/seg{index}.ts\n"));
                        }
                        if round >= 3 {
                            text.push_str("#EXT-X-ENDLIST\n");
                        }
                        (text, "application/vnd.apple.mpegurl")
                    } else {
                        let index = path
                            .trim_start_matches("/seg")
                            .trim_end_matches(".ts")
                            .parse::<u8>()
                            .unwrap_or(0);
                        (String::from_utf8(vec![index; 16]).unwrap(), "video/mp2t")
                    };
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.write_all(body.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        // İlk oturum: A (seg1) index 0, B (seg2) index 1'e yazıldı.
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        tokio::fs::create_dir_all(&parts).await.unwrap();
        for (index, byte) in [(0usize, 1u8), (1usize, 2u8)] {
            tokio::fs::write(part_path(&parts, index), vec![byte; 16])
                .await
                .unwrap();
            let segment = HlsSegment {
                url: format!("http://{addr}/seg{}.ts", index + 1),
                key: None,
                range: None,
            };
            append_live_manifest(&parts, index, &segment, 16)
                .await
                .unwrap();
        }

        let playlist_url = format!("http://{addr}/live.m3u8");
        let client = crate::engine::http::build_client();
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        let bytes = download_playlist(
            &client,
            &playlist_url,
            RequestHeaders::default(),
            &parts,
            &cancel,
            &limiter,
            |_done, _total, _bytes| {},
        )
        .await
        .expect("canli devam indirilmeli");

        assert_eq!(bytes, 64, "A,B,C,D birlesmeli");
        let merged = tokio::fs::read(parts.join("hls.part")).await.unwrap();
        assert_eq!(
            &merged[0..16],
            &vec![1u8; 16][..],
            "A ilk oturumdan korunmalı"
        );
        assert_eq!(&merged[16..32], &vec![2u8; 16][..], "B yeniden yazılmamalı");
        assert_eq!(&merged[32..48], &vec![3u8; 16][..], "C index 2");
        assert_eq!(&merged[48..64], &vec![4u8; 16][..], "D index 3");
    }

    /// R6: VOD yeniden kullanımında boyut beklentisi (saf).
    #[test]
    fn vod_boyut_uyusmazligi_yeniden_indirme_gerektirir() {
        let duz = HlsSegment {
            url: "https://x/a.ts".into(),
            key: None,
            range: Some((0, 100)),
        };
        assert!(vod_segment_reusable(Some(100), &duz));
        assert!(
            !vod_segment_reusable(Some(99), &duz),
            "yarım dosya bitmiş sayılmamalı"
        );
        assert!(!vod_segment_reusable(Some(101), &duz));
        assert!(!vod_segment_reusable(Some(0), &duz));
        assert!(!vod_segment_reusable(None, &duz));
        // Aralık yoksa bilinen boyut yok: >0 yeterli.
        let araliksiz = HlsSegment {
            range: None,
            ..duz.clone()
        };
        assert!(vod_segment_reusable(Some(7), &araliksiz));
        // Şifreli aralık: düz metin boyu PKCS7 ile değişir, kesin beklenti yok.
        let sifreli = HlsSegment {
            key: Some(HlsKey {
                uri: "https://x/k".into(),
                iv: None,
            }),
            ..duz
        };
        assert!(vod_segment_reusable(Some(99), &sifreli));
        assert!(!vod_segment_reusable(Some(0), &sifreli));
    }

    /// R6: manifesto satırına tam URL (sorgu sırları dahil) yazılmaz.
    #[tokio::test]
    async fn manifesto_tam_url_saklamaz_ozet_saklar() {
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        tokio::fs::create_dir_all(&parts).await.unwrap();
        let segment = HlsSegment {
            url: "https://cdn.example.com/seg1.ts?token=COK-GIZLI&imza=xyz".into(),
            key: None,
            range: None,
        };
        append_live_manifest(&parts, 0, &segment, 16).await.unwrap();
        let text = tokio::fs::read_to_string(parts.join(LIVE_MANIFEST))
            .await
            .unwrap();
        assert!(
            !text.contains("COK-GIZLI"),
            "sorgu sirri diske yazilmamali: {text}"
        );
        assert!(
            !text.contains("cdn.example.com"),
            "tam URL yazilmamali: {text}"
        );
        assert!(text.contains("seg-00000.part"), "dosya adi olmali: {text}");
        assert_eq!(
            parse_live_manifest_line(text.trim()),
            Some((0, 16, live_key(&segment))),
            "ozet dedup anahtari olarak geri yuklenmeli"
        );
        // Farklı sorgu aynı yolu verirse özet değişir (imzalı adresler ayrı sayılır).
        let baska = HlsSegment {
            url: "https://cdn.example.com/seg1.ts?token=BASKA".into(),
            ..segment.clone()
        };
        assert_ne!(live_key(&baska), live_key(&segment));
    }

    /// Senaryo sunucusu: her playlist isteğinde `playlists` sırasındaki
    /// gövde (sonuncusu tekrarlanır); `{addr}` gerçek adresle değişir.
    /// Segment gövdesi: adındaki bayt deseninden 16 bayt.
    async fn senaryo_sunucusu(playlists: Vec<String>) -> String {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let hits = Arc::new(AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let addr_spawn = addr.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let hits = hits.clone();
                let playlists = playlists.clone();
                let addr = addr_spawn.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let request = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let (body, content_type) = if path.ends_with(".m3u8") {
                        let round = hits.fetch_add(1, Ordering::SeqCst) + 1;
                        let idx = (round - 1).min(playlists.len() - 1);
                        (
                            playlists[idx].replace("{addr}", &addr),
                            "application/vnd.apple.mpegurl",
                        )
                    } else {
                        let index = path
                            .trim_start_matches("/seg")
                            .trim_end_matches(".ts")
                            .parse::<u8>()
                            .unwrap_or(0);
                        (String::from_utf8(vec![index; 16]).unwrap(), "video/mp2t")
                    };
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.write_all(body.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        format!("http://{addr}/live.m3u8")
    }

    async fn indir(parts: &Path, url: &str) -> Vec<u8> {
        let client = crate::engine::http::build_client();
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        download_playlist(
            &client,
            url,
            RequestHeaders::default(),
            parts,
            &cancel,
            &limiter,
            |_done, _total, _bytes| {},
        )
        .await
        .expect("indirme tamamlanmali");
        tokio::fs::read(parts.join("hls.part")).await.unwrap()
    }

    /// R6c: canlı devamda stream bitti (yeniden açılışta ENDLIST) —
    /// manifesto indeksleri sürmeli, pencere kaymış A korunmalı.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn endlist_gecisinde_canli_manifesto_korunur() {
        let playlist = "#EXTM3U\n#EXTINF:2.0,\nhttp://{addr}/seg2.ts\n#EXTINF:2.0,\nhttp://{addr}/seg3.ts\n#EXT-X-ENDLIST\n";
        let url = senaryo_sunucusu(vec![playlist.into()]).await;
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        tokio::fs::create_dir_all(&parts).await.unwrap();
        for (index, byte) in [(0usize, 1u8), (1usize, 2u8)] {
            tokio::fs::write(part_path(&parts, index), vec![byte; 16])
                .await
                .unwrap();
            let base = url
                .rsplit_once('/')
                .map(|(b, _)| b)
                .unwrap_or("http://127.0.0.1");
            let segment = HlsSegment {
                url: format!("{base}/seg{}.ts", index + 1),
                key: None,
                range: None,
            };
            append_live_manifest(&parts, index, &segment, 16)
                .await
                .unwrap();
        }
        let merged = indir(&parts, &url).await;
        assert_eq!(merged.len(), 48, "A,B,C birlesmeli (VOD yolu A'yi atardi)");
        assert_eq!(&merged[0..16], &vec![1u8; 16][..], "A korunmali");
        assert_eq!(&merged[16..32], &vec![2u8; 16][..], "B korunmali");
        assert_eq!(&merged[32..48], &vec![3u8; 16][..], "C index 2");
    }

    /// R6b/d: manifesto boyuyla uyuşmayan (yarım) segment yeniden indirilir;
    /// rename sonrası çökmede kalan sahipsiz dosya aynı indekse üzerine
    /// yazılır (yinelenmez).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn boyut_uyusmazligi_ve_sahipsiz_dosya_duzeltilir() {
        let playlist = "#EXTM3U\n#EXTINF:2.0,\nhttp://{addr}/seg1.ts\n#EXTINF:2.0,\nhttp://{addr}/seg2.ts\n#EXTINF:2.0,\nhttp://{addr}/seg3.ts\n#EXT-X-ENDLIST\n";
        let url = senaryo_sunucusu(vec![playlist.into()]).await;
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        tokio::fs::create_dir_all(&parts).await.unwrap();
        let base = url
            .rsplit_once('/')
            .map(|(b, _)| b)
            .unwrap_or("http://127.0.0.1");
        // A tam (16), B yarım (8 bayt, manifesto 16 diyor).
        tokio::fs::write(part_path(&parts, 0), vec![1u8; 16])
            .await
            .unwrap();
        tokio::fs::write(part_path(&parts, 1), vec![9u8; 8])
            .await
            .unwrap();
        // Rename sonrası çökme artığı: girdisiz seg-00002 (C'nin kopyası sanılan 'X').
        tokio::fs::write(part_path(&parts, 2), vec![b'X'; 16])
            .await
            .unwrap();
        for (index, _byte) in [(0usize, 1u8), (1usize, 2u8)] {
            let segment = HlsSegment {
                url: format!("{base}/seg{}.ts", index + 1),
                key: None,
                range: None,
            };
            append_live_manifest(&parts, index, &segment, 16)
                .await
                .unwrap();
        }
        let merged = indir(&parts, &url).await;
        assert_eq!(merged.len(), 48, "A,B,C");
        assert_eq!(&merged[0..16], &vec![1u8; 16][..], "A korunmali");
        assert_eq!(
            &merged[16..32],
            &vec![2u8; 16][..],
            "B yarim haliyle kalmamali, yeniden inmeli"
        );
        assert_eq!(&merged[32..48], &vec![3u8; 16][..], "C index 2");
    }

    /// Faz F3/R6 (Astra senaryosu): A,B kayıtlı; B'nin disk boyutu bozuldu
    /// (16→8). Pencere C,D iken onarım A,C,D üretir (B atlanır — mevcut
    /// politika korunur) ama manifesto B satırını tutmamalı; sonraki devam
    /// E ile A,C,D,E olur, C yinelenmez ve manifesto 4 tekil indeks taşır.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn bozuk_segment_onarimi_manifestoyu_kesmeli_ve_segment_yinelememeli() {
        let cd = "#EXTM3U\n#EXTINF:2.0,\nhttp://{addr}/seg3.ts\n#EXTINF:2.0,\nhttp://{addr}/seg4.ts\n#EXT-X-ENDLIST\n";
        let e = "#EXTM3U\n#EXTINF:2.0,\nhttp://{addr}/seg5.ts\n#EXT-X-ENDLIST\n";
        // Her `indir` çağrısı playlist'i iki kez yoklar (ilk çözüm + canlı
        // yoklama); sıralı liste bu tüketimi aynen izler.
        let url = senaryo_sunucusu(vec![cd.into(), cd.into(), e.into()]).await;
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        tokio::fs::create_dir_all(&parts).await.unwrap();
        let base = url
            .rsplit_once('/')
            .map(|(b, _)| b)
            .unwrap_or("http://127.0.0.1");
        // A tam, B kayıtlı (16) ama diskte 8 bayt (bozulmuş).
        tokio::fs::write(part_path(&parts, 0), vec![1u8; 16])
            .await
            .unwrap();
        tokio::fs::write(part_path(&parts, 1), vec![2u8; 8])
            .await
            .unwrap();
        for (index, _byte) in [(0usize, 1u8), (1usize, 2u8)] {
            let segment = HlsSegment {
                url: format!("{base}/seg{}.ts", index + 1),
                key: None,
                range: None,
            };
            append_live_manifest(&parts, index, &segment, 16)
                .await
                .unwrap();
        }

        let merged = indir(&parts, &url).await;
        assert_eq!(merged.len(), 48, "onarım A,C,D üretmeli (B atlandı)");
        assert_eq!(&merged[0..16], &vec![1u8; 16][..], "A korunmalı");
        assert_eq!(&merged[16..32], &vec![3u8; 16][..], "C index 1'e yazılmalı");
        assert_eq!(
            &merged[32..48],
            &vec![4u8; 16][..],
            "D index 2'ye yazılmalı"
        );

        // Kesik kuyruk manifestoda kalmamalı: 3 satır, tekil indeksler.
        let text = tokio::fs::read_to_string(parts.join(LIVE_MANIFEST))
            .await
            .unwrap();
        let satirlar: Vec<(usize, u64, LiveKey)> =
            text.lines().filter_map(parse_live_manifest_line).collect();
        assert_eq!(satirlar.len(), 3, "manifesto yalnız A,C,D taşımalı: {text}");
        let indeksler: Vec<usize> = satirlar.iter().map(|(i, _, _)| *i).collect();
        assert_eq!(indeksler, vec![0, 1, 2], "tekil ve sıralı indeksler");

        // Sonraki devam E: A,C,D,E — C yinelenmemeli (ACDCE regresyonu).
        let merged = indir(&parts, &url).await;
        assert_eq!(merged.len(), 64, "devam A,C,D,E üretmeli");
        assert_eq!(&merged[0..16], &vec![1u8; 16][..], "A");
        assert_eq!(&merged[16..32], &vec![3u8; 16][..], "C bir kez");
        assert_eq!(&merged[32..48], &vec![4u8; 16][..], "D");
        assert_eq!(&merged[48..64], &vec![5u8; 16][..], "E index 3");
        let text = tokio::fs::read_to_string(parts.join(LIVE_MANIFEST))
            .await
            .unwrap();
        let satirlar: Vec<(usize, u64, LiveKey)> =
            text.lines().filter_map(parse_live_manifest_line).collect();
        assert_eq!(satirlar.len(), 4, "manifesto 4 satır taşımalı: {text}");
        let mut indeksler: Vec<usize> = satirlar.iter().map(|(i, _, _)| *i).collect();
        indeksler.dedup();
        assert_eq!(indeksler, vec![0, 1, 2, 3], "4 tekil indeks");
    }

    /// Faz F3/R6: aynı indeks için manifesto yüklemede SON satır geçerli
    /// sayılır ve kesik kuyruk dosyadan da düşer (yinelenen satır göçü).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn canli_manifesto_son_satir_kazanir_ve_kuyruk_temizlenir() {
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        tokio::fs::create_dir_all(&parts).await.unwrap();
        tokio::fs::write(part_path(&parts, 0), vec![1u8; 16])
            .await
            .unwrap();
        let dogru = HlsSegment {
            url: "https://x/seg1.ts".into(),
            key: None,
            range: None,
        };
        let eski = format!(
            "{{\"i\":0,\"n\":999,\"f\":\"seg-00000.part\",\"h\":\"{hash}\",\"r\":null}}\n",
            hash = "deadbeefdeadbeef"
        );
        tokio::fs::write(parts.join(LIVE_MANIFEST), eski)
            .await
            .unwrap();
        append_live_manifest(&parts, 0, &dogru, 16).await.unwrap();
        // Kuyruk artığı: girdisi olan ama dosyası olmayan indeks 1.
        let artik = HlsSegment {
            url: "https://x/seg2.ts".into(),
            key: None,
            range: None,
        };
        append_live_manifest(&parts, 1, &artik, 16).await.unwrap();

        let session = load_live_session(&parts).await;
        assert_eq!(session.next_index, 1, "yalnız geçerli önek sürmeli");
        assert_eq!(session.written_bytes, 16);
        assert!(
            session.seen.contains(&live_key(&dogru)),
            "son satırın anahtarı görüldü sayılmalı"
        );
        assert!(!session.seen.contains(&live_key(&artik)));

        let text = tokio::fs::read_to_string(parts.join(LIVE_MANIFEST))
            .await
            .unwrap();
        let satirlar: Vec<(usize, u64, LiveKey)> =
            text.lines().filter_map(parse_live_manifest_line).collect();
        assert_eq!(
            satirlar,
            vec![(0, 16, live_key(&dogru))],
            "manifesto tek geçerli satıra inmeli: {text}"
        );
    }

    const MASTER: &str = "#EXTM3U\n\
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360\n\
low/index.m3u8\n\
#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080\n\
high/index.m3u8\n";

    fn media(text: &str, base: &str) -> HlsPlaylist {
        match parse_playlist(text, base) {
            Ok(ParsedPlaylist::Media(list)) => list,
            other => panic!("medya playlist bekleniyordu: {other:?}"),
        }
    }

    #[test]
    fn master_playlist_en_yuksek_varyanti_secer() {
        match parse_playlist(MASTER, "https://cdn.example.com/master.m3u8") {
            Ok(ParsedPlaylist::Master(url)) => {
                assert_eq!(url, "https://cdn.example.com/high/index.m3u8")
            }
            other => panic!("master bekleniyordu: {other:?}"),
        }
    }

    #[test]
    fn master_varyant_listesi_cozulur() {
        let text = "#EXTM3U\n\
            #EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360,NAME=\"360p\"\n\
            low/index.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080,CODECS=\"avc1.640028,mp4a.40.2\",NAME=\"1080p\"\n\
            high/index.m3u8\n\
            #EXT-X-STREAM-INF:RESOLUTION=1280x720\n\
            https://cdn.example.com/720/index.m3u8\n";
        let variants = parse_master_variants(text, "https://cdn.example.com/master.m3u8");
        assert_eq!(variants.len(), 3, "playlist sırası korunur: {variants:?}");
        assert_eq!(variants[0].url, "https://cdn.example.com/low/index.m3u8");
        assert_eq!(variants[0].bandwidth, 800_000);
        assert_eq!(variants[0].height, Some(360));
        assert_eq!(variants[0].name.as_deref(), Some("360p"));
        // Tırnak içindeki virgül CODECS değerini bölmez.
        assert_eq!(variants[1].codecs.as_deref(), Some("avc1.640028,mp4a.40.2"));
        assert_eq!(variants[1].height, Some(1080));
        assert_eq!(variants[1].name.as_deref(), Some("1080p"));
        // BANDWIDTH yoksa 0; mutlak adres aynen kalır.
        assert_eq!(variants[2].bandwidth, 0);
        assert_eq!(variants[2].url, "https://cdn.example.com/720/index.m3u8");
        // Medya playlist'inde varyant listesi boştur.
        assert!(
            parse_master_variants("#EXTM3U\n#EXTINF:6,\na.ts\n", "https://x/y.m3u8").is_empty()
        );
    }

    #[test]
    fn en_yuksek_bant_ve_esitlikte_ilk_secilir() {
        let variants = parse_master_variants(MASTER, "https://cdn.example.com/master.m3u8");
        assert_eq!(
            best_variant(&variants).map(|v| v.url.as_str()),
            Some("https://cdn.example.com/high/index.m3u8")
        );
        // Eşit bant: ilk varyant kazanır (eski davranış).
        let tie = "#EXTM3U\n\
            #EXT-X-STREAM-INF:BANDWIDTH=1000\n\
            a/index.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=1000\n\
            b/index.m3u8\n";
        let variants = parse_master_variants(tie, "https://x/master.m3u8");
        assert_eq!(
            best_variant(&variants).map(|v| v.url.as_str()),
            Some("https://x/a/index.m3u8")
        );
        assert_eq!(best_variant(&[]), None);
    }

    #[test]
    fn secili_varyant_adresi_baslangic_olur() {
        let master = "https://cdn.example.com/master.m3u8";
        // Geçerli varyant adresi: master seçimi atlanır, adres aynen başlar.
        assert_eq!(
            chosen_start_url(master, Some("https://cdn.example.com/low/index.m3u8")),
            "https://cdn.example.com/low/index.m3u8"
        );
        assert!(is_variant_url("https://cdn.example.com/low/index.m3u8"));
        assert!(is_variant_url(
            "http://cdn.example.com/low/index.m3u8?token=1"
        ));
        // Geçersiz değerler yoksayılır → otomatik (en yüksek bant) seçim.
        for format in [
            None,
            Some(""),
            Some("137"),
            Some("hls"),
            Some("low/index.m3u8"),
            Some("ftp://x/y.m3u8"),
            Some("//cdn.example.com/y.m3u8"),
        ] {
            assert_eq!(
                chosen_start_url(master, format),
                master,
                "gecersiz format otomatige dusmeli: {format:?}"
            );
        }
    }

    #[test]
    fn medya_playlist_segmentleri_cozulur() {
        let text = "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-TARGETDURATION:6\n\
#EXTINF:6.0,\n\
seg-1.ts\n\
#EXTINF:6.0,\n\
https://other.example.com/seg-2.ts\n\
#EXTINF:4.0,\n\
../son/seg-3.ts\n\
#EXT-X-ENDLIST\n";
        let list = media(text, "https://cdn.example.com/v/1/index.m3u8");
        assert_eq!(list.segments.len(), 3);
        assert!(list.segments[0].url.ends_with("/v/1/seg-1.ts"));
        assert_eq!(list.segments[1].url, "https://other.example.com/seg-2.ts");
        assert!(list.segments[2].url.ends_with("/v/son/seg-3.ts"));
        assert!(!list.live, "ENDLIST varsa canli degil");
        assert!(list.segments.iter().all(|s| s.key.is_none()));
    }

    #[test]
    fn endlist_yoksa_canli_isaretlenir() {
        let text = "#EXTM3U\n#EXTINF:6.0,\na.ts\n";
        assert!(media(text, "https://x/y.m3u8").live);
    }

    #[test]
    fn aes128_anahtari_ve_iv_cozulur() {
        let text = "#EXTM3U\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\",IV=0x000102030405060708090a0b0c0d0e0f\n\
#EXTINF:6.0,\n\
a.ts\n\
#EXT-X-ENDLIST\n";
        let list = media(text, "https://cdn.example.com/x/index.m3u8");
        let key = list.segments[0].key.as_ref().expect("anahtar var");
        assert_eq!(key.uri, "https://cdn.example.com/x/key.bin");
        assert_eq!(
            key.iv,
            Some([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15])
        );
    }

    #[test]
    fn drm_yontemi_reddedilir() {
        for method in ["SAMPLE-AES", "SAMPLE-AES-CTR", "ISO-23001-7"] {
            let text = format!(
                "#EXTM3U\n#EXT-X-KEY:METHOD={method},URI=\"skd://x\"\n#EXTINF:6,\na.ts\n#EXT-X-ENDLIST\n"
            );
            let err = parse_playlist(&text, "https://x/y.m3u8").expect_err("DRM reddedilmeli");
            assert!(err.contains("DRM"), "beklenen DRM mesaji, gelen: {err}");
            assert!(err.contains(method), "yontem adi mesajda: {err}");
        }
    }

    #[test]
    fn method_none_sifrelemeyi_kaldirir() {
        let text = "#EXTM3U\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"k.bin\"\n\
#EXTINF:6,\na.ts\n\
#EXT-X-KEY:METHOD=NONE\n\
#EXTINF:6,\nb.ts\n\
#EXT-X-ENDLIST\n";
        let list = media(text, "https://x/y.m3u8");
        assert!(list.segments[0].key.is_some());
        assert!(
            list.segments[1].key.is_none(),
            "METHOD=NONE anahtari kaldirir"
        );
    }

    #[test]
    fn byterange_parcalanir() {
        // Ayni dosyadan uc bolum: ikisinde offset acik, ucuncude devam eder.
        let text = "#EXTM3U\n\
#EXT-X-BYTERANGE:1000@0\n\
#EXTINF:6,\n\
a.ts\n\
#EXT-X-BYTERANGE:2000@1000\n\
#EXTINF:6,\n\
a.ts\n\
#EXT-X-BYTERANGE:500\n\
#EXTINF:6,\n\
a.ts\n\
#EXT-X-ENDLIST\n";
        let ParsedPlaylist::Media(list) = parse_playlist(text, "https://x/y.m3u8").unwrap() else {
            panic!("medya listesi bekleniyordu");
        };
        assert_eq!(list.segments.len(), 3);
        assert_eq!(list.segments[0].range, Some((0, 1000)));
        assert_eq!(list.segments[1].range, Some((1000, 2000)));
        assert_eq!(
            list.segments[2].range,
            Some((3000, 500)),
            "offset yoksa onceki parcanin bitisinden devam eder"
        );
    }

    #[test]
    fn byterange_olmayan_segmentte_aralik_yok() {
        let text = "#EXTM3U\n#EXTINF:6,\na.ts\n#EXT-X-ENDLIST\n";
        let ParsedPlaylist::Media(list) = parse_playlist(text, "https://x/y.m3u8").unwrap() else {
            panic!("medya listesi bekleniyordu");
        };
        assert_eq!(list.segments[0].range, None);
    }

    #[test]
    fn byterange_bozuk_deger_yok_sayilir() {
        let text = "#EXTM3U\n#EXT-X-BYTERANGE:abc\n#EXTINF:6,\na.ts\n#EXT-X-ENDLIST\n";
        let ParsedPlaylist::Media(list) = parse_playlist(text, "https://x/y.m3u8").unwrap() else {
            panic!("medya listesi bekleniyordu");
        };
        assert_eq!(list.segments[0].range, None, "bozuk deger aralik uretmez");
    }

    #[test]
    fn ext_x_map_init_parcasi_cozulur() {
        let text = "#EXTM3U\n\
#EXT-X-MAP:URI=\"init.mp4\"\n\
#EXTINF:6,\n\
a.m4s\n\
#EXT-X-ENDLIST\n";
        let list = media(text, "https://x/v/index.m3u8");
        assert_eq!(list.init.as_deref(), Some("https://x/v/init.mp4"));
        assert_eq!(list.segments.len(), 1);
    }

    #[test]
    fn iv_sequence_buyuk_sonlu_yazilir() {
        assert_eq!(iv_from_sequence(0), [0u8; 16]);
        let iv = iv_from_sequence(0x0102);
        assert_eq!(&iv[14..], &[0x01, 0x02]);
        assert_eq!(&iv[..14], &[0u8; 14]);
    }

    /// AES-128-CBC/PKCS7 gidiş-dönüş: şifrele → çöz → aynı düz metin.
    /// (Şifreleme yalnız testte; uygulama sadece çözer.)
    #[test]
    fn aes128_pkcs7_gidis_donus() {
        use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
        let key = [0x11u8; 16];
        let iv = [0x22u8; 16];
        let plain = b"attack at dawn, Hydra cok basli".to_vec();
        let cipher = cbc::Encryptor::<aes::Aes128>::new(&key.into(), &iv.into())
            .encrypt_padded_vec_mut::<Pkcs7>(&plain);
        let out = decrypt_aes128(&cipher, &key, &iv).unwrap();
        assert_eq!(out, plain);
        assert_ne!(cipher, plain, "sifreli metin duz metinden farkli");
    }

    /// NIST SP 800-38A F.2.1 (CBC-AES128) ilk blok vektörü, PKCS7 dolgusuyla
    /// tamamlanmış tek blok: son blok düz metin "6bc1…172a" + dolgu.
    #[test]
    fn aes128_nist_vektoru_ilk_blok() {
        let key: [u8; 16] = [
            0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf,
            0x4f, 0x3c,
        ];
        let iv: [u8; 16] = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x0f,
        ];
        use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
        // NIST ilk blok düz metni; PKCS7 için 16 baytlık blok tam dolgu ister.
        let block: [u8; 16] = [
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93,
            0x17, 0x2a,
        ];
        let buffer = block.to_vec();
        let cipher = cbc::Encryptor::<aes::Aes128>::new(&key.into(), &iv.into())
            .encrypt_padded_vec_mut::<Pkcs7>(&buffer);
        // Vektörün ilk 16 baytı NIST ile aynı olmalı (kanıt: doğru AES-CBC).
        assert_eq!(
            &cipher[..16],
            &[
                0x76, 0x49, 0xab, 0xac, 0x81, 0x19, 0xb2, 0x46, 0xce, 0xe9, 0x8e, 0x9b, 0x12, 0xe9,
                0x19, 0x7d
            ]
        );
        assert_eq!(decrypt_aes128(&cipher, &key, &iv).unwrap(), block.to_vec());
    }

    #[test]
    fn aes128_hatali_veri_reddedilir() {
        let key = [0u8; 16];
        let iv = [0u8; 16];
        assert!(decrypt_aes128(&[], &key, &iv).is_err(), "bos veri");
        assert!(
            decrypt_aes128(&[0u8; 17], &key, &iv).is_err(),
            "16'nin kati olmayan veri"
        );
        assert!(
            decrypt_aes128(&[0u8; 16], &[0u8; 8], &iv).is_err(),
            "kisa anahtar"
        );
    }
}
