//! Diskte kalici durum: indirme listesi + ayarlar (`downloads.json`).

use crate::model::{Download, Status};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};

pub const STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Bos ise isletim sisteminin Indirilenler klasoru kullanilir.
    pub download_dir: PathBuf,
    /// Ayni anda calisan indirme sayisi.
    pub max_concurrent: usize,
    /// Dosya basina baglanti (segment) sayisi.
    pub connections: usize,
    /// 0 = sinirsiz.
    pub speed_limit_kbps: u64,
    pub capture_enabled: bool,
    pub capture_port: u16,
    /// Bos ise PATH / resources icinden bulunur.
    pub ytdlp_path: String,
    /// Uygulama acilirken yarim kalanlari kaldigi yerden surdur.
    pub auto_resume: bool,
    /// Eklenti her indirmede panel gostersin mi?
    pub ask_on_download: bool,
    /// Sayfadan oge secme (avci modu) varsayilan durumu.
    pub hunter_enabled: bool,
    /// Telefon/tablet icin web arayuzu.
    pub web_enabled: bool,
    pub web_port: u16,
    /// Web arayuzunun dinleyecegi adres (`0.0.0.0` tum arayuzler).
    pub web_bind: String,
    /// Bos degilse web arayuzu token ister.
    pub web_token: String,
    /// Web arayuzu HTTPS (kendinden imzali sertifika) ile servis edilsin mi?
    /// Varsayilan kapali; acildiginda LAN'daki token trafigi sifrelenir.
    #[serde(default)]
    pub web_tls: bool,
    /// BitTorrent motoru.
    pub torrent_enabled: bool,
    /// Indirme bitince/hata olunca isletim sistemi bildirimi goster.
    pub notify_on_finish: bool,
    /// HTTP/SOCKS5 proxy (`http://host:port`, `socks5://host:port`). Bos = yok.
    pub proxy_url: String,
    /// Arayuz dili: `tr` (varsayilan) veya `en`.
    #[serde(default)]
    pub language: String,
    /// Acilista yeni surum var mi diye sessizce kontrol et.
    #[serde(default = "default_true")]
    pub update_check: bool,
    /// Panodaki baglanti kopyalaninca adres alanini doldur. Gizlilik: varsayilan kapali.
    #[serde(default)]
    pub clipboard_watch: bool,
    /// Zamanlanmis indirme penceresi baslangici (`"HH:MM"`, bos = kisit yok).
    #[serde(default)]
    pub schedule_start: String,
    /// Zamanlanmis indirme penceresi bitisi (`"HH:MM"`, bos = kisit yok).
    #[serde(default)]
    pub schedule_end: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            download_dir: PathBuf::new(),
            max_concurrent: 3,
            connections: 8,
            speed_limit_kbps: 0,
            capture_enabled: true,
            capture_port: 6712,
            ytdlp_path: String::new(),
            auto_resume: true,
            ask_on_download: true,
            hunter_enabled: false,
            web_enabled: false,
            web_port: 6790,
            web_bind: "0.0.0.0".into(),
            web_token: String::new(),
            web_tls: false,
            torrent_enabled: true,
            notify_on_finish: true,
            proxy_url: String::new(),
            language: "tr".into(),
            update_check: true,
            clipboard_watch: false,
            schedule_start: String::new(),
            schedule_end: String::new(),
        }
    }
}

impl Settings {
    /// Degerleri guvenli araliga ceker; kullanici JSON'u elle bozsa bile.
    pub fn normalize(&mut self) {
        self.max_concurrent = self.max_concurrent.clamp(1, 10);
        self.connections = self.connections.clamp(1, crate::model::MAX_CONNECTIONS);
        if self.capture_port < 1024 {
            self.capture_port = 6712;
        }
        if self.web_port < 1024 {
            self.web_port = 6790;
        }
        if self.web_bind.trim().is_empty() {
            self.web_bind = "0.0.0.0".into();
        }
        // Token yalniz guvenli karakterlerden olussun.
        self.web_token.retain(|c| c.is_ascii_alphanumeric());
        if self.web_token.len() > 64 {
            self.web_token.truncate(64);
        }
        // 10 GB/s ustu anlamsiz; yanlis girisi sinirsiz say.
        if self.speed_limit_kbps > 10_000_000 {
            self.speed_limit_kbps = 0;
        }
        // Proxy: yalniz taninan semalar; gecersiz deger temizlenir.
        self.proxy_url = self.proxy_url.trim().to_string();
        if !self.proxy_url.is_empty()
            && crate::engine::http::proxy_problem(&self.proxy_url).is_some()
        {
            self.proxy_url.clear();
        }
        // Dil: yalniz desteklenen degerler; taninmayan varsayilana doner.
        self.language = match self.language.trim().to_lowercase().as_str() {
            "en" => "en".to_string(),
            _ => "tr".to_string(),
        };
        // Zaman penceresi: gecersiz deger temizlenir (kuyruk kilitlenmesin).
        self.schedule_start = crate::schedule::normalize_clock(&self.schedule_start);
        self.schedule_end = crate::schedule::normalize_clock(&self.schedule_end);
        if !crate::schedule::window_valid(&self.schedule_start, &self.schedule_end) {
            // Yarim/ayni uclu pencere anlamsiz: ikisini de temizle.
            self.schedule_start.clear();
            self.schedule_end.clear();
        }
    }

    pub fn speed_limit_bytes(&self) -> u64 {
        self.speed_limit_kbps.saturating_mul(1024)
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Persisted {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default)]
    settings: Settings,
    #[serde(default)]
    items: Vec<Download>,
}

// ---------------------------------------------------------------------------
// Ayarların dışa/içe aktarımı
// ---------------------------------------------------------------------------

/// Dışa aktarılan dosyanın imzası. Yanlış dosyayı (ör. `downloads.json`)
/// içe aktarmayı **erken** reddetmek için sabit bir metin.
pub const SETTINGS_FORMAT: &str = "hydra-dl-settings";

/// Dosya biçiminin sürümü. Yeni alanlar eklendiğinde artırılır; eski dosyalar
/// okunmaya devam eder (`apply_import` ileri sürümü reddeder, geriye uyumlu).
pub const SETTINGS_EXPORT_VERSION: u32 = 1;

