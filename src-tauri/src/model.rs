//! Veri modeli ve saf yardimci hesaplar (ag yok, test edilebilir).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Tek parcanin altinda bolme yapmaya deger kabul edilen boyut.
pub const MIN_SEGMENT_SIZE: u64 = 1024 * 1024;
/// Ayni dosya icin ust sinir; sunuculari bogmayalim.
pub const MAX_CONNECTIONS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Queued,
    Downloading,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

impl Status {
    pub fn is_running(self) -> bool {
        matches!(self, Status::Downloading)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Dogrudan HTTP(S) dosya indirmesi (segmentli).
    Http,
    /// yt-dlp uzerinden medya indirmesi.
    Media,
    /// HLS (`.m3u8`) akisi: segmentler tek tek indirilip birlestirilir.
    Hls,
    /// DASH (`.mpd`) akisi: manifest cozulup segmentler indirilir.
    Dash,
    /// BitTorrent (magnet veya .torrent).
    Torrent,
}

impl Kind {
    /// Indirme sirasinda baglanti sayisi anlamli mi?
    #[allow(dead_code)] // torrent/medya ayrimi UI tarafinda kullaniliyor.
    pub fn is_http(self) -> bool {
        matches!(self, Kind::Http)
    }

    /// HLS: segmentler ayri isteklerle cekilir (Range bolme yok).
    #[allow(dead_code)] // arayüz tarafında tür ayrımı için.
    pub fn is_hls(self) -> bool {
        matches!(self, Kind::Hls)
    }

    /// DASH: manifest + segmentler (Range bolme yok).
    #[allow(dead_code)] // arayüz tarafında tür ayrımı için.
    pub fn is_dash(self) -> bool {
        matches!(self, Kind::Dash)
    }
}

/// Torrent suru istatistigi.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Swarm {
    #[serde(default)]
    pub peers: usize,
    #[serde(default)]
    pub seeders: usize,
    /// Toplam gonderilen bayt (tohumlama).
    #[serde(default)]
    pub uploaded: u64,
    /// Bu torrent icin indirilen bayt (oranin paydasi).
    #[serde(default)]
    pub downloaded: u64,
}

/// Tohum orani = gonderilen / indirilen.
///
/// Indirilen 0 ise oran tanimsizdir (`None`): "1.00" gibi yaniltici bir deger
/// gostermek yerine arayuz "—" yazar.
pub fn seed_ratio(uploaded: u64, downloaded: u64) -> Option<f64> {
    if downloaded == 0 {
        return None;
    }
    Some(uploaded as f64 / downloaded as f64)
}

/// Orani arayuzde gosterilecek bicime cevirir ("1.25", "0.00", "—").
/// Arayüz kendi `seedRatioLabel`'ını kullanır; bu yardımcı Rust tarafı/testler için.
#[allow(dead_code)]
pub fn ratio_label(uploaded: u64, downloaded: u64) -> String {
    match seed_ratio(uploaded, downloaded) {
        Some(ratio) => format!("{ratio:.2}"),
        None => "—".to_string(),
    }
}

/// Gecici hatadan sonra yapilan tekrar deneme durumu.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Retry {
    /// Kacinci deneme calisiyor (1 = ilk tekrar).
    pub attempt: u32,
    pub max: u32,
    /// Bu denemeden once beklenen sure (ms).
    pub wait_ms: u64,
}

/// Torrent icindeki tek dosya. `included=false` ise indirilmez.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TorrentFile {
    pub index: usize,
    /// Torrent kokune gore yol, `/` ayirici ile.
    pub path: String,
    pub length: u64,
    #[serde(default = "default_true")]
    pub included: bool,
}

fn default_true() -> bool {
    true
}

/// Secili dosyalarin toplam boyutu. Hicbiri secili degilse `None`.
pub fn selected_total(files: &[TorrentFile]) -> Option<u64> {
    let mut any = false;
    let mut sum = 0u64;
    for file in files.iter().filter(|f| f.included) {
        any = true;
        sum = sum.saturating_add(file.length);
    }
    any.then_some(sum)
}