/// Proxy adresinden kullanıcı bilgisini (`kullanici:parola@`) ayıklar.
///
/// `http://kullanici:parola@host:port` → `http://host:port`; şema/şemasız
/// her iki biçimde de çalışır. Yalnız *yetki* bölümü (ilk `/`, `?` veya `#`
/// öncesi) taranır; yoldaki `@` dokunulmaz. Ayırıcı son `@`'tır (RFC 3986).
/// Güvenli taraf: kullanıcı bilgisinden sonra host kalmazsa (bozuk değer)
/// boş metin döner — yarım kimlik bilgisi yedeğe hiç sızmaz.
pub fn strip_proxy_userinfo(proxy_url: &str) -> String {
    let url = proxy_url.trim();
    if url.is_empty() {
        return String::new();
    }
    let (prefix, rest) = match url.find("://") {
        Some(idx) => (&url[..idx + 3], &url[idx + 3..]),
        None => ("", url),
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let tail = &rest[authority_end..];
    match authority.rfind('@') {
        Some(at) => {
            let host = &authority[at + 1..];
            if host.is_empty() {
                String::new()
            } else {
                format!("{prefix}{host}{tail}")
            }
        }
        None => url.to_string(),
    }
}

/// Güvenli web tokenı üretir (UUIDv4, 32 hex karakter).
///
/// Faz C3/G5 kurtarma notu: bu yardımcılar C3 diliminde eklendi; aynı
/// dosyaya paralel C1 çalışması sırasında kaybolmuştu, burada yeniden
/// kuruldu (web.rs `put_settings` çağırıyor).
pub fn generate_web_token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// Web sunucusu ilk kez açıldığında boş token yerine güvenli anahtar üretir.
///
/// Kural (saf): yalnız `previous.web_enabled == false` ve
/// `next.web_enabled == true` geçişinde ve `next.web_token` fiilen boşsa
/// üretir. Sunucu zaten açıkken boş bırakılmış token'a tekrar dokunulmaz
/// (koşullu uyarı kalır); mevcut token hiçbir durumda ezilmez.
pub fn ensure_web_token_on_enable(previous: &Settings, next: &mut Settings) {
    if !previous.web_enabled && next.web_enabled && next.web_token.trim().is_empty() {
        next.web_token = generate_web_token();
    }
}

/// Ayarları dışa aktarma paketine çevirir.
///
/// **`webToken` varsayılan olarak dışa aktarılmaz:** dosya paylaşıldığında
/// erişim anahtarı sızmasın. `include_token` yalnız kullanıcı açıkça isterse
/// `true` olur.
///
/// **Proxy kimlik bilgisi her durumda ayıklanır** (Faz C1/G3): `proxyUrl`
/// içindeki `kullanici:parola@` kısmı token bayrağından bağımsız silinir;
/// yedeği geri yükleyince proxy kimlik bilgisi yeniden girilmelidir.
///
/// `download_dir` kişisel bir yol içerir; bu bilinçli olarak **dahil edilir**
/// (kendi yedeğini geri yüklemek için gerekli). Paylaşacak kullanıcı uyarılır.
pub fn export_payload(
    settings: &Settings,
    include_token: bool,
    exported_at: &str,
) -> serde_json::Value {
    let mut value = serde_json::to_value(settings).unwrap_or(serde_json::Value::Null);
    if let Some(object) = value.as_object_mut() {
        if !include_token {
            object.remove("webToken");
        }
        // G3: proxy kimliği (kullanıcı:parola) hiçbir yedeğe yazılmaz.
        object.insert(
            "proxyUrl".into(),
            serde_json::Value::String(strip_proxy_userinfo(&settings.proxy_url)),
        );
    }
    serde_json::json!({
        "format": SETTINGS_FORMAT,
        "version": SETTINGS_EXPORT_VERSION,
        "exportedAt": exported_at,
        "settings": value,
    })
}

/// İçe aktarma sonucu: uygulanacak ayarlar + değişen alanların adları.
///
/// Aynı tip hem Rust içinde hem HTTP/arayüz yanıtında kullanılır; arayüz
/// `changed` listesini kullanıcıya "şu alanlar güncellendi" diye gösterir.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub settings: Settings,
    /// Değişen alanların adları (camelCase, arayüz için).
    pub changed: Vec<String>,
    /// Uygulanamayan istekler (ör. oluşturulamayan klasör) — sessizce yutulmaz.
    pub warnings: Vec<String>,
}

/// İçe aktarma paketini **mevcut ayarların üzerine** uygular (saf fonksiyon).
///
/// Neden birleştirme: dosyada olmayan alan mevcut değeri korur. Bu sayede
/// token'sız bir yedek geri yüklendiğinde kullanıcının erişim anahtarı
/// **silinmez** (token dışa aktarılmadığı için dosyada yoktur).
///
/// Hata durumları (hepsi sessizce yutulmaz, çağırana döner):
/// - paket bir nesne değil,
/// - `format` imzası yanlış,
/// - `version` bu sürümden büyük (anlamadığımız dosyayı yarım uygulamayalım),
/// - `settings` nesne değil / hiç yok.
pub fn apply_import(
    current: &Settings,
    payload: &serde_json::Value,
) -> Result<ImportReport, String> {
    let object = payload
        .as_object()
        .ok_or_else(|| "Geçersiz dosya: JSON nesnesi bekleniyordu.".to_string())?;

    let format = object.get("format").and_then(|v| v.as_str()).unwrap_or("");
    if format != SETTINGS_FORMAT {
        return Err("Bu dosya bir Hydra ayar dosyası değil (imza uyuşmuyor).".to_string());
    }

    let version = object
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if version == 0 {
        return Err("Ayar dosyasında sürüm bilgisi yok.".to_string());
    }
    if version > u64::from(SETTINGS_EXPORT_VERSION) {
        return Err(format!(
            "Bu ayar dosyası daha yeni bir sürümden ({version}); uygulamayı güncelle."
        ));
    }

    let incoming = object
        .get("settings")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "Ayar dosyasında 'settings' nesnesi yok.".to_string())?;

    // Mevcut ayarları temel al, gelen alanları üzerine yaz.
    let mut merged =
        serde_json::to_value(current).map_err(|e| format!("Ayarlar okunamadı: {e}"))?;
    let merged_object = merged
        .as_object_mut()
        .ok_or_else(|| "Ayarlar nesneye çevrilemedi.".to_string())?;

    // Boş yol gelirse mevcut klasörü koru: bozuk dosya indirme yerini sıfırlamasın.
    let mut warnings: Vec<String> = Vec::new();
    for (key, value) in incoming {
        if key == "downloadDir" && value.as_str().map(str::trim).unwrap_or("").is_empty() {
            warnings.push("Dosyadaki indirme klasörü boş; mevcut klasör korundu.".into());
            continue;
        }
        merged_object.insert(key.clone(), value.clone());
    }

    let mut next: Settings =
        serde_json::from_value(merged).map_err(|e| format!("Ayar dosyası okunamadı: {e}"))?;
    next.normalize();

    // Değişen alanları mevcutla karşılaştırarak bul (kullanıcıya özet gösterilir).
    let before = serde_json::to_value(current).unwrap_or(serde_json::Value::Null);
    let after = serde_json::to_value(&next).unwrap_or(serde_json::Value::Null);
    let mut changed = Vec::new();
    if let (Some(before), Some(after)) = (before.as_object(), after.as_object()) {
        // `incoming` sırasını koru: dosyada olan alanlar önce, en anlamlı olanlar.
        let mut keys: Vec<&String> = incoming.keys().collect();
        keys.sort();
        for key in keys {
            if key == "downloadDir" && next.download_dir.as_os_str().is_empty() {
                continue;
            }
            if before.get(key) != after.get(key) {
                changed.push(key.clone());
            }
        }
    }

    Ok(ImportReport {
        settings: next,
        changed,
        warnings,
    })
}

/// İndirme klasörü gerçekten kullanılabilir mi? (içe aktarma sonrası kontrol)
///
/// Klasör yoksa oluşturmayı dener. Oluşturamıyorsak **eski klasöre döner**:
/// kullanıcı ayarlarını boşuna kaybetmesin.
pub fn verify_download_dir(next: &Settings, previous: &Settings) -> (Settings, Vec<String>) {
    let mut settings = next.clone();
    let mut warnings = Vec::new();
    if settings.download_dir.as_os_str().is_empty() {
        return (settings, warnings);
    }
    if std::fs::create_dir_all(&settings.download_dir).is_ok() {
        return (settings, warnings);
    }
    warnings.push(format!(
        "İndirme klasörü oluşturulamadı ({}); önceki klasör korundu.",
        settings.download_dir.display()
    ));
    settings.download_dir = previous.download_dir.clone();
    (settings, warnings)
}

fn default_version() -> u32 {
    STATE_VERSION
}

fn default_true() -> bool {
    true
}

/// Tek disk yazıcısına giden bir kayıt işi: artan sıra numarası + o anın
/// JSON anlığı. Yazıcı arka arkaya gelenleri birleştirir (en yeni kazanır).
struct WriteJob {
    seq: u64,
    json: String,
}

#[derive(Default)]
struct WriterShared {
    enqueued: u64,
    written: u64,
    /// En son yazma hatası (sıra no, hata metni). `written` yalnız başarılı
    /// yazmada ilerler; hata buraya kaydedilir ve `wait_written`/`save_sync`
    /// bunu çağırana döndürür (R7) — sessiz başarı yalanı yok.
    last_error: Option<(u64, String)>,
    /// Yazıcı kanalı kapatıp çıktı (Store düştü): flush artık beklemez.
    closed: bool,
}

/// Sıralı tek disk yazıcısı (Faz B2a, P3 düzeltmesi): `save()` yalnız JSON
/// anlığı üretip işi bu yazıcıya devreder; dosya yazma/rename STORE KİLİDİ
/// DIŞINDA, tek thread'de ve coalesce edilerek yapılır.
pub struct StoreWriter {
    seq: AtomicU64,
    tx: mpsc::Sender<WriteJob>,
    shared: Arc<(Mutex<WriterShared>, Condvar)>,
}

impl std::fmt::Debug for StoreWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let enqueued = self.shared.0.lock().unwrap().enqueued;
        f.debug_struct("StoreWriter")
            .field("enqueued", &enqueued)
            .finish_non_exhaustive()
    }
}

/// JSON anlığını diske atomik yazar (önceki senkron `save()` gövdesi aynen):
/// `<hedef>.tmp` → rename. Yazıcı thread'i ve senkron yedek yol bunu paylaşır.
fn write_state_file(base_dir: &Path, state_path: &Path, json: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(base_dir)?;
    let tmp = state_path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    // Windows'ta std::fs::rename hedefi degistirir (MOVEFILE_REPLACE_EXISTING).
    std::fs::rename(&tmp, state_path)
}

impl StoreWriter {
    fn start(base_dir: PathBuf, state_path: PathBuf) -> Arc<Self> {
        let (tx, rx) = mpsc::channel::<WriteJob>();
        let shared = Arc::new((Mutex::new(WriterShared::default()), Condvar::new()));
        let thread_shared = shared.clone();
        let thread_base = base_dir.clone();
        let thread_path = state_path.clone();
        std::thread::Builder::new()
            .name("hydra-store-writer".into())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    // Coalesce: bekleyen işler varken yalnız en yeniyi yaz.
                    let mut job = first;
                    while let Ok(next) = rx.try_recv() {
                        job = next;
                    }
                    // Sıra koruması: daha yenisi çoktan yazıldıysa bu iş
                    // bayattır (kilit altında gönderim sırası korunur; bu
                    // yalnız savunmadır).
                    if thread_shared.0.lock().unwrap().written >= job.seq {
                        continue;
                    }
                    let result = write_state_file(&thread_base, &thread_path, &job.json);
                    let (lock, cond) = &*thread_shared;
                    let mut guard = lock.lock().unwrap();
                    match result {
                        Ok(()) => {
                            guard.written = guard.written.max(job.seq);
                        }
                        Err(e) => {
                            // R7: başarısız yazmada `written` ilerlemez;
                            // hata saklanır, bekleyen `save_sync` Err döner.
                            eprintln!("[hydra] durum kaydedilemedi: {e}");
                            guard.last_error = Some((job.seq, e.to_string()));
                        }
                    }
                    cond.notify_all();
                }
                let (lock, cond) = &*thread_shared;
                lock.lock().unwrap().closed = true;
                cond.notify_all();
            })
            .expect("yazıcı thread'i açılamadı");
        Arc::new(Self {
            seq: AtomicU64::new(0),
            tx,
            shared,
        })
    }

    /// İşi kuyruğa atar (dosya yazılmaz). Dönüş: sıra numarası.
    /// Kanal kapalıysa (yazıcı öldü) `None` — çağıran senkron yedeğe düşer.
    fn enqueue(&self, json: String) -> Option<u64> {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let (lock, cond) = &*self.shared;
            let mut guard = lock.lock().unwrap();
            guard.enqueued = guard.enqueued.max(seq);
            cond.notify_all();
        }
        self.tx.send(WriteJob { seq, json }).ok().map(|()| seq)
    }

    /// `target` sırasının (ya da daha yeninin) yazılmasını bekler.
    /// Yazma hatası saklandıysa ve hedefe ulaşılmadıysa `Err` döner (R7);
    /// daha yeni bir iş başarıyla yazıldıysa hedef karşılanmış sayılır.
    fn wait_written(&self, target: u64) -> std::io::Result<()> {
        let (lock, cond) = &*self.shared;
        let mut guard = lock.lock().unwrap();
        loop {
            if guard.written >= target {
                return Ok(());
            }
            if let Some((seq, err)) = &guard.last_error {
                if *seq >= target {
                    return Err(std::io::Error::other(format!(
                        "durum yazılamadı (sıra {seq}): {err}"
                    )));
                }
            }
            if guard.closed {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "durum yazıcısı kapalı",
                ));
            }
            guard = cond.wait(guard).unwrap();
        }
    }
}

#[derive(Debug)]
pub struct Store {
    pub items: Vec<Download>,
    pub settings: Settings,
    pub base_dir: PathBuf,
    state_path: PathBuf,
    writer: Arc<StoreWriter>,
}

/// `downloads.json` icin yedek yolu (`downloads.json.bak`).
fn backup_path_for(state_path: &Path) -> PathBuf {
    let mut name = state_path.as_os_str().to_owned();
    name.push(".bak");
    PathBuf::from(name)
}

/// Bozuk ya da ilerideki surumden olan durum dosyasini, ilk `save()` onu
/// ezmeden once yedekler. Onceki yedek (`...bak`) bir kusak saklanir
/// (`...bak.1`); boylece ard arda gelen iki bozulmada ilki de kaybolmaz.
/// Yedekleme basarisizsa uyarir ve `None` doner; cagiran yine de bos
/// listeyle devam eder (uygulama acilmalidir).
fn backup_state_file(state_path: &Path) -> Option<PathBuf> {
    let backup_path = backup_path_for(state_path);
    if backup_path.exists() {
        let mut previous = backup_path.as_os_str().to_owned();
        previous.push(".1");
        let _ = std::fs::rename(&backup_path, PathBuf::from(previous));
    }
    match std::fs::copy(state_path, &backup_path) {
        Ok(_) => Some(backup_path),
        Err(e) => {
            eprintln!(
                "[hydra] bozuk durum dosyasi yedeklenemedi ({}): {e}",
                state_path.display()
            );
            None
        }
    }
}

impl Store {
    pub fn load(base_dir: &Path) -> Self {
        let state_path = base_dir.join("downloads.json");
        // Dosya yoksa ilk acilis: sessizce varsayilanlar, yedek yok.
        // Dosya var ama okunamiyor / parse edilemiyor / surumu ilerideyse:
        // ham icerik once yedeklenir, sonra bos listeyle devam edilir.
        // Boylece ilk save() bozuk dosyayi sessizce ezemez; veri yedekte.
        let mut loaded: Persisted = match std::fs::read(&state_path) {
            Ok(bytes) => match serde_json::from_slice::<Persisted>(&bytes) {
                Ok(persisted) if persisted.version <= STATE_VERSION => persisted,
                Ok(persisted) => {
                    let backup = backup_state_file(&state_path);
                    eprintln!(
                        "[hydra] durum dosyasi bu surumden ileride (surum {} > {STATE_VERSION}); yedek: {}; bos listeyle baslaniyor",
                        persisted.version,
                        backup
                            .as_deref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "yok".into())
                    );
                    Persisted {
                        version: STATE_VERSION,
                        settings: Settings::default(),
                        items: Vec::new(),
                    }
                }
                Err(e) => {
                    let backup = backup_state_file(&state_path);
                    eprintln!(
                        "[hydra] durum dosyasi okunamadi ({}): {e}; yedek: {}; bos listeyle baslaniyor",
                        state_path.display(),
                        backup
                            .as_deref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "yok".into())
                    );
                    Persisted {
                        version: STATE_VERSION,
                        settings: Settings::default(),
                        items: Vec::new(),
                    }
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Persisted {
                version: STATE_VERSION,
                settings: Settings::default(),
                items: Vec::new(),
            },
            Err(e) => {
                let backup = backup_state_file(&state_path);
                eprintln!(
                    "[hydra] durum dosyasi okunamadi ({}): {e}; yedek: {}; bos listeyle baslaniyor",
                    state_path.display(),
                    backup
                        .as_deref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "yok".into())
                );
                Persisted {
                    version: STATE_VERSION,
                    settings: Settings::default(),
                    items: Vec::new(),
                }
            }
        };