/// `files` listesine gore `included` bayraklarini gunceller.
/// Bos liste (hicbir dosya secilmedi) hatadir: torrent bosa inmez.
pub fn apply_selection(files: &mut [TorrentFile], selected: &[usize]) -> Result<(), String> {
    if selected.is_empty() {
        return Err("En az bir dosya seçmelisin".into());
    }
    for file in files.iter_mut() {
        file.included = selected.contains(&file.index);
    }
    if !files.iter().any(|f| f.included) {
        return Err("Seçilen dosya numaraları bu torrent'te yok".into());
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub index: usize,
    /// Ilk baytin mutlak ofseti (dahil).
    pub start: u64,
    /// Son baytin mutlak ofseti (dahil). `None` = boyut bilinmiyor, akis.
    pub end: Option<u64>,
    /// Bu segmentte simdiye kadar yazilan bayt.
    pub done: u64,
}

impl Segment {
    pub fn total_len(&self) -> Option<u64> {
        self.end.map(|end| end.saturating_sub(self.start) + 1)
    }

    pub fn remaining(&self) -> Option<u64> {
        self.total_len().map(|len| len.saturating_sub(self.done))
    }

    /// Bu segment icin istenecek `Range` basligi (bos segmentte `None`).
    pub fn range_header(&self) -> Option<String> {
        match (self.end, self.remaining()) {
            (Some(_), Some(0)) => None,
            (Some(end), _) => Some(format!("bytes={}-{}", self.start + self.done, end)),
            (None, _) if self.done > 0 => Some(format!("bytes={}-", self.start + self.done)),
            (None, _) => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    pub id: String,
    pub url: String,
    pub filename: String,
    pub dir: PathBuf,
    pub kind: Kind,
    pub status: Status,
    pub total_bytes: Option<u64>,
    pub downloaded_bytes: u64,
    pub segments: Vec<Segment>,
    /// Sunucu Range destekliyorsa duraklat/devam mumkun.
    pub resumable: bool,
    pub speed_bps: u64,
    /// 0..1; toplam boyut bilinmediginde yt-dlp yuzdesi.
    #[serde(default)]
    pub progress: Option<f64>,
    pub error: Option<String>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
    pub connections: usize,
    /// Medya indirmesinde kaynak sayfa (referer) bilgisi.
    #[serde(default)]
    pub referer: Option<String>,
    /// Giriş isteyen siteler için oturum çerezi (`name=value; ...`).
    /// Tarayıcı eklentisinden gelir.
    ///
    /// Giriş isteyen siteler için oturum çerezi (`name=value; ...`).
    ///
    /// Diskte kalıcıdır (duraklat/devam ve yeniden açılışta aynı çerezle
    /// sürsün) ama API/olay çıkışına **asla** çıkmaz: `Download` hem
    /// `downloads.json` kaydı hem API/olay çıkışı (`GET /downloads`, SSE
    /// `/events`, `downloads:changed`) için aynı `Serialize`'i kullanır;
    /// bu yüzden tüm çıkış noktaları `sanitized_for_api()` klonunu kullanır.
    /// `store.save()` orijinal kaydı yazar (çerez diskte kalır).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookie: Option<String>,
    #[serde(default)]
    pub mime: Option<String>,
    #[serde(default)]
    pub file_path: Option<PathBuf>,
    /// Medya indirmesinde secilen yt-dlp format kimligi.
    #[serde(default)]
    pub format: Option<String>,
    /// Torrent suru durumu.
    #[serde(default)]
    pub swarm: Option<Swarm>,
    /// Torrent icin bilgi ozeti (magnet) veya kaynak.
    #[serde(default)]
    pub source: Option<String>,
    /// Torrent dosya listesi ve secim durumu (coklu dosya torrentlerinde).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub torrent_files: Option<Vec<TorrentFile>>,
    /// Gecici hatadan sonra yeniden deneniyorsa dolu.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry: Option<Retry>,
    /// Bu indirmeye özel hız limiti (KB/sn). `None` = küresel ayar,
    /// `Some(0)` = sınırsız (küresel limiti de ezer). API'de görünür
    /// (`null` = küresel).
    #[serde(default)]
    pub speed_limit_kbps: Option<u64>,
    /// Bu zamandan önce indirme başlamaz (RFC 3339 metni). `None` = yok.
    /// API'de görünür (`null` = yok).
    #[serde(default)]
    pub not_before: Option<String>,
    /// Ek HTTP başlıkları. Diskte kalıcı (resume'da aynı başlıklar gerekir)
    /// ama API çıkışına çıkmaz (`sanitized_for_api` temizler).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_headers: Option<BTreeMap<String, String>>,
    /// Bu indirmeye özel proxy. `None` = küresel, `Some("")` = bu indirmede
    /// proxy yok, `Some(v)` = o proxy. Diskte kalıcı, API çıkışına çıkmaz.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proxy_url: Option<String>,
    /// Probe'dan saklanan **güçlü** ETag (`"..."`); zayıf (`W/`) ETag
    /// saklanmaz. Devam segment isteklerinde `If-Range` olarak gönderilir:
    /// kaynak indirme sırasında değiştiyse sunucu 200 döner ve sessiz
    /// birleştirme yerine kalıcı "kaynak değişti" hatası verilir.
    /// Eski kayıtlarda alan yoktur → `None` (davranış değişmez).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
}

impl Download {
    #[allow(dead_code)] // UI ayni hesabi kendi tarafinda yapar; model API'si olarak duruyor.
    pub fn fraction(&self) -> f64 {
        if let Some(total) = self.total_bytes {
            if total > 0 {
                return (self.downloaded_bytes as f64 / total as f64).clamp(0.0, 1.0);
            }
        }
        self.progress.unwrap_or(0.0).clamp(0.0, 1.0)
    }

    #[allow(dead_code)]
    pub fn eta_secs(&self) -> Option<u64> {
        if self.status != Status::Downloading || self.speed_bps == 0 {
            return None;
        }
        let total = self.total_bytes?;
        let remaining = total.saturating_sub(self.downloaded_bytes);
        if remaining == 0 {
            return Some(0);
        }
        Some(remaining / self.speed_bps)
    }

    /// API/olay çıkışı için güvenli klon: sır taşıyabilecek alanlar
    /// (çerez, ek başlıklar, indirmeye özel proxy) temizlenir.
    ///
    /// Disk kaydı (`store.save()`) bu klonu **kullanmaz** — orijinal kayıt
    /// kalıcıdır; temizlik yalnız çıkış noktalarında (klon üzerinde) yapılır.
    /// Sır taşıyabilecek üç alanı (çerez, ek başlıklar, indirmeye özel
    /// proxy) temizler. API klonu ve bitiş temizliği bunu paylaşır.
    pub fn clear_secrets(&mut self) {
        self.cookie = None;
        self.extra_headers = None;
        self.proxy_url = None;
    }

    /// Bitişte sır temizliği (Faz C1/G2): yalnız `Completed` ve `Cancelled`
    /// kayıtta köşeler (`cookie`/`extra_headers`/`proxy_url`) silinir.
    ///
    /// Gerekçe: `Failed` kaydı aynı kayıt üzerinden **resume** edilir —
    /// çerez/başlık/proxy silinirse retry girişsiz kalır, bu yüzden `Failed`
    /// korunur. `Completed` (resume reddedilir: "zaten tamamlanmış") ve
    /// `Cancelled` (resume "atla" sayılır, parçalar silinmiş) aynı kayıttan
    /// asla sürdürülmez; sırların diskte kalması yalnız sızıntı riski.
    /// `Queued`/`Paused`/`Downloading` de korunur (devam aynı çerezi ister).
    pub fn clear_secrets_when_finished(&mut self) {
        if matches!(self.status, Status::Completed | Status::Cancelled) {
            self.clear_secrets();
        }
    }

    pub fn sanitized_for_api(&self) -> Download {
        let mut clone = self.clone();
        clone.clear_secrets();
        clone
    }
}

/// RFC 3339 metnini epoch saniyesine çevirir; ayrıştırılamazsa `None`.
///
/// Projede zaten `chrono` bağımlılığı var (doğrudan tarih ayrıştırıcı),
/// bu yüzden el yazısı ayrıştırıcı yerine `chrono` kullanıldı: geçersiz
/// ay/gün (ör. 13. ay, 30 Şubat) ve bozuk biçim reddedilir.
pub fn parse_rfc3339_epoch(value: &str) -> Option<i64> {
    let value = value.trim();
    // chrono boşluk ayırıcısını da kabul ediyor; RFC 3339 'T' ister.
    let bytes = value.as_bytes();
    if bytes.len() < 11 || (bytes[10] != b'T' && bytes[10] != b't') {
        return None;
    }
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.timestamp())
}

/// Liste için `sanitized_for_api` kısayolu (çıkış noktaları bunu kullanır).
pub fn sanitized_list_for_api(items: &[Download]) -> Vec<Download> {
    items.iter().map(|d| d.sanitized_for_api()).collect()
}

/// Tum acik indirmelerin toplam soket butcesi. `connections` ayari dosya basina
/// ust sinirdir; ayni anda N indirme varsa butce paylasilir. Aksi halde
/// "10 indirme × 16 baglanti = 160 soket" olusup tek tek akislarin hizi da
/// toplam hiz da dusuyordu (kullanici bildirimi: "eszamanli indirmelerde hiz bolunuyor").
/// 64: 45 Mbps hatta 10 eszamanli indirme dosya basina 6 baglanti alir; sunucu
/// baglanti basina limit koydugunda tek dosya 3 baglantiya mahkum kalmasin.
pub const MAX_TOTAL_CONNECTIONS: usize = 64;

/// Ayni anda calisan indirmelere baglanti butcesini paylastirir.
///
/// Ornek: 1 indirme → 16, 4 → 16, 10 → 6.
pub fn fair_connections(connections: usize, active: usize) -> usize {
    let connections = connections.clamp(1, MAX_CONNECTIONS);
    let active = active.max(1);
    let share = (MAX_TOTAL_CONNECTIONS / active).max(1);
    connections.min(share).max(1)
}

/// Dosyayi `connections` parcaya boler. `end` dahildir, parcalar arasinda
/// bosluk veya cakisma olmaz; toplam uzunluk her zaman `total`a esittir.
pub fn plan_segments(total: Option<u64>, resumable: bool, connections: usize) -> Vec<Segment> {
    let Some(total) = total else {
        return vec![Segment {
            index: 0,
            start: 0,
            end: None,
            done: 0,
        }];
    };
    if total == 0 {
        return Vec::new();
    }

    let max_parts = if resumable {
        let by_size = total.div_ceil(MIN_SEGMENT_SIZE).max(1);
        by_size.min(connections.clamp(1, MAX_CONNECTIONS) as u64)
    } else {
        1
    };
    let parts = max_parts.max(1);
    let base = total / parts;
    let extra = total % parts;

    let mut segments = Vec::with_capacity(parts as usize);
    let mut cursor = 0u64;
    for index in 0..parts {
        let len = base + if index < extra { 1 } else { 0 };
        let start = cursor;
        let end = start + len - 1;
        segments.push(Segment {
            index: index as usize,
            start,
            end: Some(end),
            done: 0,
        });
        cursor = end + 1;
    }
    debug_assert_eq!(cursor, total);
    debug_assert_eq!(segments_len(&segments), Some(total));
    segments
}

/// Diskten okunan parca boyutlarini planla karsilastirir.
///
/// `observed`: (segment indeksi, diskteki bayt). Planda olup `observed`'ta
/// bulunmayan segment **0 bayt** sayilir (hic yazilmamis).
///
/// Donen: `(diskteki toplam bayt, ilk sorun)`. Boyutu bilinmeyen segment
/// (`end == None`, canli akis) dogrulanamaz ve atlanir: sahte hata uretmez.
pub fn verify_parts(observed: &[(usize, u64)], segments: &[Segment]) -> (u64, Option<String>) {
    let mut total = 0u64;
    let mut problem = None;
    for seg in segments {
        let size = observed
            .iter()
            .find(|(index, _)| *index == seg.index)
            .map(|(_, size)| *size)
            .unwrap_or(0);
        total = total.saturating_add(size);
        if problem.is_none() {
            if let Some(expected) = seg.total_len() {
                if size != expected {
                    problem = Some(format!(
                        "{}. parca eksik: {size}/{expected} bayt",
                        seg.index
                    ));
                }
            }
        }
    }
    (total, problem)
}

/// Planin toplam uzunlugunu dogrular (testler ve guvenlik agi icin).
pub fn segments_len(segments: &[Segment]) -> Option<u64> {
    let mut sum = 0u64;
    for seg in segments {
        sum = sum.checked_add(seg.total_len()?)?;
    }
    Some(sum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parca_boyutlari_planla_karsilastirilir() {
        // 4 MB, 4 bağlantı → her parça 1 MB (MIN_SEGMENT_SIZE sınırı).
        let total: u64 = 4 * 1024 * 1024;
        let part: u64 = 1024 * 1024;
        let segments = plan_segments(Some(total), true, 4);
        assert_eq!(segments.len(), 4, "4 MB dört parçaya bölünmeli");
        let full: Vec<(usize, u64)> = segments
            .iter()
            .map(|s| (s.index, s.total_len().unwrap()))
            .collect();

        // 1) Her parça tam: toplam doğru, sorun yok.
        assert_eq!(verify_parts(&full, &segments), (total, None));

        // 2) Bir parça eksik yazılmış (10 bayt): sorun parçayı adlandırır,
        //    toplam diskteki gerçek baytı yansıtır.
        let mut short = full.clone();
        short[2].1 -= 10;
        let (seen, problem) = verify_parts(&short, &segments);
        assert_eq!(seen, total - 10, "toplam diskteki gerçek boyuttan gelmeli");
        let problem = problem.expect("eksik parça sorun bildirmeli");
        assert!(
            problem.contains('2') && problem.contains(&format!("{}/{part}", part - 10)),
            "sorun mesajı parçayı ve boyutu içermeli: {problem}"
        );

        // 3) Hiç yazılmamış parça: 0 bayt kabul edilir, yine sorun.
        let missing = &full[..2];
        let (seen3, problem3) = verify_parts(missing, &segments);
        assert_eq!(seen3, 2 * part, "eksik parça 0 sayılmalı");
        assert!(problem3.is_some(), "hiç yazılmamış parça sorun bildirmeli");
    }

    #[test]
    fn boyutu_bilinmeyen_parca_dogrulamayi_engellemez() {
        // Canlı akışta `end` yok: beklenti kurulamaz, sorun üretilmemeli.
        let segments = plan_segments(None, true, 4);
        assert_eq!(segments.len(), 1);
        let observed = vec![(segments[0].index, 12_345)];
        assert_eq!(verify_parts(&observed, &segments), (12_345, None));
    }

    #[test]
    fn tohum_orani_hesaplanir() {
        assert_eq!(seed_ratio(0, 0), None, "indirilen yoksa oran tanimsiz");
        assert_eq!(seed_ratio(500, 0), None);
        assert_eq!(seed_ratio(0, 1000), Some(0.0));
        assert_eq!(seed_ratio(1000, 1000), Some(1.0));
        assert_eq!(seed_ratio(2500, 1000), Some(2.5));
        // Etiket: iki ondalik, tanimsizda tire.
        assert_eq!(ratio_label(1250, 1000), "1.25");
        assert_eq!(ratio_label(0, 0), "—");
        assert_eq!(ratio_label(10, 100), "0.10");
    }

    #[test]
    fn eski_suru_kaydinda_swarm_alani_uyumlu() {
        // v0.3.4 oncesi kayitlarda uploaded/downloaded yok: varsayilan 0 olmali.
        let json = r#"{"peers":3,"seeders":2}"#;
        let swarm: Swarm = serde_json::from_str(json).unwrap();
        assert_eq!(swarm.peers, 3);
        assert_eq!(swarm.uploaded, 0);
        assert_eq!(swarm.downloaded, 0);
        // Ve oran tanimsiz kalir (yaniltici "1.00" yok).
        assert_eq!(seed_ratio(swarm.uploaded, swarm.downloaded), None);
    }

    #[test]
    fn bilinmeyen_boyut_tek_akis_olur() {
        let segs = plan_segments(None, true, 8);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].end, None);
    }

    #[test]
    fn range_desteklemeyen_sunucu_tek_parca() {
        let segs = plan_segments(Some(50 * 1024 * 1024), false, 8);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].start, 0);
        assert_eq!(segs[0].end, Some(50 * 1024 * 1024 - 1));
    }

    #[test]
    fn kucuk_dosya_tek_parca() {
        let segs = plan_segments(Some(200 * 1024), true, 8);
        assert_eq!(segs.len(), 1);
        assert_eq!(segments_len(&segs), Some(200 * 1024));
    }

    #[test]
    fn sifir_boyut_segment_uretmez() {
        assert!(plan_segments(Some(0), true, 8).is_empty());
    }

    #[test]
    fn parcalar_bosluksuz_ve_tam_ortuler() {
        for total in [
            1u64,
            1023,
            1024 * 1024,
            1024 * 1024 + 1,
            12_345_678,
            999_999_999,
        ] {
            for conns in [1usize, 2, 3, 7, 8, 16, 99] {
                let segs = plan_segments(Some(total), true, conns);
                assert_eq!(
                    segments_len(&segs),
                    Some(total),
                    "total={total} conns={conns}"
                );
                assert_eq!(segs[0].start, 0);
                assert_eq!(segs.last().unwrap().end, Some(total - 1));
                for pair in segs.windows(2) {
                    assert_eq!(pair[0].end.unwrap() + 1, pair[1].start);
                }
                assert!(segs.len() <= conns.clamp(1, MAX_CONNECTIONS));
            }
        }
    }

    #[test]
    fn baglanti_butcesi_eszamanli_indirmelere_paylastirilir() {
        // Kullanici bildirimi: eszamanli indirmelerde hiz bolunuyor.
        // Toplam soket sayisi MAX_TOTAL_CONNECTIONS'i asmamali.
        assert_eq!(fair_connections(16, 1), 16);
        assert_eq!(fair_connections(16, 2), 16);
        assert_eq!(fair_connections(16, 3), 16);
        assert_eq!(fair_connections(16, 4), 16);
        assert_eq!(fair_connections(16, 5), 12);
        assert_eq!(fair_connections(16, 10), 6);
        // Asiri istek de butceye uyar, ayar 1 ise tek baglanti kalir.
        assert_eq!(fair_connections(99, 4), 16);
        assert_eq!(fair_connections(1, 4), 1);
        assert_eq!(fair_connections(0, 0), 1);
        for active in 1..=10usize {
            assert!(
                fair_connections(16, active) * active <= MAX_TOTAL_CONNECTIONS,
                "active={active}"
            );
        }
    }

    #[test]
    fn range_header_dogru_hesaplanir() {
        let mut seg = Segment {
            index: 0,
            start: 1000,
            end: Some(1999),
            done: 0,
        };
        assert_eq!(seg.range_header().as_deref(), Some("bytes=1000-1999"));
        seg.done = 500;
        assert_eq!(seg.range_header().as_deref(), Some("bytes=1500-1999"));
        seg.done = 1000;
        assert_eq!(seg.range_header(), None);

        let open = Segment {
            index: 0,
            start: 0,
            end: None,
            done: 10,
        };
        assert_eq!(open.range_header().as_deref(), Some("bytes=10-"));
        assert_eq!(
            Segment {
                index: 0,
                start: 0,
                end: None,
                done: 0
            }
            .range_header(),
            None
        );
    }

    #[test]
    fn ilerleme_ve_eta() {
        let mut d = Download {
            id: "x".into(),
            url: "u".into(),
            filename: "f".into(),
            dir: PathBuf::from("."),
            kind: Kind::Http,
            status: Status::Downloading,
            total_bytes: Some(1000),
            downloaded_bytes: 400,
            segments: vec![],
            resumable: true,
            speed_bps: 100,
            progress: None,
            error: None,
            created_at: 0,
            finished_at: None,
            connections: 4,
            referer: None,
            cookie: None,
            mime: None,
            file_path: None,
            format: None,
            swarm: None,
            source: None,
            torrent_files: None,
            retry: None,
            speed_limit_kbps: None,
            not_before: None,
            extra_headers: None,
            proxy_url: None,
            etag: None,
        };
        assert!((d.fraction() - 0.4).abs() < 1e-9);
        assert_eq!(d.eta_secs(), Some(6));
        d.speed_bps = 0;
        assert_eq!(d.eta_secs(), None);
    }

    fn ornek_indirme(cookie: Option<String>) -> Download {
        Download {
            id: "x".into(),
            url: "https://ornek.test/dosya.bin".into(),
            filename: "dosya.bin".into(),
            dir: PathBuf::from("."),
            kind: Kind::Http,
            status: Status::Queued,
            total_bytes: Some(1000),
            downloaded_bytes: 0,
            segments: vec![],
            resumable: true,
            speed_bps: 0,
            progress: None,
            error: None,
            created_at: 0,
            finished_at: None,
            connections: 4,
            referer: None,
            cookie,
            mime: None,
            file_path: None,
            format: None,
            swarm: None,
            source: None,
            torrent_files: None,
            retry: None,
            speed_limit_kbps: None,
            not_before: None,
            extra_headers: None,
            proxy_url: None,
            etag: None,
        }
    }

    /// Güvenlik (H1): oturum çerezi API çıkışına (`sanitized_for_api`)
    /// karışmamalı — `/downloads`, SSE `/events` ve `downloads:changed`
    /// bu klonu kullanır ve yakalama sunucusu token'sızdır. Buna karşılık
    /// disk serileştirmesinde (orijinal kayıt) çerez **kalıcıdır**: uygulama
    /// yeniden açılınca duraklatılmış indirme çerezle sürer.
    #[test]
    fn cookie_api_ciktisinda_yok_ama_diskte_var() {
        let mut d = ornek_indirme(Some("oturum=gizli-deger; baska=1".into()));
        d.extra_headers = Some(BTreeMap::from([(
            "X-Gizli".to_string(),
            "baslik-degeri".to_string(),
        )]));
        d.proxy_url = Some("http://127.0.0.1:8080".into());

        // API klonu: üç sır alanı da yok.
        let temiz = d.sanitized_for_api();
        let json = serde_json::to_string(&temiz).unwrap();
        for alan in ["\"cookie\"", "\"extraHeaders\"", "\"proxyUrl\""] {
            assert!(!json.contains(alan), "{alan} API ciktisina cikmali: {json}");
        }
        for deger in ["gizli-deger", "baslik-degeri", "127.0.0.1:8080"] {
            assert!(
                !json.contains(deger),
                "{deger} API ciktisina cikmali: {json}"
            );
        }
        assert!(temiz.cookie.is_none());
        assert!(temiz.extra_headers.is_none());
        assert!(temiz.proxy_url.is_none());
        // Görünür alanlar API klonunda korunur.
        assert!(json.contains("\"speedLimitKbps\":null"), "{json}");
        assert!(json.contains("\"notBefore\":null"), "{json}");

        // Orijinal kayıt diskte kalıcı: üç alan da serileştirmede var ve
        // geri yüklenince aynen gelir.
        let disk = serde_json::to_string(&d).unwrap();
        assert!(
            disk.contains("gizli-deger"),
            "cookie diskte kalmali: {disk}"
        );
        assert!(
            disk.contains("extraHeaders"),
            "extraHeaders diskte kalmali: {disk}"
        );
        assert!(disk.contains("proxyUrl"), "proxyUrl diskte kalmali: {disk}");
        let yuklenen: Download = serde_json::from_str(&disk).unwrap();
        assert_eq!(
            yuklenen.cookie.as_deref(),
            Some("oturum=gizli-deger; baska=1")
        );
        assert_eq!(yuklenen.proxy_url.as_deref(), Some("http://127.0.0.1:8080"));

        // Geriye uyumluluk: eski kayıttaki çerez yine yüklenir. (Disk JSON'unda
        // cookie zaten var; yinelenen anahtar üretmemek için cookie'siz
        // sanitize edilmiş JSON'a eklenir.)
        let eski = json.replacen('{', "{\"cookie\":\"oturum=eski-deger\",", 1);
        let yuklenen: Download = serde_json::from_str(&eski).unwrap();
        assert_eq!(yuklenen.cookie.as_deref(), Some("oturum=eski-deger"));
        // Eski kayıtta yeni alanlar yoksa varsayılan (None) gelir.
        assert_eq!(yuklenen.speed_limit_kbps, None);
        assert_eq!(yuklenen.not_before, None);
        assert_eq!(yuklenen.extra_headers, None);
        assert_eq!(yuklenen.proxy_url, None);
    }

    /// Faz C1/G2 bitiş temizliği kararı: sırlar yalnız `Completed` ve
    /// `Cancelled` kayıtta silinir; `Failed` (resume aynı kaydı sürdürür)
    /// ve çalışan/duraklatılmış kayıtta korunur.
    #[test]
    fn bitiste_sir_temizligi_yalniz_tamamlanan_ve_iptalde() {
        fn sirli(status: Status) -> Download {
            let mut d = ornek_indirme(Some("oturum=gizli".into()));
            d.status = status;
            d.extra_headers = Some(BTreeMap::from([("X-Gizli".into(), "deger".into())]));
            d.proxy_url = Some("http://127.0.0.1:8080".into());
            d
        }
        for status in [Status::Completed, Status::Cancelled] {
            let mut d = sirli(status);
            d.clear_secrets_when_finished();
            assert!(
                d.cookie.is_none() && d.extra_headers.is_none() && d.proxy_url.is_none(),
                "{status:?} kayitta sir kalmali degil"
            );
        }
        for status in [
            Status::Failed,
            Status::Paused,
            Status::Queued,
            Status::Downloading,
        ] {
            let mut d = sirli(status);
            d.clear_secrets_when_finished();
            assert_eq!(d.cookie.as_deref(), Some("oturum=gizli"), "{status:?}");
            assert!(
                d.extra_headers.is_some() && d.proxy_url.is_some(),
                "{status:?}"
            );
        }
        // Temizlik disk serileştirmesine de yansır: biten kayıtta değerler yok.
        let mut done = sirli(Status::Completed);
        done.clear_secrets_when_finished();
        let disk = serde_json::to_string(&done).unwrap();
        assert!(
            !disk.contains("gizli") && !disk.contains("127.0.0.1:8080"),
            "{disk}"
        );
    }

    #[test]
    fn etag_alani_eski_kayitla_uyumlu() {
        // Yeni kayıt: güçlü ETag diskte kalıcı olarak gidip gelir.
        let mut d = ornek_indirme(None);
        d.etag = Some("\"abc123\"".into());
        let disk = serde_json::to_string(&d).unwrap();
        assert!(disk.contains("\"etag\":\"\\\"abc123\\\"\""), "{disk}");
        let yuklenen: Download = serde_json::from_str(&disk).unwrap();
        assert_eq!(yuklenen.etag.as_deref(), Some("\"abc123\""));

        // Eski kayıt: etag alanı hiç yok → varsayılan None, yükleme aynen.
        let eski = disk.replace(",\"etag\":\"\\\"abc123\\\"\"", "");
        assert!(!eski.contains("etag"), "alan kalmamali: {eski}");
        let yuklenen: Download = serde_json::from_str(&eski).unwrap();
        assert_eq!(yuklenen.etag, None);
    }

    #[test]
    fn rfc3339_ayristirici_sinirlari() {
        // Geçerli: Z, saat dilimi ofseti, kesirli saniye.
        assert_eq!(parse_rfc3339_epoch("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_epoch("1970-01-01T03:00:00+03:00"), Some(0));
        assert_eq!(
            parse_rfc3339_epoch("2026-12-14T02:00:00+03:00"),
            parse_rfc3339_epoch("2026-12-13T23:00:00Z")
        );
        assert!(parse_rfc3339_epoch("2026-12-14T02:00:00.500Z").is_some());
        // Geçersiz ay/gün/saat ve bozuk biçim reddedilir.
        for kotu in [
            "2026-13-14T02:00:00Z",
            "2026-02-30T02:00:00Z",
            "2026-12-14T25:00:00Z",
            "2026-12-14",
            "2026-12-14 02:00:00Z",
            "yarin",
            "",
        ] {
            assert_eq!(parse_rfc3339_epoch(kotu), None, "reddedilmeli: {kotu}");
        }
    }
}