        loaded.settings.normalize();
        // Uygulama kapanirken calisanlar "downloading" kalmis olabilir.
        for item in &mut loaded.items {
            if item.status == Status::Downloading {
                item.status = Status::Queued;
                item.speed_bps = 0;
            }
            // Faz C1/G2: eski kayıtlarda bitmiş (Completed/Cancelled) kayda
            // kalmış sırları açılışta temizle; Failed/aktif kayıt korunur
            // (Failed→resume aynı çerezi ister).
            item.clear_secrets_when_finished();
        }

        let store = Self {
            items: loaded.items,
            settings: loaded.settings,
            base_dir: base_dir.to_path_buf(),
            writer: StoreWriter::start(base_dir.to_path_buf(), state_path.clone()),
            state_path,
        };
        let _ = std::fs::create_dir_all(store.parts_root());
        store
    }

    pub fn state_path(&self) -> &Path {
        &self.state_path
    }

    pub fn parts_root(&self) -> PathBuf {
        self.base_dir.join("parts")
    }

    pub fn parts_dir(&self, id: &str) -> PathBuf {
        self.parts_root().join(id)
    }

    /// Telefondan yüklenen `.torrent` dosyalarının kalıcı klasörü.
    ///
    /// Kalıcı olmalı: `source` alanı `downloads.json`'a yazılıyor ve uygulama
    /// yeniden açıldığında torrent bu yoldan yeniden yükleniyor.
    pub fn torrents_root(&self) -> PathBuf {
        self.base_dir.join("torrents")
    }

    /// Bu anın JSON anlığını üretir (yalnız bellek işi; dosya işi yok).
    fn snapshot_json(&self) -> std::io::Result<String> {
        // Faz C1/G2 disk sınırı: bitmiş kayıtlarda (Completed/Cancelled)
        // sırlar diske yazılmaz. Temizlik yalnız bu serileştirme klonunda
        // yapılır; bellek kayıtları (Failed→resume çerezi) korunur. Böylece
        // hangi motor bitirmiş olursa olsun (manager/http/hls/torrent/ytdlp)
        // tamamlanmış kaydın çerezi `downloads.json`'a kalıcı yazılmaz.
        let mut items = self.items.clone();
        for item in &mut items {
            item.clear_secrets_when_finished();
        }
        let payload = Persisted {
            version: STATE_VERSION,
            settings: self.settings.clone(),
            items,
        };
        serde_json::to_string_pretty(&payload)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    /// Durumu tek disk yazıcısına devreder (Faz B2a): kilit altında yalnız
    /// JSON anlığı üretilir; yazma/rename yazıcı thread'inde, coalesce ile.
    ///
    /// En-iyi-çaba semantiği: çağıranların çoğu `let _ = store.save()`
    /// desenindedir; yazma hatası yazıcıda loglanır. Yazıcı kanalı kapalıysa
    /// (thread öldü) senkron yazmaya düşülür — eski garanti korunur.
    /// Kapanış garantisi için `save_sync()` / `flush()` kullanın.
    pub fn save(&self) -> std::io::Result<()> {
        let json = self.snapshot_json()?;
        match self.writer.enqueue(json.clone()) {
            Some(_) => Ok(()),
            None => write_state_file(&self.base_dir, &self.state_path, &json),
        }
    }

    #[allow(dead_code)] // kapanış/test yolu: senkron kayıt API'si (B2a)
    /// Senkron kayıt: kuyruğa atar ve **yazılana kadar bekler**. Kapanış
    /// yolu bunu kullanır (son sürüm diskte olmadan süreç çıkamaz).
    /// Yazıcı thread'i STORE kilidine hiç dokunmadığı için kilit altında
    /// çağrılsa bile deadlock oluşturmaz; yine de kilit bırakıldıktan sonra
    /// çağrılması önerilir (`flush()`).
    pub fn save_sync(&self) -> std::io::Result<()> {
        let json = self.snapshot_json()?;
        match self.writer.enqueue(json.clone()) {
            // R7: yazma başarısızsa hata burada yüzeye çıkar (eskiden
            // `written` ilerlediği için başarı yalanı dönüyordu).
            Some(seq) => self.writer.wait_written(seq),
            None => write_state_file(&self.base_dir, &self.state_path, &json),
        }
    }

    /// O ana kadar kuyruğa atılmış **en yeni** sürümün yazılmasını bekler.
    /// Yeni `save()` çağrıları gelirse bekleme onların da yazılmasını
    /// kapsayabilir (hedef, bekleme anındaki en yeni sıradır).
    /// İmza gereği dönüş yok; yazma hatası yazıcıda loglanır (R7).
    pub fn flush(&self) {
        let target = self.writer.shared.0.lock().unwrap().enqueued;
        if target > 0 {
            let _ = self.writer.wait_written(target);
        }
    }

    pub fn find(&self, id: &str) -> Option<&Download> {
        self.items.iter().find(|d| d.id == id)
    }

    pub fn find_mut(&mut self, id: &str) -> Option<&mut Download> {
        self.items.iter_mut().find(|d| d.id == id)
    }

    pub fn position(&self, id: &str) -> Option<usize> {
        self.items.iter().position(|d| d.id == id)
    }

    /// Kuyruktan baslatilacaklari sec: oncelik yok, en eski once.
    /// Torrent'ler kendi motorunda calisir, kuyruga girmez.
    pub fn take_queued(&mut self, limit: usize) -> Vec<String> {
        self.take_queued_at(limit, chrono::Utc::now().timestamp())
    }

    /// `take_queued`'un saf çekirdeği: `now` epoch saniyesi dışarıdan verilir
    /// (testler). `not_before` geleceğe ait kayıtlar atlanır; ayrıştırılamayan
    /// `not_before` filtrelenmez (savunmacı: bozuk kayıt kuyruğu kilitlemez).
    pub fn take_queued_at(&mut self, limit: usize, now: i64) -> Vec<String> {
        if limit == 0 {
            return Vec::new();
        }
        let mut ids: Vec<(i64, String)> = self
            .items
            .iter()
            .filter(|d| d.status == Status::Queued && d.kind != crate::model::Kind::Torrent)
            .filter(|d| match d.not_before.as_deref() {
                Some(value) => match crate::model::parse_rfc3339_epoch(value) {
                    Some(starts_at) => starts_at <= now,
                    None => true,
                },
                None => true,
            })
            .map(|d| (d.created_at, d.id.clone()))
            .collect();
        ids.sort_by_key(|(created, _)| *created);
        let chosen: Vec<String> = ids.into_iter().take(limit).map(|(_, id)| id).collect();
        for id in &chosen {
            if let Some(item) = self.find_mut(id) {
                item.status = Status::Downloading;
                item.speed_bps = 0;
                item.error = None;
                item.finished_at = None;
            }
        }
        chosen
    }

    pub fn running_count(&self) -> usize {
        self.items.iter().filter(|d| d.status.is_running()).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Kind, Segment};

    fn sample(id: &str) -> Download {
        Download {
            id: id.into(),
            url: "https://example.com/f.bin".into(),
            filename: "f.bin".into(),
            dir: PathBuf::from("C:/tmp"),
            kind: Kind::Http,
            status: Status::Queued,
            total_bytes: Some(10),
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
        }
    }

    #[test]
    fn ayarlar_kaydedilip_geri_yuklenir() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        store.settings.max_concurrent = 5;
        store.settings.download_dir = dir.path().join("indirilenler");
        store.settings.notify_on_finish = false;
        store.items.push(sample("a"));
        store.save_sync().unwrap();

        let reloaded = Store::load(dir.path());
        assert_eq!(reloaded.settings.max_concurrent, 5);
        assert!(
            !reloaded.settings.notify_on_finish,
            "bildirim ayari korunmali"
        );
        assert_eq!(reloaded.items.len(), 1);
        assert_eq!(reloaded.items[0].filename, "f.bin");
    }

    #[test]
    fn eski_ayar_dosyasinda_bildirim_varsayilan_acik() {
        // Bildirim alani eklenmeden once yazilmis ayar: serde default devreye girer.
        let dir = tempfile::tempdir().unwrap();
        let raw = r#"{"version":1,"settings":{"maxConcurrent":4},"items":[]}"#;
        std::fs::write(dir.path().join("downloads.json"), raw).unwrap();
        let store = Store::load(dir.path());
        assert_eq!(store.settings.max_concurrent, 4);
        assert!(store.settings.notify_on_finish);
    }

    #[test]
    fn yarim_kalan_downloading_kuyruga_doner() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        let mut item = sample("a");
        item.status = Status::Downloading;
        store.items.push(item);
        store.save_sync().unwrap();

        let reloaded = Store::load(dir.path());
        assert_eq!(reloaded.items[0].status, Status::Queued);
    }

    #[test]
    fn coklu_yarim_indirme_acilista_tutarli() {
        // Uygulama kapanirken 4 indirme farkli durumda: iki yarim indirme,
        // bir duraklatilmis, bir kuyrukta. Acilista yalniz "indiriliyor"
        // olanlar kuyruga donmeli; digerlerine DOKUNULMAMALI ve ilerleme
        // korunmali (kaldigi yerden devam).
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());

        let mut downloading_a = sample("a");
        downloading_a.status = Status::Downloading;
        downloading_a.downloaded_bytes = 1_234_567;
        downloading_a.segments = vec![
            Segment {
                index: 0,
                start: 0,
                end: Some(999_999),
                done: 1_200_000,
            },
            Segment {
                index: 1,
                start: 1_000_000,
                end: Some(1_999_999),
                done: 34_567,
            },
        ];

        let mut downloading_b = sample("b");
        downloading_b.status = Status::Downloading;
        downloading_b.downloaded_bytes = 42;

        let mut paused = sample("c");
        paused.status = Status::Paused;
        paused.downloaded_bytes = 777;

        let mut queued = sample("d");
        queued.status = Status::Queued;

        store.items = vec![
            downloading_a.clone(),
            downloading_b.clone(),
            paused.clone(),
            queued.clone(),
        ];
        store.save_sync().unwrap();

        let reloaded = Store::load(dir.path());
        assert_eq!(reloaded.items.len(), 4, "kayit sayisi korunmali");

        assert_eq!(reloaded.items[0].status, Status::Queued);
        assert_eq!(reloaded.items[1].status, Status::Queued);
        assert_eq!(
            reloaded.items[0].downloaded_bytes, 1_234_567,
            "indirilen bayt korunmali"
        );
        assert_eq!(
            reloaded.items[0].segments, downloading_a.segments,
            "segment ilerlemesi korunmali"
        );
        assert_eq!(reloaded.items[1].downloaded_bytes, 42);

        assert_eq!(reloaded.items[2].status, Status::Paused);
        assert_eq!(reloaded.items[2].downloaded_bytes, 777);
        assert_eq!(reloaded.items[3].status, Status::Queued);

        assert!(!reloaded
            .items
            .iter()
            .any(|item| item.status == Status::Completed));
    }

    #[test]
    fn her_acilista_yarim_indirme_sayisi_artmaz() {
        // Kaydet/yukle dongusu tekrarlansa da durum kararli kalmali (idempotent).
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        let mut item = sample("a");
        item.status = Status::Downloading;
        item.downloaded_bytes = 500;
        store.items.push(item);
        store.save_sync().unwrap();

        for _ in 0..3 {
            let reloaded = Store::load(dir.path());
            assert_eq!(reloaded.items[0].status, Status::Queued);
            assert_eq!(reloaded.items[0].downloaded_bytes, 500);
            reloaded.save_sync().unwrap();
        }
    }

    #[test]
    fn bozuk_json_cokmez() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("downloads.json"), "{bozuk").unwrap();
        let store = Store::load(dir.path());
        assert!(store.items.is_empty());
        assert_eq!(store.settings.max_concurrent, 3);
    }

    #[test]
    fn bozuk_dosya_yedeklenir_ve_sonraki_kayit_yedegi_ezmez() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("downloads.json"), "{bozuk").unwrap();

        let store = Store::load(dir.path());
        assert!(
            store.items.is_empty(),
            "bozuk dosyada bos listeyle baslanmali"
        );

        let backup = dir.path().join("downloads.json.bak");
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            "{bozuk",
            "ham icerik oldugu gibi yedeklenmeli"
        );

        // Ilk save() bos durumu yazar; yedek bozulmadan kalmali.
        store.save_sync().unwrap();
        let saved = std::fs::read_to_string(dir.path().join("downloads.json")).unwrap();
        assert!(
            !saved.contains("{bozuk"),
            "kayit gercek dosyayi guncellemeli"
        );
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            "{bozuk",
            "save sonrasi da yedek korunmali (sessiz ezme yok)"
        );
    }

    #[test]
    fn gecerli_ve_ilk_acilis_dosyalarinda_yedek_olusturulmaz() {
        // Ilk acilis: dosya yok, yedek de yok.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::load(dir.path());
        assert!(store.items.is_empty());
        assert!(
            !dir.path().join("downloads.json.bak").exists(),
            "dosya yokken yedek olusturulmamali"
        );

        // Gecerli dosya: kayit + yeniden yukleme, yedek yok.
        let mut store = Store::load(dir.path());
        store.items.push(sample("a"));
        store.save_sync().unwrap();
        let reloaded = Store::load(dir.path());
        assert_eq!(reloaded.items.len(), 1, "gecerli kayit korunmali");
        assert!(
            !dir.path().join("downloads.json.bak").exists(),
            "gecerli dosyada yedek olusturulmamali"
        );
        assert!(
            !dir.path().join("downloads.json.bak.1").exists(),
            "gecerli dosyada kusak yedegi de olusturulmamali"
        );
    }

    #[test]
    fn ileri_surum_yedeklenir_ve_bos_baslar() {
        let dir = tempfile::tempdir().unwrap();
        let raw = r#"{"version":999,"settings":{"maxConcurrent":9},"items":[]}"#;
        std::fs::write(dir.path().join("downloads.json"), raw).unwrap();

        let store = Store::load(dir.path());
        assert!(store.items.is_empty());
        assert_eq!(
            store.settings.max_concurrent, 3,
            "anlasilmayan ileri surum uygulanmamali, varsayilana donulmeli"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("downloads.json.bak")).unwrap(),
            raw,
            "ilerideki sema sessizce ezilmeden yedeklenmeli"
        );
    }

    #[test]
    fn mevcut_yedek_bir_kusak_saklanir() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("downloads.json"), "{yeni-bozuk").unwrap();
        std::fs::write(dir.path().join("downloads.json.bak"), "{eski-yedek").unwrap();

        let store = Store::load(dir.path());
        assert!(store.items.is_empty());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("downloads.json.bak")).unwrap(),
            "{yeni-bozuk",
            "guncel yedek en son bozulana ait olmali"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("downloads.json.bak.1")).unwrap(),
            "{eski-yedek",
            "onceki yedek kaybolmamali"
        );
    }

    /// Faz B2a: art arda hızlı `save()` çağrıları tek yazıcıda birleşir;
    /// `flush()` sonrası dosyada **en yeni** durum olmalı.
    #[test]
    fn hizli_save_serisi_flush_sonrasi_en_yeni_durumu_yazar() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        store.items.push(sample("a"));
        // max_concurrent yuklemede 1..=10'a kirpilir; aralik icinde kal.
        for i in 0..8 {
            store.settings.max_concurrent = 1 + i;
            store.items[0].downloaded_bytes = i as u64;
            store.save().unwrap();
        }
        store.flush();
        let reloaded = Store::load(dir.path());
        assert_eq!(
            reloaded.settings.max_concurrent, 8,
            "en yeni ayar yazilmali"
        );
        assert_eq!(
            reloaded.items[0].downloaded_bytes, 7,
            "en yeni kayit yazilmali (coalesce eskiyi ezmedi)"
        );
    }

    /// Faz B2a: `save_sync()` beklemeli yazardır — hemen ardından okuyan
    /// yeni bir `Store` en yeni durumu görür (kapanış garantisi).
    #[test]
    fn save_sync_bekler_ve_en_yeni_durum_diskte_olur() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        store.settings.max_concurrent = 7;
        store.items.push(sample("a"));
        store.save_sync().unwrap();
        store.settings.max_concurrent = 9;
        store.items[0].downloaded_bytes = 42;
        store.save_sync().unwrap();
        let reloaded = Store::load(dir.path());
        assert_eq!(reloaded.settings.max_concurrent, 9);
        assert_eq!(reloaded.items[0].downloaded_bytes, 42);
    }

    /// R7: yazılamaz hedefte `save_sync` Err döner ve `written` ilerlemez;
    /// engel kalkınca aynı store ile başarılı kayıt Ok döner.
    #[test]
    fn yazilamayan_secici_save_sync_hata_dondurur_ve_sira_ilerlemez() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        store.items.push(sample("a"));
        // Geçici dosya yolunu dizin yap: yazıcı `fs::write` hatası alsın.
        let tmp = dir.path().join("downloads.json.tmp");
        std::fs::create_dir_all(&tmp).unwrap();

        let err = store.save_sync().unwrap_err();
        assert!(!err.to_string().is_empty(), "hata metni olmalı");
        let shared = store.writer.shared.0.lock().unwrap();
        assert_eq!(shared.written, 0, "başarısız yazmada written ilerlememeli");
        assert_eq!(shared.enqueued, 1);
        assert_eq!(
            shared.last_error.as_ref().map(|(seq, _)| *seq),
            Some(1),
            "hata sıra numarasıyla saklanmalı"
        );
        drop(shared);

        std::fs::remove_dir(&tmp).unwrap();
        store.save_sync().unwrap();
        let shared = store.writer.shared.0.lock().unwrap();
        assert_eq!(shared.written, 2, "başarılı yazmada written ilerlemeli");
        drop(shared);
        assert_eq!(Store::load(dir.path()).items.len(), 1);
    }

    #[test]
    fn ayarlar_sinirlanir() {
        let mut s = Settings {
            max_concurrent: 99,
            connections: 0,
            speed_limit_kbps: 999_999_999,
            capture_port: 80,
            ..Default::default()
        };
        s.normalize();
        assert_eq!(s.max_concurrent, 10);
        assert_eq!(s.connections, 1);
        assert_eq!(s.speed_limit_kbps, 0);
        assert_eq!(s.capture_port, 6712);
    }

    #[test]
    fn kuyruktan_eski_once_seciliyor() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        let mut a = sample("a");
        a.created_at = 200;
        let mut b = sample("b");
        b.created_at = 100;
        let mut c = sample("c");
        c.created_at = 50;
        c.status = Status::Paused;
        store.items = vec![a, b, c];

        let chosen = store.take_queued(1);
        assert_eq!(chosen, vec!["b".to_string()]);
        assert_eq!(store.find("b").unwrap().status, Status::Downloading);
        assert_eq!(store.running_count(), 1);
        // a hala kuyrukta; bir sonraki secimde o gelir.
        assert_eq!(store.take_queued(5), vec!["a".to_string()]);
        assert_eq!(store.running_count(), 2);
        assert_eq!(store.take_queued(5), Vec::<String>::new());
    }

    #[test]
    fn gelecekteki_not_before_secilemez_gecmis_secilir() {
        // now = 1000 sn (1970-01-01T00:16:40Z). Sıra (created_at) bozulmamalı:
        // gelecekteki kayıt en eski olsa bile atlanır, sonrakiler seçilir.
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());

        let mut gelecek = sample("gelecek");
        gelecek.created_at = 10;
        gelecek.not_before = Some("2030-01-01T00:00:00Z".into());

        let mut gecmis = sample("gecmis");
        gecmis.created_at = 20;
        gecmis.not_before = Some("1970-01-01T00:00:00Z".into());

        let mut yok = sample("yok");
        yok.created_at = 30;

        let mut bozuk = sample("bozuk");
        bozuk.created_at = 40;
        bozuk.not_before = Some("bozuk-tarih".into()); // savunmacı: filtrelenmez

        store.items = vec![gelecek, gecmis, yok, bozuk];

        let chosen = store.take_queued_at(10, 1000);
        assert_eq!(
            chosen,
            vec!["gecmis".to_string(), "yok".to_string(), "bozuk".to_string()],
            "gelecek atlanir, sira korunur"
        );
        assert_eq!(store.find("gelecek").unwrap().status, Status::Queued);
        assert_eq!(store.find("gecmis").unwrap().status, Status::Downloading);

        // Zaman gelince gelecekteki de seçilir.
        let later = crate::model::parse_rfc3339_epoch("2030-01-01T00:00:00Z").unwrap();
        assert_eq!(store.take_queued_at(10, later), vec!["gelecek".to_string()]);
    }

    #[test]
    fn dil_yalniz_desteklenen_degerleri_kabul_eder() {
        let mut settings = Settings::default();
        assert_eq!(settings.language, "tr", "varsayilan turkce");

        settings.language = "EN".into();
        settings.normalize();
        assert_eq!(settings.language, "en", "buyuk harf kabul edildi");

        settings.language = "  en  ".into();
        settings.normalize();
        assert_eq!(settings.language, "en", "bosluklar temizlendi");

        settings.language = "klingon".into();
        settings.normalize();
        assert_eq!(settings.language, "tr", "taninmayan dil varsayilana dondu");
    }

    #[test]
    fn eski_ayar_dosyasinda_dil_turkce_varsayilan() {
        // `language` alani olmayan eski downloads.json okunabilmeli.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("downloads.json"),
            r#"{"version":1,"settings":{"maxConcurrent":4},"items":[]}"#,
        )
        .unwrap();
        let store = Store::load(dir.path());
        assert_eq!(store.settings.max_concurrent, 4);
        assert_eq!(store.settings.language, "tr");
    }

    #[test]
    fn guncelleme_kontrolu_varsayilan_acik() {
        assert!(Settings::default().update_check, "varsayilan acik olmali");
    }

    #[test]
    fn eski_ayar_dosyasinda_guncelleme_kontrolu_acik() {
        // `updateCheck` alani olmayan eski downloads.json okunabilmeli.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("downloads.json"),
            r#"{"version":1,"settings":{"maxConcurrent":4},"items":[]}"#,
        )
        .unwrap();
        let store = Store::load(dir.path());
        assert!(store.settings.update_check, "eski dosyada varsayilan acik");
        assert!(
            !store.settings.clipboard_watch,
            "pano izleme varsayilan kapali (gizlilik)"
        );
    }

    #[test]
    fn pano_izleme_kalicidir() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        assert!(!store.settings.clipboard_watch, "varsayilan kapali");
        store.settings.clipboard_watch = true;
        store.save_sync().unwrap();
        assert!(
            Store::load(dir.path()).settings.clipboard_watch,
            "acildiginda kalici"
        );
    }

    #[test]
    fn guncelleme_kontrolu_kapatilip_acilabilir() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        store.settings.update_check = false;
        store.save_sync().unwrap();
        assert!(
            !Store::load(dir.path()).settings.update_check,
            "kapali kalici"
        );
    }

    // --- ayarların dışa/içe aktarımı ---------------------------------------

    fn custom_settings() -> Settings {
        Settings {
            download_dir: PathBuf::from("C:\\Users\\ornek\\Indirilenler"),
            max_concurrent: 5,
            connections: 12,
            speed_limit_kbps: 4096,
            web_port: 6799,
            web_token: "gizli123".into(),
            proxy_url: "socks5://127.0.0.1:1080".into(),
            notify_on_finish: false,
            ..Settings::default()
        }
    }

    #[test]
    fn disa_aktarma_token_icermez_ama_diger_ayarlar_icinde() {
        let settings = custom_settings();
        let payload = export_payload(&settings, false, "2026-11-05T10:00:00Z");

        assert_eq!(payload["format"], SETTINGS_FORMAT);
        assert_eq!(payload["version"], SETTINGS_EXPORT_VERSION);
        assert_eq!(payload["exportedAt"], "2026-11-05T10:00:00Z");

        let exported = payload["settings"].as_object().unwrap();
        assert!(
            !exported.contains_key("webToken"),
            "token varsayılan olarak dışa aktarılmamalı"
        );
        assert!(
            !payload.to_string().contains("gizli123"),
            "token metni dosyada geçmemeli"
        );
        // Diğer ayarlar gerçekten var.
        assert_eq!(exported["maxConcurrent"], 5);
        assert_eq!(exported["webPort"], 6799);
        assert_eq!(exported["proxyUrl"], "socks5://127.0.0.1:1080");
    }

    /// Faz C1/G3: proxy kullanıcı bilgisi ayıklama tablosu —
    /// şemalı/şemasız, kimlikli/kimliksiz, IPv6, yolda `@`, bozuk değer.
    #[test]
    fn proxy_kullanici_bilgisi_ayiklanir() {
        let cases: &[(&str, &str)] = &[
            ("http://kullanici:parola@host:8080", "http://host:8080"),
            (
                "https://kullanici@proxy.local:3128",
                "https://proxy.local:3128",
            ),
            ("socks5://u:p@127.0.0.1:1080", "socks5://127.0.0.1:1080"),
            ("socks5h://u:p@host", "socks5h://host"),
            // Kimliksiz değer aynen kalır.
            ("http://host:8080", "http://host:8080"),
            ("socks5://127.0.0.1:1080", "socks5://127.0.0.1:1080"),
            ("", ""),
            ("   ", ""),
            // Şemasız biçim de ayıklanır; kimliksizse dokunulmaz.
            ("kullanici:parola@host:8080", "host:8080"),
            ("host:8080", "host:8080"),
            // IPv6 host + son `@` ayırıcı (çoklu @).
            ("http://u:p@[::1]:8080", "http://[::1]:8080"),
            ("http://a@b@host:80", "http://host:80"),
            // Yoldaki `@` kullanıcı bilgisi değildir; yetki temizse aynen.
            ("http://host/yol@kacis", "http://host/yol@kacis"),
            // Bozuk: kimlikten sonra host yok → güvenli taraf boş.
            ("http://kullanici:parola@", ""),
            ("http://@", ""),
            ("kullanici:parola@", ""),
        ];
        for (girdi, beklenen) in cases {
            assert_eq!(&strip_proxy_userinfo(girdi), beklenen, "girdi: {girdi}");
        }
    }

    /// G5: ilk açılışta boş token güvenli anahtarla dolar; başka hiçbir
    /// geçişte token'a dokunulmaz (C3 kurtarma testleri).
    #[test]
    fn ilk_acilista_bos_tokena_guvenli_anahtar_uretilir() {
        let previous = Settings::default();
        let mut next = Settings {
            web_enabled: true,
            ..Default::default()
        };
        ensure_web_token_on_enable(&previous, &mut next);
        assert_eq!(next.web_token.len(), 32);
        assert!(next.web_token.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(next.web_token, generate_web_token(), "benzersiz uretilmeli");
    }

    #[test]
    fn acikken_bos_birakilan_tokena_tekrar_uretilmez_ve_mevcut_ezilmez() {
        // Zaten açıkken boş bırakılmış (kullanıcı sürümünde uyarı görünür):
        let previous = Settings {
            web_enabled: true,
            ..Default::default()
        };
        let mut next = previous.clone();
        ensure_web_token_on_enable(&previous, &mut next);
        assert!(next.web_token.is_empty(), "acikken bos tokena dokunulmaz");
        // Mevcut token ilk açılışta bile ezilmez:
        let previous2 = Settings::default();
        let mut next2 = Settings {
            web_enabled: true,
            web_token: "benim-anahtarim".into(),
            ..Default::default()
        };
        ensure_web_token_on_enable(&previous2, &mut next2);
        assert_eq!(next2.web_token, "benim-anahtarim");
        // Kapalıyken üretim yok:
        let mut next3 = Settings::default();
        ensure_web_token_on_enable(&Settings::default(), &mut next3);
        assert!(next3.web_token.is_empty());
    }

    /// G3: yedek dosyasında proxy kimlik bilgisi geçmez (token bayrağı
    /// açıkken bile); host:port korunur, token kuralı değişmez.
    #[test]
    fn disa_aktarma_proxy_kimligini_icermez() {
        let mut settings = custom_settings();
        settings.proxy_url = "http://kullanici:gizliparola@proxy.local:8080".into();
        for include_token in [false, true] {
            let payload = export_payload(&settings, include_token, "x");
            let text = payload.to_string();
            assert!(!text.contains("gizliparola"), "parola sizdi: {text}");
            assert!(!text.contains("kullanici:"), "kullanici sizdi: {text}");
            assert_eq!(
                payload["settings"]["proxyUrl"], "http://proxy.local:8080",
                "host korunmali (include_token={include_token})"
            );
        }
        assert_eq!(
            export_payload(&settings, true, "x")["settings"]["webToken"],
            "gizli123",
            "token bayragi acikken token kuralı korunur"
        );
    }

    /// Faz C1/G2: disk sınırı — Completed/Cancelled kayıtların sırları
    /// `downloads.json`'a yazılmaz ve yeniden yüklemede de yoktur; Failed
    /// (resume çerezi ister) ve Paused kayıtlar diskte aynen korunur.
    #[test]
    fn bitmis_kayitta_sirlar_diske_yazilmaz_failed_korunur() {
        fn sirli(id: &str, status: Status) -> Download {
            let mut d = sample(id);
            d.status = status;
            d.cookie = Some("oturum=cok-gizli".into());
            d.extra_headers = Some(std::collections::BTreeMap::from([(
                "X-Gizli".to_string(),
                "baslik-gizli".to_string(),
            )]));
            d.proxy_url = Some("http://proxy-gizli:8080".into());
            d
        }
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        store.items = vec![
            sirli("done", Status::Completed),
            sirli("iptal", Status::Cancelled),
            sirli("hata", Status::Failed),
            sirli("duraklatildi", Status::Paused),
        ];
        store.save_sync().unwrap();

        let disk = std::fs::read_to_string(dir.path().join("downloads.json")).unwrap();
        // Diskte çerez yalnız Failed + Paused kayıtta geçer (2 kayıt);
        // Completed/Cancelled'da yazılmaz.
        assert_eq!(
            disk.matches("oturum=cok-gizli").count(),
            2,
            "yalniz Failed/Paused cerezi diskte kalmali: {disk}"
        );
        assert_eq!(disk.matches("proxy-gizli").count(), 2, "{disk}");

        let reloaded = Store::load(dir.path());
        let by_id = |id: &str| reloaded.items.iter().find(|d| d.id == id).unwrap();
        assert!(
            by_id("done").cookie.is_none(),
            "Completed cerezi temizlenmeli"
        );
        assert!(by_id("done").extra_headers.is_none() && by_id("done").proxy_url.is_none());
        assert!(
            by_id("iptal").cookie.is_none(),
            "Cancelled cerezi temizlenmeli"
        );
        assert_eq!(
            by_id("hata").cookie.as_deref(),
            Some("oturum=cok-gizli"),
            "Failed resume icin cerezi korur"
        );
        assert_eq!(
            by_id("duraklatildi").cookie.as_deref(),
            Some("oturum=cok-gizli"),
            "Paused devam icin cerezi korur"
        );
    }

    #[test]
    fn token_istenirse_disa_aktarilir() {
        let payload = export_payload(&custom_settings(), true, "x");
        assert_eq!(payload["settings"]["webToken"], "gizli123");
    }

    #[test]
    fn ice_aktarma_token_yoksa_mevcut_token_korunur() {
        let current = custom_settings();
        let payload = export_payload(&current, false, "x");

        // Farklı bir makinede token farklı olsun.
        let mut target = current.clone();
        target.web_token = "baska999".into();

        let outcome = apply_import(&target, &payload).unwrap();
        assert_eq!(
            outcome.settings.web_token, "baska999",
            "token'sız yedek mevcut token'ı silmemeli"
        );
        assert!(
            !outcome.changed.contains(&"webToken".to_string()),
            "token değişmedi sayılmalı"
        );
    }

    #[test]
    fn ice_aktarma_alanlari_uygular_ve_degisenleri_bildirir() {
        let current = Settings {
            max_concurrent: 3,
            download_dir: PathBuf::from("C:\\Users\\ornek\\A"),
            ..Settings::default()
        };

        let source = Settings {
            max_concurrent: 8,
            download_dir: PathBuf::from("C:\\Users\\ornek\\B"),
            notify_on_finish: false,
            ..current.clone()
        };
        let payload = export_payload(&source, false, "x");

        let outcome = apply_import(&current, &payload).unwrap();
        assert_eq!(outcome.settings.max_concurrent, 8);
        assert_eq!(
            outcome.settings.download_dir,
            PathBuf::from("C:\\Users\\ornek\\B")
        );
        assert!(!outcome.settings.notify_on_finish);
        assert!(outcome.changed.contains(&"maxConcurrent".to_string()));
        assert!(outcome.changed.contains(&"downloadDir".to_string()));
        assert!(outcome.warnings.is_empty());
    }

    #[test]
    fn bozuk_veya_yabanci_dosya_reddedilir() {
        let current = Settings::default();

        // Format imzası yanlış (ör. downloads.json).
        let wrong = serde_json::json!({ "format": "baska", "version": 1, "settings": {} });
        assert!(apply_import(&current, &wrong).is_err());

        // İmza yok.
        let missing = serde_json::json!({ "settings": {} });
        assert!(apply_import(&current, &missing).is_err());

        // Sürüm yok.
        let no_version = serde_json::json!({ "format": SETTINGS_FORMAT, "settings": {} });
        assert!(apply_import(&current, &no_version).is_err());

        // Gelecek sürüm: yarım uygulama yerine reddet.
        let future = serde_json::json!({
            "format": SETTINGS_FORMAT,
            "version": SETTINGS_EXPORT_VERSION + 1,
            "settings": {}
        });
        let err = apply_import(&current, &future).unwrap_err();
        assert!(err.contains("daha yeni"), "anlaşılır hata: {err}");

        // settings nesnesi yok.
        let no_settings = serde_json::json!({ "format": SETTINGS_FORMAT, "version": 1 });
        assert!(apply_import(&current, &no_settings).is_err());

        // JSON dizi (nesne değil).
        assert!(apply_import(&current, &serde_json::json!([1, 2])).is_err());
    }

    #[test]
    fn ice_aktarmada_degerler_sinirlanir() {
        let current = Settings::default();
        let payload = serde_json::json!({
            "format": SETTINGS_FORMAT,
            "version": 1,
            "settings": {
                "maxConcurrent": 999,
                "connections": 500,
                "webPort": 12,
                "webToken": "ge;çersiz!!token",
                "speedLimitKbps": 99_999_999u64,
                "proxyUrl": "ftp://yok"
            }
        });
        let outcome = apply_import(&current, &payload).unwrap();
        assert_eq!(outcome.settings.max_concurrent, 10, "üst sınır uygulandı");
        assert_eq!(outcome.settings.connections, crate::model::MAX_CONNECTIONS);
        assert_eq!(
            outcome.settings.web_port, 6790,
            "geçersiz port varsayılana döndü"
        );
        assert_eq!(
            outcome.settings.web_token, "geersiztoken",
            "geçersiz karakterler temizlendi (yalnız [A-Za-z0-9])"
        );
        assert_eq!(
            outcome.settings.speed_limit_kbps, 0,
            "anlamsız hız sınırsız sayıldı"
        );
        assert_eq!(
            outcome.settings.proxy_url, "",
            "tanınmayan proxy temizlendi"
        );
    }

    #[test]
    fn ice_aktarmada_bos_klasor_mevcut_olanı_korur() {
        let current = Settings {
            download_dir: PathBuf::from("C:\\Users\\ornek\\Mevcut"),
            ..Settings::default()
        };
        let payload = serde_json::json!({
            "format": SETTINGS_FORMAT,
            "version": 1,
            "settings": { "downloadDir": "   " }
        });
        let outcome = apply_import(&current, &payload).unwrap();
        assert_eq!(
            outcome.settings.download_dir,
            PathBuf::from("C:\\Users\\ornek\\Mevcut")
        );
        assert!(
            outcome.warnings.iter().any(|w| w.contains("boş")),
            "kullanıcı bilgilendirildi: {:?}",
            outcome.warnings
        );
    }

    #[test]
    fn ice_aktarma_gidis_donus_ayni_ayarlari_verir() {
        // Dışa aktar → içe aktar: alanlar birebir korunur (token hariç).
        let source = custom_settings();
        let payload = export_payload(&source, false, "x");
        let empty = Settings::default();
        let outcome = apply_import(&empty, &payload).unwrap();

        assert_eq!(outcome.settings.max_concurrent, source.max_concurrent);
        assert_eq!(outcome.settings.connections, source.connections);
        assert_eq!(outcome.settings.speed_limit_kbps, source.speed_limit_kbps);
        assert_eq!(outcome.settings.download_dir, source.download_dir);
        assert_eq!(outcome.settings.proxy_url, source.proxy_url);
        assert_eq!(outcome.settings.web_port, source.web_port);
    }

    #[test]
    fn olusturulamayan_klasor_eski_klasore_doner() {
        let mut previous = Settings::default();
        let dir = tempfile::tempdir().unwrap();
        previous.download_dir = dir.path().to_path_buf();

        let mut next = previous.clone();
        // Windows'ta sürücü öneki olmayan garip yol; Unix'te de oluşturulamaz.
        next.download_dir = PathBuf::from("Q:\\hydra-olmayan-surucu\\yok\\yer");

        let (settings, warnings) = verify_download_dir(&next, &previous);
        // Bu ortamda oluşturulabiliyorsa test anlamsız olur; o durumda atla.
        if warnings.is_empty() {
            return;
        }
        assert_eq!(settings.download_dir, previous.download_dir);
        assert!(warnings[0].contains("önceki klasör korundu"));
    }

    #[test]
    fn gecerli_klasor_kabul_edilir() {
        let previous = Settings::default();
        let dir = tempfile::tempdir().unwrap();
        let mut next = previous.clone();
        next.download_dir = dir.path().join("alt/klasor");

        let (settings, warnings) = verify_download_dir(&next, &previous);
        assert!(warnings.is_empty(), "uyarı olmamalı: {warnings:?}");
        assert_eq!(settings.download_dir, next.download_dir);
        assert!(settings.download_dir.is_dir(), "klasör oluşturuldu");
    }
}
