//! Indirme yoneticisi: kuyruk, eszamanlilik, ilerleme, duraklat/devam.

use crate::engine::http::{self, HttpError};
use crate::engine::{CancelToken, RateLimiter};
use crate::model::{fair_connections, plan_segments, Download, Kind, Status, TorrentFile};
use crate::store::{Settings, Store};
use crate::torrent::TorrentJob;
use crate::util;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::async_runtime::JoinHandle;
use tauri::{AppHandle, Emitter};

pub const EVENT_DOWNLOADS: &str = "downloads:changed";
pub const EVENT_NOTICE: &str = "hydra:notice";

#[derive(Debug, Clone, Default)]
pub struct AddOptions {
    pub dir: Option<PathBuf>,
    pub filename: Option<String>,
    pub referer: Option<String>,
    /// Giriş isteyen siteler için oturum çerezi (`name=value; ...`).
    pub cookie: Option<String>,
    /// Some(true) = yt-dlp, Some(false) = dogrudan HTTP, None = otomatik.
    pub media: Option<bool>,
    /// yt-dlp format kimligi (`-f`).
    pub format: Option<String>,
    /// Torrent'te indirilecek dosya indeksleri (`None` = hepsi).
    pub files: Option<Vec<usize>>,
    /// İndirme başına hız limiti (KB/sn). `None` = küresel, `Some(0)` =
    /// sınırsız (küreseli de ezer). Aralık `0..=10_000_000`.
    pub speed_limit_kbps: Option<u64>,
    /// Parçalı indirmede bağlantı sayısı. `None` = küresel. Aralık `1..=16`.
    pub connections: Option<usize>,
    /// `true` ise kayıt duraklatılmış başlar.
    pub start_paused: bool,
    /// RFC 3339: bu zamandan önce indirme başlamaz.
    pub not_before: Option<String>,
    /// Ek HTTP başlıkları (yalnız POST gövdesinden; GET ile gönderilemez).
    pub headers: Option<BTreeMap<String, String>>,
    /// İndirme başına proxy. `None` = küresel, `Some("")` = proxy yok.
    pub proxy_url: Option<String>,
}

/// İndirme başına seçeneklerin saf doğrulaması (web + Tauri komutu ortak).
/// Geçersiz değer `Err` döner; web katmanı bunu 400'e çevirir.
pub fn validate_add_options(options: &AddOptions) -> Result<(), String> {
    if let Some(speed) = options.speed_limit_kbps {
        if speed > 10_000_000 {
            return Err("speedLimitKbps 0..=10000000 aralığında olmalı".into());
        }
    }
    if let Some(connections) = options.connections {
        if !(1..=crate::model::MAX_CONNECTIONS).contains(&connections) {
            return Err(format!(
                "connections 1..={} aralığında olmalı",
                crate::model::MAX_CONNECTIONS
            ));
        }
    }
    if let Some(headers) = &options.headers {
        if headers.len() > 32 {
            return Err("En fazla 32 ek başlık gönderilebilir".into());
        }
        for (name, value) in headers {
            if name.trim().is_empty()
                || name
                    .chars()
                    .any(|c| c == ':' || c.is_whitespace() || c == '\0')
            {
                return Err(format!("Geçersiz başlık adı: {name:?}"));
            }
            if value.len() > 8 * 1024 || value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
                return Err(format!("Geçersiz başlık değeri: {name}"));
            }
        }
    }
    if let Some(proxy) = &options.proxy_url {
        if let Some(problem) = http::proxy_problem(proxy) {
            return Err(problem);
        }
    }
    if let Some(not_before) = &options.not_before {
        if crate::model::parse_rfc3339_epoch(not_before).is_none() {
            return Err("notBefore geçerli bir RFC 3339 zamanı olmalı".into());
        }
    }
    Ok(())
}

/// `not_before` dolu ve gelecekte mi? (ayrıştırılamazsa `false` — savunmacı)
fn not_before_in_future(not_before: Option<&str>) -> bool {
    match not_before.and_then(crate::model::parse_rfc3339_epoch) {
        Some(starts_at) => starts_at > now_ts(),
        None => false,
    }
}

/// `not_before` zamanı geldi mi? (ayrıştırılamazsa `false` — başlamaz sayılır;
/// doğrulama ekleme anında yapıldığı için kayıtlı değerler geçerlidir.)
fn not_before_due(not_before: Option<&str>, now_epoch: i64) -> bool {
    match not_before.and_then(crate::model::parse_rfc3339_epoch) {
        Some(starts_at) => starts_at <= now_epoch,
        None => false,
    }
}

/// Açılışta torrent'in motora girip girmeyeceği — **saf** durum tablosu
/// (Faz A1). Tek karar noktası: `resume_torrents` her kayıtta bu tabloya sorar.
///
/// - Motor kapalıyken (`torrent_enabled == false`) hepsi `Skip`: kayıtlara
///   dokunulmaz, motor kaydı da oluşmaz (elle `resume` o durumda zaten
///   "Torrent bulunamadı" verir; ayar açılıp yeniden açılışta yüklenir).
/// - `Completed` / `Cancelled` → `Skip`: iptal edilmiş torrent kullanıcının
///   iradesi dışında asla kendiliğinden başlamaz.
/// - Kullanıcının `Paused`'ı ve `Failed` → `LoadPaused`: motor girişi
///   oluşur (elle `resume` çalışabilsin) ama trafik kapalı yüklenir.
///   `Failed`'da kayıt durumu `Failed` kalır (bkz. `torrent_record_status_after_load`).
/// - `Queued` zamanlanmış: `not_before` gelecekteyse `LoadPausedScheduled`
///   (motor duraklatılmış, kayıt `Queued` — ticker zamanı gelince başlatır);
///   zamanı gelmişse/geçersizse `LoadRunning`.
/// - `Downloading` → `LoadRunning`; `not_before` gelecekteyse tutarlı olması
///   için yine `LoadPausedScheduled` (kayıt `Queued`'ya döner, zamanında başlar).
/// - Kullanıcı `Paused`'ında gelecekteki `not_before` tabloyu değiştirmez:
///   duraklatma baskındır, ticker yalnız `Queued` kayıtlara bakar.
/// - **Seçim penceresi (Faz F3/R2)**: `Downloading` + seçim bilinmiyor
///   (`torrent_files` yok/boş — motor yüklemesi hiç tamamlanmamış) →
///   `LoadPaused`. Seçim bilinmeden koşulsuz başlatmak tüm arşivi
///   kendiliğinden indirirdi; kayıt `Paused` kalır, kullanıcı gözden
///   geçirip elle `resume` eder. Diğer durumlar/konumlar aynen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResumeAction {
    Skip,
    LoadPaused,
    LoadPausedScheduled,
    LoadRunning,
}

fn torrent_resume_action(
    status: Status,
    not_before_future: bool,
    torrent_enabled: bool,
    selection_known: bool,
) -> ResumeAction {
    if !torrent_enabled {
        return ResumeAction::Skip;
    }
    match status {
        Status::Completed | Status::Cancelled => ResumeAction::Skip,
        Status::Paused | Status::Failed => ResumeAction::LoadPaused,
        Status::Downloading if !selection_known => ResumeAction::LoadPaused,
        Status::Queued | Status::Downloading => {
            if not_before_future {
                ResumeAction::LoadPausedScheduled
            } else {
                ResumeAction::LoadRunning
            }
        }
    }
}

/// Motor yüklemesi **sonrası kayıt durumu** — saf. Motorun duraklatılmış
/// yüklenmesi kayıt durumunu belirlemez: zamanlanmış kayıt `Queued` kalır
/// (ticker `promote_scheduled_torrents` yalnız `Queued`'a bakar), `Failed`
/// `Failed` kalır (hata arayüzde görünür; elle `resume` motoru açar),
/// kullanıcı `Paused`'ı `Paused` kalır. `Skip`'te kayıt zaten yüklenmez,
/// fonksiyon yalnızca savunmacı olarak girdiyi aynen döner.
/// Motor `add` yazımında kayıt durumu — **saf** (R2).
///
/// Yükleme sürerken kullanıcı kaydı `Cancelled`/`Paused`/`Completed`
/// yapmışsa kullanıcı isteği kazanır; koşulsuz `record_status` yazımı
/// iptali ezip indirmeyi diriltirdi. Diğer durumlarda amaçlanan durum
/// yazılır (mevcut davranış). `pub(crate)`: `torrent.rs` aynı kararı kullanır.
pub(crate) fn torrent_status_after_add(current: Status, intended: Status) -> Status {
    match current {
        Status::Cancelled | Status::Completed | Status::Paused => current,
        _ => intended,
    }
}

/// Yükleme sonrası motor hizalama kararı — **saf** (R2).
///
/// Motor `add` döndükten sonra kayıt güncel durumu yeniden okunur:
/// kullanıcı bu sırada iptal ettiyse motor girişi kaldırılır
/// (`RemoveEngine`), duraklattıysa motor duraklatılır (`PauseEngine`).
/// `Completed` hizalama gerektirmez (bitmiş torrent refresh'te yol çözer).
/// Kayıt durumu `torrent_status_after_add` ile zaten korunduğu için
/// burada yalnız motor tarafı düzeltilir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PostLoadAlign {
    Keep,
    RemoveEngine,
    PauseEngine,
}

fn torrent_post_load_align(current: Option<Status>, intended: Status) -> PostLoadAlign {
    match current {
        // Faz F3/R2 silme yarışı: kayıt yükleme sürerken silindiyse
        // (`None`) sahipsiz motor girişi kalmasın — kaldır (dosyalar kalır).
        None => PostLoadAlign::RemoveEngine,
        Some(Status::Cancelled) => PostLoadAlign::RemoveEngine,
        Some(Status::Paused) if intended != Status::Paused => PostLoadAlign::PauseEngine,
        _ => PostLoadAlign::Keep,
    }
}

/// Yükleme sonrası motor hizalaması (R2): güncel kaydı oku, kullanıcı
/// iptal/duraklatması motor girişine de yansısın. Hata yolundaki
/// mevcut koruma (`resume_torrents` Failed dalı) aynen kalır; bu,
/// başarı yolunun karşılığıdır. Kayıt silinmişse (`None`) motor girişi
/// kaldırılır (Faz F3/R2): dosyalar kalır, sahipsiz giriş kalmaz.
async fn align_torrent_after_load(state: &Arc<AppState>, id: &str, intended: Status) {
    let current = state.item(id).map(|d| d.status);
    match torrent_post_load_align(current, intended) {
        PostLoadAlign::Keep => {}
        PostLoadAlign::RemoveEngine => {
            state.torrent.remove(state, id, false).await;
        }
        PostLoadAlign::PauseEngine => {
            if let Err(err) = state.torrent.pause(state, id).await {
                eprintln!("[hydra] yükleme sonrası torrent duraklatılamadı ({id}): {err}");
            }
        }
    }
}

fn torrent_record_status_after_load(action: ResumeAction, loaded_status: Status) -> Status {
    match action {
        ResumeAction::Skip => loaded_status,
        ResumeAction::LoadPaused => {
            if loaded_status == Status::Failed {
                Status::Failed
            } else {
                Status::Paused
            }
        }
        ResumeAction::LoadPausedScheduled => Status::Queued,
        ResumeAction::LoadRunning => Status::Downloading,
    }
}

/// Kayıtlı `torrent_files`'tan motora verilecek seçim — **saf**.
///
/// - Liste yok (`None`) ya da liste boş (metadata hiç yazılmamış) → `None`
///   (hepsi). Boş listede seçim bilgisi yoktur; "hiçbiri" diye okunamaz.
/// - Hepsi dahilse → `None` (hepsi; motor listesi zaten hepsini seçili kurar).
/// - Kısmi seçimde → dahil indeksler (`Some`). Açılışta bu verilmezse motor
///   tüm dosyaları seçili açar ve kısmi torrent tüm arşivi kapsamaya başlardı.
/// - Hiçbiri dahil değilse (boş seçim kayda yazılmış olamaz — `apply_selection`
///   reddeder — ama savunmacı): tüm arşivi indirmek yerine en küçük dosya
///   (boyut, sonra en küçük indeks) `Some(vec![i])` döner. Böylece en az bir
///   dosya seçili kalır (motor seçim kuralı) ve indirme tek küçük dosyayla
///   sınırlı kalırsa bile kullanıcı listeyi elle düzeltip devam edebilir.
fn torrent_saved_selection(files: Option<&[TorrentFile]>) -> Option<Vec<usize>> {
    let files = files?;
    if files.is_empty() || files.iter().all(|f| f.included) {
        return None;
    }
    let mut included: Vec<usize> = files
        .iter()
        .filter(|f| f.included)
        .map(|f| f.index)
        .collect();
    if !included.is_empty() {
        included.sort_unstable();
        return Some(included);
    }
    files
        .iter()
        .min_by_key(|f| (f.length, f.index))
        .map(|f| vec![f.index])
}

/// Worker için hız limitori: indirme başına override varsa işçi-yerel
/// limiter (`Some(v)` → `v*1024` B/sn tam override hızı, `0` → sınırsız
/// yerel), yoksa paylaşılan global limiter (toplam tavan onda, bölme yok).
/// `RateLimiter::new` `Arc` döner; yerel limiter worker süresince yaşar.
fn worker_limiter(state: &Arc<AppState>, item: &Download) -> Arc<RateLimiter> {
    match item.speed_limit_kbps {
        Some(kbps) => RateLimiter::new(kbps.saturating_mul(1024)),
        None => state.limiter().clone(),
    }
}

/// İndirme başına proxy override istemcisi (Faz 2b): `None` → paylaşılan
/// küresel istemci klonu; `Some("")` → proxiesiz; `Some(v)` → o proxy'li
/// indirme-özel istemci. Kurulum maliyeti yalnız override durumunda ödenir;
/// geçersiz adres `Err` döner (indirme sessizce proxiesiz sürmez).
fn client_for_download(
    state: &Arc<AppState>,
    proxy_override: Option<&str>,
) -> Result<reqwest::Client, String> {
    match proxy_override {
        None => Ok(state.http()),
        Some(value) => http::build_client_with_proxy_override(value),
    }
}

/// `BTreeMap` başlıklarını `RequestHeaders.extra` dilimine çevirir.
/// Döndürülen `Vec`'in ömrü boyunca dilim geçerlidir (çağıran yaşatır).
fn extra_headers_vec(headers: &Option<BTreeMap<String, String>>) -> Option<Vec<(String, String)>> {
    headers.as_ref().map(|map| {
        map.iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect()
    })
}

struct Handle {
    cancel: Arc<CancelToken>,
    join: JoinHandle<()>,
    /// Bu işçinin nesli (Faz A4): spawn anında verilen monoton numara.
    /// Eski işçi, yeni işçi aynı kaydı devraldıktan sonra handle'ı ve
    /// ilerleme kaydını kaldıramaz; durumu da ezemez.
    generation: u64,
}

/// Nesil kararı — **saf**: işçi hâlâ güncel kayıtsa yazabilir/temizleyebilir.
/// Kayıt yoksa (işçi hiç kurulmamış / az önce temizlenmiş) hiçbiri günceldir.
fn generation_is_current(current: Option<u64>, generation: u64) -> bool {
    current == Some(generation)
}

/// Sürümlü paylaşılan sanitize snapshot önbelleği (Faz B2a, P2 düzeltmesi)
/// — **saf/yalnız bellek**: `AppState` kurmadan test edilebilir.
///
/// Tüm çıkışlar (Tauri `downloads:changed`, komut listesi, web listesi, SSE,
/// tray tooltip) tek `Arc<Vec<Download>>`'i paylaşır; istemci başına ayrı
/// klon+sanitize+serileştirme yok. Sürüm, store kilidi **altında** artırılır
/// (mutasyon noktaları `AppState::bump_snapshot` çağırır): böylece sürümü
/// okuyup sonra store'u okuyan kurucu, içeriğinden **eski olmayan** bir
/// sürümle etiketleyebilir. Fazla artırmak zararsız (önbellek bir kez
/// yenilenir), az artırmak bayat snapshot demektir — mutasyon noktaları
/// RETURN'de listelidir.
///
/// Kilit sıralaması: önbellek kilidi ile store kilidi **iç içe tutulmaz** —
/// kurucu store'u okurken önbellek kilidini bırakmıştır; kurulum da store
/// kilidi bırakıldıktan sonra yapılır. Deadlock yolu yok.
pub struct SnapshotCache {
    version: AtomicU64,
    entry: Mutex<Option<Arc<CachedSnapshot>>>,
}

pub struct CachedSnapshot {
    version: u64,
    items: Arc<Vec<Download>>,
    /// Aynı sürüm için tek serileştirme (SSE bunu paylaşır).
    json: Mutex<Option<Arc<String>>>,
}

impl SnapshotCache {
    fn new() -> Self {
        Self {
            version: AtomicU64::new(0),
            entry: Mutex::new(None),
        }
    }

    /// Mutasyon sonrası sürümü artırır (store kilidi altında çağrılır).
    pub fn bump(&self) {
        self.version.fetch_add(1, Ordering::SeqCst);
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::SeqCst)
    }

    /// Güncel sürümün önbellek girdisini döner; yoksa `build` ile bir kez
    /// üretip kurar. Sürüm değişmediyse **aynı** `Arc` döner (ptr eşitliği).
    fn get_or_build(&self, build: &dyn Fn() -> Vec<Download>) -> Arc<CachedSnapshot> {
        // Sürüm, build'in store okumasından ÖNCE okunur: girdi bu sürümle
        // etiketlenir; içerik daha yeniyse bir sonraki okuma yine kaçırır
        // (güvenli yön). Tersi (bayat içeriği yeni sürümle etiketlemek)
        // bu sırayla oluşamaz.
        let version = self.version();
        if let Some(entry) = self.entry.lock().unwrap().clone() {
            if entry.version == version {
                return entry;
            }
        }
        let built = Arc::new(CachedSnapshot {
            version,
            items: Arc::new(build()),
            json: Mutex::new(None),
        });
        let mut slot = self.entry.lock().unwrap();
        match slot.as_ref() {
            // Geç gelen bayat kurucu, yeni girdiyi ezemez.
            Some(existing) if existing.version > version => existing.clone(),
            Some(existing) if existing.version == version => existing.clone(),
            _ => {
                *slot = Some(built.clone());
                built
            }
        }
    }
}

impl CachedSnapshot {
    /// Bu sürümün JSON'ı: ilk çağrıda bir kez serileştirilir, sonra paylaşılır.
    pub fn json(&self) -> Arc<String> {
        let mut slot = self.json.lock().unwrap();
        if let Some(json) = slot.as_ref() {
            return json.clone();
        }
        let json = Arc::new(serde_json::to_string(&*self.items).unwrap_or_else(|_| "[]".into()));
        *slot = Some(json.clone());
        json
    }
}

pub struct AppState {
    pub app: AppHandle,
    pub store: Mutex<Store>,
    /// Sürümlü paylaşılan sanitize snapshot (bkz. `SnapshotCache`).
    snapshot_cache: SnapshotCache,
    handles: Mutex<HashMap<String, Handle>>,
    /// İndirme → güncel işçi nesli. Spawn, görevi başlatmadan **önce**
    /// buraya yazılır; böylece işçi ilk adımından itibaren kendi
    /// neslini sorgulayabilir (handle kaydı spawn'dan sonra gelir).
    worker_generations: Mutex<HashMap<String, u64>>,
    /// Son verilen işçi nesli sayacı (monoton; 0 kullanılmaz).
    worker_generation_seq: AtomicU64,
    progress: Mutex<HashMap<String, Arc<Vec<AtomicU64>>>>,
    limiter: Arc<RateLimiter>,
    /// Proxy ayarı değişince yeniden kurulur (klonu ucuz).
    http: Mutex<reqwest::Client>,
    started: Instant,
    /// Kapanış/kurulum başladı: kuyruk bir daha iş başlatmaz (`schedule` erken
    /// döner). Aksi hâlde duraklatmanın boşalttığı yuvaya kuyruk terfi eder,
    /// indirme başlar ve kurulum onu keser.
    shutting_down: AtomicBool,
    /// Kapanış yolunun motor tarafında duraklattığı torrent id'leri.
    /// `cancel_shutdown` yalnız bunları geri başlatır (kullanıcının kendi
    /// duraklattıklarına dokunulmaz).
    shutdown_torrents: Mutex<Vec<String>>,
    pub capture: Mutex<Option<crate::capture::CaptureHandle>>,
    pub web: Mutex<Option<crate::web::WebHandle>>,
    pub torrent: crate::torrent::TorrentEngine,
}

/// Kritik kayıt (Faz A7): `save_sync` ile yazıp diskteki anlığı bellekle
/// doğrular. Yazıcı thread'i disk hatasını yalnız logladığı için
/// `save_sync` tek başına yetmez; doğrulama yazılamaz dizinde hatayı yüzeye
/// taşır. **Store kilidi altında** çağrılmalıdır (çağıranlar kilidi tutar;
/// `persist_critical` kilidi kendisi alır) — kilit altındayken başka kayıt
/// araya giremez, disk anlığı bu çağrının anlığıyla karşılaştırılır.
fn save_critical(store: &Store) -> Result<(), String> {
    store
        .save_sync()
        .map_err(|e| format!("Durum kaydedilemedi: {e}"))?;
    verify_state_on_disk(store)
}

/// Diskteki `downloads.json` anlığının bellekle aynı olduğunu doğrular
/// (ayarlar + kayıtlar). Uyuşmazlık/yokluk = yazma başarısız sayılır.
fn verify_state_on_disk(store: &Store) -> Result<(), String> {
    let text = std::fs::read_to_string(store.state_path())
        .map_err(|e| format!("Durum dosyası doğrulanamadı: {e}"))?;
    let disk: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("Durum dosyası doğrulanamadı: {e}"))?;
    let settings =
        serde_json::to_value(&store.settings).map_err(|e| format!("Durum doğrulanamadı: {e}"))?;
    // Disk anlığı bitmiş kayıtlarda sırları temizler (store snapshot_json,
    // Faz C1/G2) — doğrulama aynı kanonik temsille karşılaştırmalı, yoksa
    // çerezli tamamlanmış kayıt varken her kritik kayıt yanlışlıkla hata verir.
    let mut disk_items = store.items.clone();
    for item in &mut disk_items {
        item.clear_secrets_when_finished();
    }
    let items =
        serde_json::to_value(&disk_items).map_err(|e| format!("Durum doğrulanamadı: {e}"))?;
    if disk.get("settings") != Some(&settings) || disk.get("items") != Some(&items) {
        return Err(
            "Durum kaydedilemedi: diskteki kayıt bellekle uyuşmuyor (yazma doğrulanamadı)".into(),
        );
    }
    Ok(())
}

impl AppState {
    pub fn new(app: AppHandle, mut store: Store) -> Arc<Self> {
        if store.settings.download_dir.as_os_str().is_empty() {
            store.settings.download_dir = default_download_dir();
        }
        let _ = std::fs::create_dir_all(&store.settings.download_dir);
        let limiter = RateLimiter::new(store.settings.speed_limit_bytes());
        let proxy = store.settings.proxy_url.clone();
        let _ = store.save();

        Arc::new(Self {
            app,
            snapshot_cache: SnapshotCache::new(),
            store: Mutex::new(store),
            handles: Mutex::new(HashMap::new()),
            worker_generations: Mutex::new(HashMap::new()),
            worker_generation_seq: AtomicU64::new(0),
            progress: Mutex::new(HashMap::new()),
            limiter,
            http: Mutex::new(http::build_client_with_proxy(&proxy)),
            started: Instant::now(),
            shutting_down: AtomicBool::new(false),
            shutdown_torrents: Mutex::new(Vec::new()),
            capture: Mutex::new(None),
            web: Mutex::new(None),
            torrent: crate::torrent::TorrentEngine::new(),
        })
    }

    pub fn snapshot(&self) -> Vec<Download> {
        self.store.lock().unwrap().items.clone()
    }

    /// API/olay çıkışı için sanitize edilmiş liste (çerez/ek başlık/proxy yok).
    /// `snapshot()` ham kalır (iç kullanım: worker'lar `item()` ile okur);
    /// disk kaydı daima orijinal kaydı yazar.
    ///
    /// Sürümlü önbellekten gelir: sürüm değişmediyse sanitize edilmiş
    /// listenin yalnız dış `Vec` klonu yapılır (içerik bir kez üretilir).
    /// Sıcak yollar `snapshot_shared()` kullanır.
    pub fn snapshot_for_api(&self) -> Vec<Download> {
        (*self.snapshot_shared()).clone()
    }

    /// Paylaşılan sanitize snapshot: sürüm değişmedikçe **aynı** `Arc`.
    /// Tüm çıkışlar (emit, komutlar, web, SSE, tray) bunu paylaşır.
    pub fn snapshot_shared(&self) -> Arc<Vec<Download>> {
        self.snapshot_cache
            .get_or_build(&|| {
                crate::model::sanitized_list_for_api(&self.store.lock().unwrap().items)
            })
            .items
            .clone()
    }

    /// `(sürüm, paylaşılan JSON)`: SSE sürüm değişmedikçe aynı JSON
    /// string'ini yeniden kullanır (istemci başına serileştirme yok).
    pub fn snapshot_json_shared(&self) -> (u64, Arc<String>) {
        let entry = self.snapshot_cache.get_or_build(&|| {
            crate::model::sanitized_list_for_api(&self.store.lock().unwrap().items)
        });
        (entry.version, entry.json())
    }

    /// Snapshot sürümünü artırır — **store kilidi altında**, mutasyondan
    /// hemen sonra çağrılır (bkz. `SnapshotCache`). Mutasyon noktalarının
    /// tam listesi: `update_item`, `sync_progress`, `schedule` terfisi,
    /// ticker ilerleme turu, HTTP/HLS/DASH iptal kolları, ekle/sil/temizle,
    /// pause/resume/cancel, kapanış işaretleme, açılışta kuyruk düzeltme.
    fn bump_snapshot(&self) {
        self.snapshot_cache.bump();
    }

    pub fn item(&self, id: &str) -> Option<Download> {
        self.store.lock().unwrap().find(id).cloned()
    }

    pub fn parts_dir(&self, id: &str) -> PathBuf {
        self.store.lock().unwrap().parts_dir(id)
    }

    /// TLS sertifika klasörü: `<app_data>/tls/`.
    pub fn tls_dir(&self) -> PathBuf {
        use tauri::Manager;
        let base = self
            .app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| PathBuf::from("."));
        base.join("tls")
    }

    pub fn torrents_root(&self) -> PathBuf {
        self.store.lock().unwrap().torrents_root()
    }

    pub fn settings(&self) -> Settings {
        self.store.lock().unwrap().settings.clone()
    }

    pub fn http(&self) -> reqwest::Client {
        // reqwest::Client klonu ucuzdur (icte Arc). Proxy ayari degisince
        // `rebuild_http` yeni istemci koyar; boylece calisan indirmeler
        // eski istemcileriyle devam eder, yenileri proxy'yi kullanir.
        self.http.lock().unwrap().clone()
    }

    /// Proxy/ayar degisikliginden sonra HTTP istemcisini yeniden kurar.
    pub fn rebuild_http(&self) {
        let proxy = self.settings().proxy_url;
        let client = http::build_client_with_proxy(&proxy);
        *self.http.lock().unwrap() = client;
    }

    pub fn limiter(&self) -> &Arc<RateLimiter> {
        &self.limiter
    }

    /// Su anda indiren HTTP is sayisi (baglanti butcesini paylastirmak icin).
    pub fn active_http_downloads(&self) -> usize {
        let store = self.store.lock().unwrap();
        store
            .items
            .iter()
            .filter(|d| d.kind == Kind::Http && d.status == Status::Downloading)
            .count()
    }

    pub fn uptime_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    /// En-iyi-çaba kayıt: arka plan yolları (ticker, işçi bitişi) bunu
    /// kullanır ve hata yalnız loglanır. Kullanıcı-görünür kritik işlemler
    /// `persist_critical()` kullanır ve hatayı yüzeye taşır (Faz A7).
    pub fn persist(&self) {
        let store = self.store.lock().unwrap();
        if let Err(e) = store.save() {
            eprintln!("[hydra] durum kaydedilemedi: {e}");
        }
    }

    /// Kritik kullanıcı işlemi kaydı (Faz A7): senkron yazar ve hatayı
    /// çağırana taşır. Arka plan ticker/worker kayıtları `persist()` ile
    /// en-iyi-çaba kalır; ayar/ekle/duraklat/sil gibi işlemler bunu kullanır.
    /// Performans notu: her kritik işlemde dosya yazımı + doğrulama beklenir
    /// (kullanıcı etkileşimi sıklığında kabul edilebilir).
    pub fn persist_critical(&self) -> Result<(), String> {
        let store = self.store.lock().unwrap();
        save_critical(&store)
    }

    /// Kuyruktaki en yeni sürüm yazılana kadar bekler (kapanış yolu:
    /// `pause_http_for_shutdown` kilit bırakıldıktan sonra bunu çağırır —
    /// yazıcı store kilidine dokunmadığı için kilit sırası güvenli).
    pub fn flush_persist(&self) {
        self.store.lock().unwrap().flush();
    }

    /// Kapanış/kurulum yolunu kilitler: bundan sonra `schedule()` kuyruktan
    /// **hiç** iş başlatmaz. Bir kez açılır ve açık kalır (süreç kapanıyor).
    ///
    /// İleride "kurulumdan vazgeç, çalışmaya devam et" gibi bir yol eklenirse
    /// burada açıkça `AtomicBool::store(false, Ordering::SeqCst)` ile sıfırlanmalı
    /// ve `schedule(state)` yeniden çağrılmalı; yoksa kuyruk sonsuza dek durur.
    pub fn begin_shutdown(&self) {
        self.shutting_down.store(true, Ordering::SeqCst);
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::SeqCst)
    }

    /// Kurulumdan vazgeçildi: kilidi açar (kuyruk yeniden çalışabilir).
    ///
    /// `begin_shutdown`'ın yorumunda sözü edilen sıfırlama yolu budur.
    pub fn clear_shutdown(&self) {
        self.shutting_down.store(false, Ordering::SeqCst);
    }

    /// Kapanışın motor tarafında duraklattığı torrent'leri devralır
    /// (liste bir kez teslim edilir: ikinci `cancel_shutdown` boş görür).
    fn take_shutdown_torrents(&self) -> Vec<String> {
        std::mem::take(&mut *self.shutdown_torrents.lock().unwrap())
    }

    fn remember_shutdown_torrent(&self, id: &str) {
        let mut list = self.shutdown_torrents.lock().unwrap();
        if !list.iter().any(|existing| existing == id) {
            list.push(id.to_string());
        }
    }

    pub fn emit_downloads(&self) {
        // Tam `Download[]` sözleşmesi aynı; içerik paylaşılan önbellekten.
        let items = self.snapshot_shared();
        let _ = self.app.emit(EVENT_DOWNLOADS, &*items);
    }

    pub fn notice(&self, message: impl Into<String>, level: &str) {
        let _ = self.app.emit(
            EVENT_NOTICE,
            serde_json::json!({ "message": message.into(), "level": level }),
        );
    }

    /// Indirme bitti/hata verdi: isletim sistemi bildirimi goster (ayar acikken).
    ///
    /// Bildirim basarisiz olursa indirme akisini bozmaz; yalnizca loglanir.
    pub fn notify(&self, title: &str, body: &str) {
        if !self.settings().notify_on_finish {
            return;
        }
        if let Err(err) = self.send_notification(title, body) {
            eprintln!("[hydra] bildirim gosterilemedi: {err}");
        }
    }

    /// Bildirimi kosulsuz gonderir (ayar kontrolu yok); hatayi dondurur.
    /// Ayarlardaki "Test bildirimi" dugmesi bunu kullanir.
    ///
    /// `notify-rust` dogrudan kullaniliyor: Tauri eklentisi gonderimi arka planda
    /// yapip hatayi yutuyordu, yani "gonderildi" bilgisi guvenilir degildi.
    pub fn send_notification(&self, title: &str, body: &str) -> Result<(), String> {
        let app_id = self.app.config().identifier.clone();
        let display = self
            .app
            .config()
            .product_name
            .clone()
            .unwrap_or_else(|| app_id.clone());
        ensure_app_id_registered(&app_id, &display)?;
        let mut notification = notify_rust::Notification::new();
        notification.summary(title).body(body).auto_icon();
        #[cfg(windows)]
        {
            notification.app_id(&app_id);
        }
        notification.show().map(|_| ()).map_err(|e| e.to_string())
    }
    pub fn update_item<F: FnOnce(&mut Download)>(&self, id: &str, f: F) -> bool {
        let mut store = self.store.lock().unwrap();
        match store.find_mut(id) {
            Some(item) => {
                f(item);
                // Merkezi mutasyon noktası (ytdlp/torrent/worker'lar):
                // sürüm store kilidi altında artar.
                self.bump_snapshot();
                true
            }
            None => false,
        }
    }

    /// Sonraki işçi nesli (monoton). Her spawn bunu bir kez alır.
    fn next_generation(&self) -> u64 {
        self.worker_generation_seq.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Bu nesil hâlâ kaydın güncel işçisi mi? (Faz A4, A6; ytdlp işçisi de
    /// aynı denetimi kullanır — Faz B5 A6 artığı.)
    pub(crate) fn is_current_gen(&self, id: &str, generation: u64) -> bool {
        let current = self.worker_generations.lock().unwrap().get(id).copied();
        generation_is_current(current, generation)
    }

    /// Nesil sahipliğini önceden denetleyen `update_item`: eski işçi
    /// (duraklat → hızlı devam sonrası geç biten) yeni işçinin kaydını
    /// ezemez. Denetim ile yazım arasındaki yarış penceresi bilinçli
    /// olarak küçük tutulur: merkezi nokta burasıdır.
    pub(crate) fn update_item_if_current<F: FnOnce(&mut Download)>(
        &self,
        id: &str,
        generation: u64,
        f: F,
    ) -> bool {
        if !self.is_current_gen(id, generation) {
            return false;
        }
        self.update_item(id, f)
    }

    pub fn cancel_token(&self, id: &str) -> Option<Arc<CancelToken>> {
        self.handles
            .lock()
            .unwrap()
            .get(id)
            .map(|h| h.cancel.clone())
    }

    /// Depodaki segmentleri atomik ilerleme sayaclariyla esitle.
    /// Nesil denetimi: eski işçi yeni işçinin segment kaydını ezemez.
    fn sync_progress(&self, id: &str, generation: u64, progress: &[AtomicU64]) {
        if !self.is_current_gen(id, generation) {
            return;
        }
        let mut store = self.store.lock().unwrap();
        let Some(item) = store.find_mut(id) else {
            return;
        };
        let mut sum = 0u64;
        for (i, seg) in item.segments.iter_mut().enumerate() {
            if let Some(atom) = progress.get(i) {
                let value = atom.load(Ordering::Relaxed);
                seg.done = seg.total_len().map(|len| value.min(len)).unwrap_or(value);
            }
            sum = sum.saturating_add(seg.done);
        }
        item.downloaded_bytes = sum;
        if let Some(total) = item.total_bytes {
            if total > 0 {
                item.progress = Some((sum as f64 / total as f64).clamp(0.0, 1.0));
            }
        } else {
            item.progress = None;
        }
        self.bump_snapshot();
    }

    /// İşçi bitiş temizliği — **nesil sahipliğiyle**: yalnız kendi
    /// nesli hâlâ güncel kayıt ise handle + ilerleme kaydı kaldırılır.
    /// Eski işçi geç biterse yeni işçininki silinmez.
    fn clear_worker(&self, id: &str, generation: u64) {
        {
            let mut generations = self.worker_generations.lock().unwrap();
            if !generation_is_current(generations.get(id).copied(), generation) {
                return;
            }
            generations.remove(id);
        }
        let handle_current = {
            let mut handles = self.handles.lock().unwrap();
            match handles.get(id) {
                Some(handle) if handle.generation == generation => {
                    handles.remove(id);
                    true
                }
                _ => false,
            }
        };
        if handle_current {
            self.progress.lock().unwrap().remove(id);
        }
    }
}

pub fn default_download_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    home.map(|h| h.join("Downloads"))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn now_ts() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Kuyruktan başlatılacaklar — kapanış kilidi açıkken **hiç terfi yok**.
///
/// Saf: `schedule` store kilidinin içinde çağırır, böylece `begin_shutdown`
/// ile terfi arasında yarış kalmaz. Kapanışta duraklatma yuva boşaltır;
/// burada engellenmezse kuyruk terfi eder, indirme başlar ve kurulum onu keser.
fn take_queued_for_schedule(store: &mut Store, limit: usize, shutting_down: bool) -> Vec<String> {
    // Yerel saat: kullanici "02:00" derken kendi saatini kasteder.
    let minute = {
        use chrono::Timelike;
        let now = chrono::Local::now();
        now.hour() * 60 + now.minute()
    };
    take_queued_for_schedule_at(store, limit, shutting_down, minute)
}

/// `take_queued_for_schedule`'in saf çekirdeği: zaman penceresi verilen dakikaya
/// göre değerlendirilir (testler saati enjekte eder).
fn take_queued_for_schedule_at(
    store: &mut Store,
    limit: usize,
    shutting_down: bool,
    minute_of_day: u32,
) -> Vec<String> {
    if shutting_down {
        return Vec::new();
    }
    // Zaman penceresi disinda: bekleyenler `Queued` kalir, calisanlar durdurulmaz.
    if !crate::schedule::in_window(
        minute_of_day,
        &store.settings.schedule_start,
        &store.settings.schedule_end,
    ) {
        return Vec::new();
    }
    store.take_queued(limit)
}

/// Kuyruktaki isleri bos kapasite kadar baslat.
pub fn schedule(state: &Arc<AppState>) {
    let ids = {
        let mut store = state.store.lock().unwrap();
        let max = store.settings.max_concurrent;
        let running = store.running_count();
        // Global hiz butcesi bolunmez (Faz B1): toplam tavan tek limiterda
        // tam global hizla uygulanir, aktif sayisi limiter'a bildirilmez.
        if running >= max {
            return;
        }
        let ids = take_queued_for_schedule(&mut store, max - running, state.is_shutting_down());
        if ids.is_empty() {
            return;
        }
        state.bump_snapshot();
        if let Err(e) = store.save() {
            eprintln!("[hydra] durum kaydedilemedi: {e}");
        }
        ids
    };
    for id in ids {
        spawn_worker(state.clone(), id);
    }
    state.emit_downloads();
}

fn spawn_worker(state: Arc<AppState>, id: String) {
    let cancel = CancelToken::new();
    let worker_state = state.clone();
    let worker_cancel = cancel.clone();
    let task_id = id.clone();

    // Nesil spawn'dan ÖNCE kaydedilir: işçi ilk adımından itibaren
    // kendi neslini sorgulayabilir. Aynı kayıt için yeni spawn,
    // eski işçiyi bu noktada anında "bayat" yapar (duraklat → hızlı
    // devam senaryosu); eski işçi artık kayıt yazamaz/temizleyemez.
    let generation = state.next_generation();
    state
        .worker_generations
        .lock()
        .unwrap()
        .insert(id.clone(), generation);

    // `tokio::spawn` çağıran thread'de runtime bağlamı ister; `setup()` ana thread'de
    // çalıştığı için yarım kalan indirme varken uygulama açılışta
    // "there is no reactor running" paniğiyle çöküyordu (0xc0000409).
    // Tauri'nin runtime'ı her bağlamdan çağrılabilir.
    let join = tauri::async_runtime::spawn(async move {
        let kind = worker_state.item(&task_id).map(|d| d.kind);
        match kind {
            Some(Kind::Http) => {
                run_http(
                    worker_state.clone(),
                    task_id.clone(),
                    worker_cancel,
                    generation,
                )
                .await
            }
            // Media işçisi ytdlp.rs'dedir; yazımları nesil denetimlidir
            // (Faz B5, A6 artığı — `update_item_if_current`).
            Some(Kind::Media) => {
                crate::ytdlp::run(
                    worker_state.clone(),
                    task_id.clone(),
                    worker_cancel,
                    generation,
                )
                .await
            }
            Some(Kind::Hls) => {
                run_hls(
                    worker_state.clone(),
                    task_id.clone(),
                    worker_cancel,
                    generation,
                )
                .await
            }
            Some(Kind::Dash) => {
                run_dash(
                    worker_state.clone(),
                    task_id.clone(),
                    worker_cancel,
                    generation,
                )
                .await
            }
            // Torrent'ler kendi motorunda calisir; kuyruga girmez.
            Some(Kind::Torrent) | None => {}
        }
        worker_state.clear_worker(&task_id, generation);
        worker_state.persist();
        worker_state.emit_downloads();
        schedule(&worker_state);
    });

    state.handles.lock().unwrap().insert(
        id,
        Handle {
            cancel,
            join,
            generation,
        },
    );
}

/// Tüm-dosya turunda ikinci deneme yapılsın mı? — **saf** karar.
///
/// Segment bazlı denemeler `engine::http` içinde biter; buradaki ikinci tur
/// yalnız bir kez denenir. Askıda kalma (stall) **asla** ikinci kez denenmez:
/// HTTP çekirdeğinde stall bütçesi zaten 1'dir (değişmez 13 — askıda kalan
/// sunucu 2×30 sn bekletilmemeli).
fn should_retry_whole_file(err: &HttpError, attempt: u32, cancelled: bool) -> bool {
    !cancelled && attempt < 2 && !err.is_stall() && err.retry_after().is_some()
}

/// tek bir HTTP indirmesini yurutur; durum/segment kaydini kendisi gunceller.
/// `generation`: bu işçinin nesli; kritik yazımların hepsi güncel
/// nesille korunur (bkz. `update_item_if_current`).
async fn run_http(state: Arc<AppState>, id: String, cancel: Arc<CancelToken>, generation: u64) {
    let Some(mut local) = state.item(&id) else {
        return;
    };
    // Kullanici spawn ile ilk adim arasinda duraklatmis olabilir.
    if local.status != Status::Downloading {
        return;
    }
    let parts_dir = state.parts_dir(&id);
    let _ = tokio::fs::create_dir_all(&parts_dir).await;

    if local.segments.is_empty() {
        // Baglanti butcesi tum acik indirmelere paylastirilir: 10 indirme × 16
        // baglanti = 160 soket acmak yerine 64'u gecmeyiz.
        let active = state.active_http_downloads();
        let connections = fair_connections(local.connections, active);
        local.segments = plan_segments(local.total_bytes, local.resumable, connections);
    }
    if !local.resumable {
        // Range yok: onceki yarim veri guvenilmez, bastan basla.
        for seg in &mut local.segments {
            seg.done = 0;
        }
        http::remove_dir(&parts_dir).await;
        let _ = tokio::fs::create_dir_all(&parts_dir).await;
    }
    if local.total_bytes == Some(0) {
        finish_completed(&state, &id, &parts_dir, &local.segments, true, generation).await;
        return;
    }

    if !state.update_item_if_current(&id, generation, |item| {
        item.status = Status::Downloading;
        item.segments = local.segments.clone();
    }) {
        return;
    }
    state.persist();
    state.emit_downloads();

    if !state.is_current_gen(&id, generation) {
        return;
    }
    let mut progress = Arc::new(new_atomics(&local.segments));
    state
        .progress
        .lock()
        .unwrap()
        .insert(id.clone(), progress.clone());

    // İndirme başına proxy override istemcisi (yalnız override'da kurulur).
    let client = match client_for_download(&state, local.proxy_url.as_deref()) {
        Ok(client) => client,
        Err(message) => {
            fail_worker(&state, &id, &message, generation);
            return;
        }
    };

    let mut attempt = 0u32;
    loop {
        attempt += 1;
        // Gecici hata tekrarini arayuze tasi: "3/5 deneme, 2 sn sonra".
        let on_retry = {
            let state = state.clone();
            let id = id.clone();
            move |attempt: u32, max: u32, wait: Duration| {
                state.update_item_if_current(&id, generation, |item| {
                    item.retry = Some(crate::model::Retry {
                        attempt,
                        max,
                        wait_ms: wait.as_millis().min(u64::MAX as u128) as u64,
                    });
                    item.speed_bps = 0;
                });
                state.emit_downloads();
            }
        };
        // Faz 2 köprüsü: ek başlıklar + işçi-yerel hız limitori.
        // `extra_vec` ve `limiter` await boyunca yaşatılır.
        let extra_vec = extra_headers_vec(&local.extra_headers);
        let limiter = worker_limiter(&state, &local);
        let result = http::download_segments(http::DownloadRequest {
            expected_total: local.total_bytes,
            client: &client,
            url: &local.url,
            headers: http::RequestHeaders::with_extra(
                local.referer.as_deref(),
                local.cookie.as_deref(),
                extra_vec.as_deref(),
            ),
            segments: &local.segments,
            parts_dir: &parts_dir,
            cancel: &cancel,
            progress: progress.as_slice(),
            limiter: &limiter,
            on_retry: Some(&on_retry),
            etag: local.etag.as_deref(),
        })
        .await;
        state.sync_progress(&id, generation, &progress);
        // Bekleme sırasında duraklat→devam yeni işçi başlatmış olabilir:
        // bayat işçi hiçbir kolunda durumu ezemez.
        if !state.is_current_gen(&id, generation) {
            return;
        }

        match result {
            Ok(()) => {
                state.update_item_if_current(&id, generation, |item| item.retry = None);
                finish_completed(&state, &id, &parts_dir, &local.segments, false, generation).await;
                return;
            }
            Err(HttpError::Cancelled) => {
                let mut store = state.store.lock().unwrap();
                if let Some(item) = store.find_mut(&id) {
                    if item.status == Status::Downloading {
                        item.status = Status::Paused;
                    }
                    item.speed_bps = 0;
                    item.retry = None;
                }
                state.bump_snapshot();
                let _ = store.save();
                drop(store);
                state.emit_downloads();
                return;
            }
            Err(HttpError::RangeIgnored) if attempt < 2 => {
                // Sunucu Range'i yok saydi: tek baglanti ile bastan indir.
                http::remove_dir(&parts_dir).await;
                let _ = tokio::fs::create_dir_all(&parts_dir).await;
                local.resumable = false;
                local.connections = 1;
                // Tek bağlantıyla baştan inilecek: eski ETag/If-Range artık
                // taşınmaz (200 gövdesi kabul edilecek; bkz. attempt_once).
                local.etag = None;
                local.segments = plan_segments(local.total_bytes, false, 1);
                progress = Arc::new(new_atomics(&local.segments));
                if !state.is_current_gen(&id, generation) {
                    return;
                }
                state
                    .progress
                    .lock()
                    .unwrap()
                    .insert(id.clone(), progress.clone());
                state.update_item_if_current(&id, generation, |item| {
                    item.resumable = false;
                    item.connections = 1;
                    item.etag = None;
                    item.segments = local.segments.clone();
                    item.retry = None;
                });
                state.persist();
                continue;
            }
            Err(err) => {
                // Segment bazli tekrar deneme `engine::http` icinde biter; burada
                // yalniz bir kez "tum dosya" turu denenir (parcalar diskte kalir).
                // Stall (askida kalma) ikinci kez denenmez (degismez 13):
                // cekirdekteki butce 1'ken dis turda +1 vermek 2x30 sn bekletir.
                if should_retry_whole_file(&err, attempt, cancel.is_cancelled()) {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    if let Some(item) = state.item(&id) {
                        local.segments = item.segments;
                    }
                    continue;
                }
                if cancel.is_cancelled() {
                    return;
                }
                state.update_item_if_current(&id, generation, |item| {
                    item.status = Status::Failed;
                    item.speed_bps = 0;
                    item.error = Some(err.to_string());
                    item.finished_at = Some(now_ts());
                    item.retry = None;
                });
                if let Some(item) = state.item(&id) {
                    state.notify(
                        "İndirme başarısız",
                        &notify_body(&item.filename, item.error.as_deref()),
                    );
                }
                state.persist();
                state.emit_downloads();
                return;
            }
        }
    }
}

fn new_atomics(segments: &[crate::model::Segment]) -> Vec<AtomicU64> {
    segments.iter().map(|s| AtomicU64::new(s.done)).collect()
}

/// HLS indirmesini yurutur: segmentleri paralel ceker, birlestirir, atomik tasir.
async fn run_hls(state: Arc<AppState>, id: String, cancel: Arc<CancelToken>, generation: u64) {
    let Some(mut local) = state.item(&id) else {
        return;
    };
    if local.status != Status::Downloading {
        return;
    }
    let parts_dir = state.parts_dir(&id);
    let _ = tokio::fs::create_dir_all(&parts_dir).await;

    if !state.update_item_if_current(&id, generation, |item| {
        item.status = Status::Downloading;
        item.retry = None;
    }) {
        return;
    }
    state.persist();
    state.emit_downloads();

    // İlerleme bildirimi: tamamlanan segment sayısı → yüzde, bayt → hız.
    let progress_state = state.clone();
    let progress_id = id.clone();
    let on_progress = move |done: usize, total: usize, bytes: u64| {
        let ratio = if total == 0 {
            0.0
        } else {
            done as f64 / total as f64
        };
        progress_state.update_item_if_current(&progress_id, generation, |item| {
            item.progress = Some(ratio.min(1.0));
            item.downloaded_bytes = bytes;
            item.retry = None;
        });
        progress_state.emit_downloads();
    };

    let extra_vec = extra_headers_vec(&local.extra_headers);
    let limiter = worker_limiter(&state, &local);
    let client = match client_for_download(&state, local.proxy_url.as_deref()) {
        Ok(client) => client,
        Err(message) => {
            fail_worker(&state, &id, &message, generation);
            return;
        }
    };
    // Kayıt anında saklanan `format` (varyant adresi) resume'da da aynı
    // varyantı sürdürür; geçersizse motor master'dan otomatik seçer.
    let start_url = crate::engine::hls::chosen_start_url(&local.url, local.format.as_deref());
    let result = crate::engine::hls::download_playlist(
        &client,
        &start_url,
        http::RequestHeaders::with_extra(
            local.referer.as_deref(),
            local.cookie.as_deref(),
            extra_vec.as_deref(),
        ),
        &parts_dir,
        &cancel,
        &limiter,
        on_progress,
    )
    .await;

    // Bayat işçi (yerine yenisi başlamış) parçalara da kayda da dokunmaz.
    if !state.is_current_gen(&id, generation) {
        return;
    }

    match result {
        Ok(total_written) => {
            let source = parts_dir.join("hls.part");
            // Kaynak parca kimliğe ozgu klasorde; hedef adi yayinlama
            // aninda atomik sahiplenilir (ayni adli iki bitis ezilmez).
            match util::publish_unique_file(&local.dir, &local.filename, &source) {
                Ok(target) => {
                    http::remove_dir(&parts_dir).await;
                    let filename = target
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&local.filename)
                        .to_string();
                    local.filename = filename;
                    local.status = Status::Completed;
                    local.downloaded_bytes = total_written;
                    local.total_bytes = Some(total_written);
                    local.progress = Some(1.0);
                    local.speed_bps = 0;
                    local.error = None;
                    local.finished_at = Some(now_ts());
                    local.file_path = Some(target);
                    if !state.update_item_if_current(&id, generation, |item| *item = local.clone())
                    {
                        return;
                    }
                    state.persist();
                    state.emit_downloads();
                    state.notice(format!("Tamamlandı: {}", local.filename), "success");
                    state.notify("İndirme tamamlandı", &notify_body(&local.filename, None));
                }
                Err(err) => {
                    fail_worker(&state, &id, &format!("dosya taşınamadı: {err}"), generation);
                }
            }
        }
        Err(crate::engine::hls::HlsError::Cancelled) => {
            // Duraklatma: segmentler diskte kalır, devam eder.
            let mut store = state.store.lock().unwrap();
            if let Some(item) = store.find_mut(&id) {
                if item.status == Status::Downloading {
                    item.status = Status::Paused;
                }
                item.speed_bps = 0;
            }
            state.bump_snapshot();
            let _ = store.save();
            drop(store);
            state.emit_downloads();
        }
        Err(err) => {
            if cancel.is_cancelled() {
                return;
            }
            fail_worker(&state, &id, &err.to_string(), generation);
        }
    }
}

/// DASH indirmesini yurutur: manifesti cozer, en iyi video (+ varsa ses) akisini indirir.
async fn run_dash(state: Arc<AppState>, id: String, cancel: Arc<CancelToken>, generation: u64) {
    let Some(mut local) = state.item(&id) else {
        return;
    };
    if local.status != Status::Downloading {
        return;
    }
    let dir = local.dir.clone();
    // Hedef adi burada **secilmez**: uzanti da benzersiz ad da motorun
    // yayinlama aninda atomik sahiplenmesiyle belirlenir. Burada yalniz
    // kok ad cikarilir; ayni adli iki indirme ayni koke dusse bile
    // kimlikli gecici adlar ve yayindaki sahiplenme cakismayi onler.
    // Dosya adi kokü: `film.mp4` → `film` (`download` uzantiyi kendisi ekler).
    let stem = local
        .filename
        .rsplit_once('.')
        .map(|(stem, _)| stem.to_string())
        .unwrap_or_else(|| local.filename.clone());

    if !state.update_item_if_current(&id, generation, |item| {
        item.status = Status::Downloading;
        item.retry = None;
    }) {
        return;
    }
    state.persist();
    state.emit_downloads();

    let progress_state = state.clone();
    let progress_id = id.clone();
    let on_progress = move |done: usize, total: usize, bytes: u64| {
        let ratio = if total == 0 {
            0.0
        } else {
            (done as f64 / total as f64).min(1.0)
        };
        progress_state.update_item_if_current(&progress_id, generation, |item| {
            item.progress = Some(ratio);
            item.downloaded_bytes = bytes;
        });
        progress_state.emit_downloads();
    };

    let extra_vec = extra_headers_vec(&local.extra_headers);
    let limiter = worker_limiter(&state, &local);
    let client = match client_for_download(&state, local.proxy_url.as_deref()) {
        Ok(client) => client,
        Err(message) => {
            fail_worker(&state, &id, &message, generation);
            return;
        }
    };
    // Kayıt anında saklanan `format` (`dash:...` seçimi) resume'da da aynı
    // temsille sürer; bozuksa/uyumsuzsa motor otomatik seçime düşer.
    let result = crate::engine::dash::download(
        &client,
        &local.url,
        http::RequestHeaders::with_extra(
            local.referer.as_deref(),
            local.cookie.as_deref(),
            extra_vec.as_deref(),
        ),
        &dir,
        &stem,
        &id,
        local.format.as_deref(),
        &cancel,
        &limiter,
        on_progress,
    )
    .await;

    if !state.is_current_gen(&id, generation) {
        return;
    }

    match result {
        Ok(output) => {
            let total = output.video_bytes + output.audio_bytes;
            local.status = Status::Completed;
            local.downloaded_bytes = total;
            local.total_bytes = Some(total);
            local.progress = Some(1.0);
            local.speed_bps = 0;
            local.error = None;
            local.finished_at = Some(now_ts());
            local.file_path = output.video.clone().or(output.audio.clone());
            if let Some(video) = &output.video {
                if let Some(name) = video.file_name().and_then(|n| n.to_str()) {
                    local.filename = name.to_string();
                }
            }
            // Ses ayri akistaysa kullaniciya acikca soyle: birlestirme disarida.
            if output.audio.is_some() {
                let audio_name = output
                    .audio
                    .as_ref()
                    .and_then(|path| path.file_name().and_then(|n| n.to_str()))
                    .unwrap_or("ses");
                local.error = None;
                state.notice(
                    format!(
                        "Ses ayrı indirildi ({audio_name}). Tek dosya için ffmpeg ile birleştir: \
                         ffmpeg -i video.mp4 -i ses.m4a -c copy çıktı.mp4"
                    ),
                    "info",
                );
            }
            if !state.update_item_if_current(&id, generation, |item| *item = local.clone()) {
                return;
            }
            state.persist();
            state.emit_downloads();
            state.notice(format!("Tamamlandı: {}", local.filename), "success");
            state.notify("İndirme tamamlandı", &notify_body(&local.filename, None));
        }
        Err(crate::engine::dash::DashError::Cancelled) => {
            // Duraklatma: indirilen gecici dosya korunmaz (segmentler sirali
            // yazildigi icin yarim dosya anlamli degil); bastan denenir.
            // Gecici dosyanin kimligi motora ozgu; temizligi de orada
            // yapilir (eski `{stem}.part` adini silmek baska indirmenin
            // dosyasini goturebilirdi).
            let mut store = state.store.lock().unwrap();
            if let Some(item) = store.find_mut(&id) {
                if item.status == Status::Downloading {
                    item.status = Status::Paused;
                }
                item.speed_bps = 0;
            }
            state.bump_snapshot();
            let _ = store.save();
            drop(store);
            state.emit_downloads();
        }
        Err(err) => {
            if cancel.is_cancelled() {
                return;
            }
            fail_worker(&state, &id, &err.to_string(), generation);
        }
    }
}

fn fail_worker(state: &Arc<AppState>, id: &str, message: &str, generation: u64) {
    // Bayat nesil: kaydi ezme, bildirim de atma.
    if !state.update_item_if_current(id, generation, |item| {
        item.status = Status::Failed;
        item.speed_bps = 0;
        item.error = Some(message.to_string());
        item.finished_at = Some(now_ts());
    }) {
        return;
    }
    if let Some(item) = state.item(id) {
        state.notify(
            "İndirme başarısız",
            &notify_body(&item.filename, item.error.as_deref()),
        );
    }
    state.persist();
    state.emit_downloads();
}

async fn finish_completed(
    state: &Arc<AppState>,
    id: &str,
    parts_dir: &Path,
    segments: &[crate::model::Segment],
    empty: bool,
    generation: u64,
) {
    if !state.is_current_gen(id, generation) {
        return;
    }
    let Some(mut item) = state.item(id) else {
        return;
    };

    // Segment kayitlari ticker'in son turundan bayat olabilir; gercek boyut
    // diskten okunur. Eksik parca varsa "tamamlandi" demek veri kaybidir.
    // Karsilastirma saf `verify_parts`'ta (birim testli).
    let mut total_written = 0u64;
    if !empty {
        let mut observed: Vec<(usize, u64)> = Vec::with_capacity(segments.len());
        for seg in segments {
            let part = parts_dir.join(format!("{}.part", seg.index));
            let size = tokio::fs::metadata(&part)
                .await
                .map(|m| m.len())
                .unwrap_or(0);
            observed.push((seg.index, size));
        }
        let (seen, problem) = crate::model::verify_parts(&observed, segments);
        total_written = seen;
        if let Some(problem) = problem {
            // Parcalar silinmez: kullanici "yeniden dene" ile devam edebilir.
            state.update_item_if_current(id, generation, |d| {
                d.status = Status::Failed;
                d.speed_bps = 0;
                d.error = Some(problem);
                d.finished_at = Some(now_ts());
            });
            if let Some(item) = state.item(id) {
                state.notify(
                    "İndirme başarısız",
                    &notify_body(&item.filename, item.error.as_deref()),
                );
            }
            state.persist();
            state.emit_downloads();
            return;
        }
    }

    let target = if empty {
        // Bos dosya da atomik sahiplenmeyle: yer tutucu zaten hedeftir.
        match util::claim_unique_file(&item.dir, &item.filename) {
            Ok(target) => target,
            Err(err) => {
                state.update_item_if_current(id, generation, |d| {
                    d.status = Status::Failed;
                    d.error = Some(format!("birlestirme basarisiz: {err}"));
                    d.finished_at = Some(now_ts());
                });
                state.persist();
                state.emit_downloads();
                return;
            }
        }
    } else {
        // Hedef adi birlestirme aninda, kimlikli gecici dosyayla atomik
        // sahiplenilir; ayni adli baska indirme ezilmez.
        match http::concat_parts_owned(parts_dir, segments, &item.dir, &item.filename, id).await {
            Ok(candidate) => candidate,
            Err(err) => {
                state.update_item_if_current(id, generation, |d| {
                    d.status = Status::Failed;
                    d.error = Some(format!("birlestirme basarisiz: {err}"));
                    d.finished_at = Some(now_ts());
                });
                if let Some(item) = state.item(id) {
                    state.notify(
                        "İndirme başarısız",
                        &notify_body(&item.filename, item.error.as_deref()),
                    );
                }
                state.persist();
                state.emit_downloads();
                return;
            }
        }
    };

    // Birlestirme sirasinda nesil bayatadiysa parcalara dokunma: yeni
    // isci ayni klasorden devam ediyor olabilir.
    if !state.is_current_gen(id, generation) {
        return;
    }
    http::remove_dir(parts_dir).await;
    let filename = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&item.filename)
        .to_string();
    item.filename = filename;
    item.status = Status::Completed;
    item.downloaded_bytes = if empty { 0 } else { total_written };
    if item.total_bytes.is_none() && !empty {
        item.total_bytes = Some(total_written);
    }
    item.progress = Some(1.0);
    item.speed_bps = 0;
    item.error = None;
    item.finished_at = Some(now_ts());
    item.file_path = Some(target);

    if !state.update_item_if_current(id, generation, |d| *d = item.clone()) {
        return;
    }
    state.persist();
    state.emit_downloads();
    state.notice(format!("Tamamlandi: {}", item.filename), "success");
    state.notify("İndirme tamamlandı", &notify_body(&item.filename, None));
}

/// Windows toast'lari paketsiz (unpackaged) Win32 uygulamalarinda yalniz
/// `HKCU\Software\Classes\AppUserModelId\<AUMID>` kaydi varsa gosterilir;
/// kayit yoksa Windows bildirimi sessizce duser (Tauri NSIS paketi bunu yazmaz).
#[cfg(windows)]
pub fn ensure_app_id_registered(app_id: &str, display_name: &str) -> Result<(), String> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let path = format!("Software\\Classes\\AppUserModelId\\{app_id}");
    let (key, _) = hkcu
        .create_subkey(&path)
        .map_err(|e| format!("bildirim kimliği yazılamadı: {e}"))?;
    key.set_value("DisplayName", &display_name)
        .map_err(|e| format!("bildirim adı yazılamadı: {e}"))?;
    // Simge: calisan exe (yoksa Windows varsayilani kullanir).
    if let Ok(exe) = std::env::current_exe() {
        let _ = key.set_value("IconUri", &exe.display().to_string());
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn ensure_app_id_registered(_app_id: &str, _display_name: &str) -> Result<(), String> {
    Ok(())
}

/// Bildirim gövdesi: uzun dosya adı/hata metni kesilir (toast alanı kısa).
pub fn notify_body(filename: &str, error: Option<&str>) -> String {
    let name: String = filename.trim().chars().take(80).collect();
    match error {
        None => format!("{name} indirildi"),
        Some(err) => {
            let detail: String = err.trim().chars().take(140).collect();
            if detail.is_empty() {
                format!("{name} indirilemedi")
            } else {
                format!("{name}: {detail}")
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Komutlarin kullandigi islemler
// ---------------------------------------------------------------------------

pub async fn add(
    state: &Arc<AppState>,
    url: &str,
    options: AddOptions,
) -> Result<Download, String> {
    validate_add_options(&options)?;
    let url = url.trim();
    if url.is_empty() {
        return Err("Bos URL".into());
    }
    let settings = state.settings();
    if crate::extract::is_torrent_source(url) {
        return add_torrent(state, url, &options, &settings).await;
    }
    let parsed = url::Url::parse(url).map_err(|_| "Gecersiz URL".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Yalnizca http/https ve torrent baglantilari destekleniyor".into());
    }

    let dir = options
        .dir
        .clone()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or_else(|| {
            if settings.download_dir.as_os_str().is_empty() {
                default_download_dir()
            } else {
                settings.download_dir.clone()
            }
        });
    std::fs::create_dir_all(&dir).map_err(|e| format!("Klasor olusturulamadi: {e}"))?;

    // Format secildiyse medya yolu zorunlu (yt-dlp format kimligi).
    // Torrent ve bilinen medya siteleri extract::kind_for_source'dan gelir.
    let hinted = crate::extract::kind_for_source(url, options.media);
    // Doğrudan HLS playlist'i ve format seçilmemişse yt-dlp'ye gerek yok:
    // segmentleri kendimiz indirip birleştiririz. Bu kontrol medya tahmininden
    // **önce** gelir; yoksa `.m3u8` yt-dlp'ye gidip boş dosya hatası verir.
    let extra_vec = extra_headers_vec(&options.headers);
    let headers = http::RequestHeaders::with_extra(
        options.referer.as_deref(),
        options.cookie.as_deref(),
        extra_vec.as_deref(),
    );
    // Probe da indirme başına proxy override'ını kullanır (worker ile aynı
    // seçim); override yoksa paylaşılan küresel istemci.
    let probe_client = client_for_download(state, options.proxy_url.as_deref())?;
    // Format bir varyant adresi ise HLS motoru yine bizimkidir: motor
    // başlangıç adresini `chosen_start_url` ile seçer. yt-dlp kimliği
    // taşıyan format ise eski davranışla medya yoluna gider.
    let use_hls = options.media != Some(true)
        && crate::extract::is_hls(url)
        && (options.format.is_none()
            || options
                .format
                .as_deref()
                .is_some_and(crate::engine::hls::is_variant_url));
    // `dash:` şemalı format da yerel DASH motorunundur (HLS varyant
    // adresiyle aynı desen): seçim kayıt anında saklanır, motor uygular.
    // Bozuk `dash:` değeri de bu kola gider — motor otomatik seçime düşer.
    // yt-dlp kimliği taşıyan format ise eski davranışla medya yoluna gider.
    let use_dash = !use_hls
        && options.media != Some(true)
        && (options.format.is_none()
            || options
                .format
                .as_deref()
                .is_some_and(crate::dash::is_dash_format))
        && crate::extract::is_dash(url);
    let wants_media = !use_hls && !use_dash && (hinted == Kind::Media || options.format.is_some());
    let ytdlp_path = crate::ytdlp::resolve(&state.app, &settings.ytdlp_path);
    if wants_media && ytdlp_path.is_none() && options.format.is_some() {
        return Err("Bu format yt-dlp gerektiriyor. Ayarlardan yt-dlp.exe yolunu gösterin.".into());
    }
    let use_media = wants_media && ytdlp_path.is_some();

    let (filename, total_bytes, resumable, mime, kind, etag) = if use_hls {
        // Seçili varyant varsa probe da ondan başlar (uzantı ona göre).
        let start_url = crate::engine::hls::chosen_start_url(url, options.format.as_deref());
        let probe = crate::engine::hls::probe_playlist(&probe_client, &start_url, headers).await?;
        // Canlı akış desteklenir: indirme, ENDLIST görülene (ya da kullanıcı
        // iptal edene) kadar playlist'i yoklayıp yeni segmentleri ekler.
        let base = options
            .filename
            .clone()
            .or_else(|| util::filename_from_url(url))
            .unwrap_or_else(|| "video.m3u8".into());
        // `.m3u8` → `.ts`/`.mp4`: birleşmiş dosya oynatılabilir olsun.
        let stem = base
            .rsplit_once('.')
            .map(|(stem, _)| stem.to_string())
            .unwrap_or(base);
        (
            format!("{stem}.{}", probe.ext),
            None,
            true,
            Some(if probe.ext == "mp4" {
                "video/mp4".to_string()
            } else {
                "video/mp2t".to_string()
            }),
            Kind::Hls,
            None,
        )
    } else if use_dash {
        let _probe = crate::engine::dash::probe(&probe_client, url, headers).await?;
        let base = options
            .filename
            .clone()
            .or_else(|| util::filename_from_url(url))
            .unwrap_or_else(|| "video.mpd".into());
        let stem = base
            .rsplit_once('.')
            .map(|(stem, _)| stem.to_string())
            .unwrap_or(base);
        (
            // Ses ayrı akıştaysa `download` ikinci bir `.ses.m4a` dosyası üretir;
            // ana dosya adı videoyu temsil eder.
            format!("{stem}.mp4"),
            None,
            true,
            Some("video/mp4".to_string()),
            Kind::Dash,
            None,
        )
    } else if use_media {
        let guessed = options
            .filename
            .clone()
            .or_else(|| util::filename_from_url(url))
            .unwrap_or_else(|| "medya".into());
        (
            guessed,
            None,
            true,
            Some("media".to_string()),
            Kind::Media,
            None,
        )
    } else {
        let probe = http::probe_with(
            &probe_client,
            url,
            http::RequestHeaders::with_extra(
                options.referer.as_deref(),
                options.cookie.as_deref(),
                extra_vec.as_deref(),
            ),
        )
        .await?;
        let filename = options
            .filename
            .clone()
            .or(probe.filename)
            .or_else(|| util::filename_from_url(url))
            .unwrap_or_else(|| "download".into());
        let mime = probe
            .mime
            .clone()
            .unwrap_or_else(|| util::mime_from_filename(&filename).to_string());
        (
            filename,
            probe.total,
            probe.resumable,
            Some(mime),
            Kind::Http,
            // Yalnız güçlü ETag saklanır (zayıf/zayıf biçimli probe'da None).
            probe.etag,
        )
    };

    let filename = util::sanitize_filename(&filename);
    let target = util::unique_path(&dir, &filename);
    let filename = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&filename)
        .to_string();

    // İndirme başına bağlantı override'ı kayıt anında yazılır.
    let connections = match options.connections {
        Some(override_connections) => override_connections,
        None => {
            if kind == Kind::Http {
                settings.connections
            } else if kind == Kind::Hls {
                crate::engine::hls::SEGMENT_CONCURRENCY
            } else {
                1
            }
        }
    };
    let item = Download {
        id: uuid::Uuid::new_v4().to_string(),
        url: url.to_string(),
        filename,
        dir,
        kind,
        status: if options.start_paused {
            Status::Paused
        } else {
            Status::Queued
        },
        total_bytes,
        downloaded_bytes: 0,
        segments: Vec::new(),
        resumable,
        speed_bps: 0,
        progress: Some(0.0),
        error: None,
        created_at: now_ts(),
        finished_at: None,
        connections,
        referer: options.referer.clone().or_else(|| Some(url.to_string())),
        cookie: options.cookie.clone(),
        mime,
        file_path: None,
        format: options.format.clone(),
        swarm: None,
        source: None,
        torrent_files: None,
        retry: None,
        speed_limit_kbps: options.speed_limit_kbps,
        not_before: options.not_before.clone().filter(|v| !v.trim().is_empty()),
        extra_headers: options.headers.clone(),
        proxy_url: options.proxy_url.clone(),
        etag,
    };

    {
        let mut store = state.store.lock().unwrap();
        store.items.insert(0, item.clone());
        state.bump_snapshot();
        // Kritik kayıt (A7): yazılamazsa kaydı geri al — işçi hiç başlamadan
        // hata kullanıcıya döner, listede hayalet kayıt kalmaz.
        if let Err(err) = save_critical(&store) {
            store.items.retain(|d| d.id != item.id);
            state.bump_snapshot();
            if let Err(rb) = save_critical(&store) {
                eprintln!("[hydra] ekleme geri alması da yazılamadı: {rb}");
            }
            return Err(err);
        }
    }
    state.emit_downloads();
    // startPaused kaydı Paused: schedule yalnız Queued terfi ettirir.
    // notBefore gelecekteyse take_queued atlar; kayıt Queued kalır.
    schedule(state);
    Ok(item.sanitized_for_api())
}

/// Kayit aninda alt klasoru **olusturarak** ayirir (yaris yok).
///
/// Klasor yolu `Download.dir` olarak **kalici** yazilir ve resume'da bir daha
/// hesaplanmaz: yukseltmeden sonra yarim torrent baska (bos) klasore bakarsa
/// hash kontrolu bir sey bulamaz ve bastan indirirdi.
///
/// Yol hesaplamakla kalinmaz, klasor burada olusturulur: ayni adli iki torrent
/// arka arkaya eklendiginde ikisi de ayni (henuz var olmayan) yolu secip tek
/// klasoru paylasabilirdi. Olusturma ile secim tek adimda yapilir.
pub fn claim_torrent_dir(parent: &Path, name: Option<&str>, id: &str) -> std::io::Result<PathBuf> {
    match name {
        Some(name) => util::create_unique_folder(parent, name),
        None => {
            let dir = parent.join(id);
            std::fs::create_dir_all(&dir)?;
            Ok(dir)
        }
    }
}

/// Yerel `.torrent` yoluysa baytlari okur (boyut sinirli); degilse `None`.
///
/// Ad bencode `info.name`'den gelsin diye: magnet `dn=` yoksa kayit id'sine
/// duserdik. Ag turu yok, yalniz disk.
async fn local_torrent_bytes(source: &str) -> Option<Vec<u8>> {
    let source = source.trim();
    if source.starts_with("magnet:")
        || source.starts_with("http://")
        || source.starts_with("https://")
        || crate::torrent::is_info_hash(source)
    {
        return None;
    }
    let is_torrent = Path::new(source)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("torrent"));
    if !is_torrent {
        return None;
    }
    let meta = tokio::fs::metadata(source).await.ok()?;
    if !meta.is_file() || meta.len() > crate::torrent::MAX_LOCAL_TORRENT {
        return None;
    }
    tokio::fs::read(source).await.ok()
}

/// Kaynak icin klasor adi: yerel `.torrent` baytindan, magnet `dn=`'den ya da
/// URL ipucundan. Hicbiri yoksa `None` (cagiran kayit id'sine duser).
async fn torrent_folder_name_for(source: &str) -> Option<String> {
    match local_torrent_bytes(source).await {
        Some(bytes) => crate::extract::torrent_folder_name(source, Some(&bytes)),
        None => crate::extract::torrent_folder_name(source, None),
    }
}

/// `delete_file` isteginde diskte bizim olan yollari siler.
///
/// Once dosya yolu (`file_path` ya da `dir/filename`) denenir. Torrent'te
/// dosyalari motor siler; burada kalan kayitli yol (tek dosyalik torrent)
/// silinir ve ardindan **bos** alt klasor temizlenir. `remove_dir` asla
/// ozyinelemeli degil: icinde bir sey varsa hata doner ve yutulur, kullanici
/// verisi korunur.
///
/// `root` kullanicinin indirme kok klasorudur ve **asla** silinmez: bu
/// surumden onceki torrent kayitlarinin `dir`'i kokun kendisiydi; koruma
/// olmasaydi eski bir kaydi "dosyalariyla sil" bos bir indirme klasorunu
/// tumden kaldirirdi.
async fn delete_item_paths(item: &Download, root: &Path) {
    let path = item
        .file_path
        .clone()
        .unwrap_or_else(|| item.dir.join(&item.filename));
    let _ = tokio::fs::remove_file(path).await;
    if item.kind == Kind::Torrent && item.dir != root {
        let _ = tokio::fs::remove_dir(&item.dir).await;
    }
}

/// Torrent ekleme yolu: motor varsa dogrudan baslatir.
async fn add_torrent(
    state: &Arc<AppState>,
    source: &str,
    options: &AddOptions,
    settings: &Settings,
) -> Result<Download, String> {
    if !settings.torrent_enabled {
        return Err("Torrent motoru kapalı. Ayarlardan açabilirsiniz.".into());
    }
    let root = options
        .dir
        .clone()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or_else(|| settings.download_dir.clone());
    std::fs::create_dir_all(&root).map_err(|e| format!("Klasor olusturulamadi: {e}"))?;

    // Her torrent kendi alt klasorunde yasar. Klasor burada, kayit aninda
    // sabitlenir; `resume_torrents` kayitli `dir`'i aynen kullanir.
    // `id` tek uretilir: klasor adi ile `Download.id` ayrismasin.
    let id = uuid::Uuid::new_v4().to_string();
    let folder = torrent_folder_name_for(source).await;
    // Klasoru burada, kayit aninda **olusturarak** ayir: ayni adli iki torrent
    // arka arkaya eklenirse biri `(2)` alsin, tek klasoru paylasmasin.
    let dir = claim_torrent_dir(&root, folder.as_deref(), &id)
        .map_err(|e| format!("Klasor olusturulamadi: {e}"))?;

    let filename = options
        .filename
        .clone()
        .or_else(|| crate::extract::torrent_name_hint(source))
        .unwrap_or_else(|| "torrent".into());
    // Torrent kuyruğa girmez: startPaused kaydı Paused bırakır, gelecekteki
    // notBefore ise motoru duraklatılmış (engine paused) ama kaydı Queued
    // başlatır — ticker zamanı gelince başlatır (bkz. promote_scheduled_torrents).
    // Açılışta resume_torrents Paused kaydını ve gelecekteki notBefore'u
    // yine start_paused ile yükler.
    let scheduled = !options.start_paused && not_before_in_future(options.not_before.as_deref());
    let start_paused = options.start_paused || scheduled;
    let item = Download {
        id,
        url: source.to_string(),
        filename: util::sanitize_filename(&filename),
        dir,
        kind: Kind::Torrent,
        status: if options.start_paused {
            Status::Paused
        } else if scheduled {
            Status::Queued
        } else {
            Status::Downloading
        },
        total_bytes: None,
        downloaded_bytes: 0,
        segments: Vec::new(),
        resumable: true,
        speed_bps: 0,
        progress: Some(0.0),
        error: None,
        created_at: now_ts(),
        finished_at: None,
        connections: options.connections.unwrap_or(0),
        referer: None,
        cookie: None,
        mime: Some("torrent".into()),
        file_path: None,
        format: None,
        swarm: Some(crate::model::Swarm::default()),
        source: Some(source.to_string()),
        // R2 seçim penceresi: metadata motora sorulmadan dosya listesi
        // bilinemez; istenen indeksler de şemada alan bulamaz (model'e
        // alan eklemek kapsam dışı). Bu yüzden ilk kritik kayıt
        // `torrent_files: None` yazar; seçim motor `add` başarısında
        // (torrent.rs) aynı kayıtla kalıcılaşır. Süreç bu aralıkta
        // çökerse açılışta seçim "hepsi"ne döner — pencere bilinçli
        // kabul edilir, kapatmak için indekslerin de diske yazılması
        // gerekir (şema değişimi + migrasyon).
        torrent_files: None,
        retry: None,
        speed_limit_kbps: options.speed_limit_kbps,
        not_before: options.not_before.clone().filter(|v| !v.trim().is_empty()),
        extra_headers: options.headers.clone(),
        proxy_url: options.proxy_url.clone(),
        etag: None,
    };
    {
        let mut store = state.store.lock().unwrap();
        store.items.insert(0, item.clone());
        state.bump_snapshot();
        // Kritik kayıt (A7): yazılamazsa motor hiç başlamadan geri al.
        if let Err(err) = save_critical(&store) {
            store.items.retain(|d| d.id != item.id);
            state.bump_snapshot();
            if let Err(rb) = save_critical(&store) {
                eprintln!("[hydra] torrent ekleme geri alması da yazılamadı: {rb}");
            }
            return Err(err);
        }
    }

    if let Err(err) = state
        .torrent
        .add(
            state,
            &state.http(),
            TorrentJob {
                id: item.id.clone(),
                source,
                dir: item.dir.clone(),
                name: Some(item.filename.clone()),
                start_paused,
                // Kayıt durumu motorun paused bayrağından bağımsız yazılır:
                // zamanlanmış kayıt Queued kalır (ticker başlatır), kullanıcı
                // startPaused'ı Paused, normal ekleme Downloading.
                record_status: item.status,
                files: options.files.clone(),
            },
        )
        .await
    {
        // Aynı torrent ikinci kez eklenirse hiç kayıt bırakma: hata mesajı
        // kullanıcıya toast olarak gider, listede hayalet Failed kalmasın.
        if err == crate::torrent::DUPLICATE_TORRENT_MESSAGE {
            {
                let mut store = state.store.lock().unwrap();
                store.items.retain(|d| d.id != item.id);
                state.bump_snapshot();
                // Hata yolunda en-iyi-çaba: asıl hata (yinelenen torrent)
                // zaten kullanıcıya dönüyor; kayıt geri alma denemesi kalır.
                let _ = store.save();
            }
            state.emit_downloads();
            return Err(err);
        }
        state.update_item(&item.id, |d| {
            d.status = Status::Failed;
            d.error = Some(err.clone());
            d.finished_at = Some(now_ts());
        });
        state.persist();
        state.emit_downloads();
        return Err(err);
    }
    // R2: ilk eklemede de yükleme sırasındaki kullanıcı iptal/duraklatması
    // ezilmesin — motor girişi güncel kayıtla hizalansın.
    align_torrent_after_load(state, &item.id, item.status).await;
    state.emit_downloads();
    let updated = state.item(&item.id).unwrap_or(item);
    Ok(updated.sanitized_for_api())
}

/// Kapanış işareti — **saf**, `AppState` yok.
///
/// Çalışan **HTTP/HLS/DASH** kayıtlarını `Queued`'ya çeker; `Paused` **yapmaz**.
/// Gerekçe: bu duraklatma bizim, kullanıcının değil. `Queued` işaretlenince
/// açılışta `resume_pending()` onları kendiliğinden yeniden başlatır (eskiden
/// `Paused` kalıp sonsuza dek duruyorlardı) ve başarısız kurulumda kuyruğu
/// yeniden açmak (`cancel_shutdown`) için özel "geri al" mantığı gerekmez.
///
/// Segmentler, `downloaded_bytes` ve parça dosyaları **olduğu gibi** kalır;
/// iptal yok, silme yok. Kullanıcının kendi `Paused` kayıtlarına dokunulmaz.
///
/// Torrent'ler dışarıda: motorun kendi `pause`'u gerekir (`pause_all_for_shutdown`).
/// Döndürdüğü id'ler, işçisi durdurulacak (cancel token) kayıtlardır.
pub fn pause_for_shutdown(store: &mut Store) -> Vec<String> {
    let targets: Vec<String> = store
        .items
        .iter()
        .filter(|d| d.kind != Kind::Torrent && d.status == Status::Downloading)
        .map(|d| d.id.clone())
        .collect();
    for id in &targets {
        if let Some(item) = store.find_mut(id) {
            item.status = Status::Queued;
            item.speed_bps = 0;
        }
    }
    targets
}

/// `cancel_shutdown` sonrası motordan yeniden başlatılacak torrent'ler — **saf**.
///
/// Yalnızca **bizim** kapanışta duraklattığımız id'ler (`paused_by_shutdown`)
/// ve hâlâ `Paused` olan torrent'ler döner. Kullanıcının kendi duraklattığı
/// torrent bu listede olmadığı için **asla** kendiliğinden başlamaz.
pub fn restore_after_cancel(store: &Store, paused_by_shutdown: &[String]) -> Vec<String> {
    paused_by_shutdown
        .iter()
        .filter(|id| {
            store
                .find(id)
                .map(|d| d.kind == Kind::Torrent && d.status == Status::Paused)
                .unwrap_or(false)
        })
        .cloned()
        .collect()
}

/// Duraklatmanın saf çekirdeği: kaydı `Paused` yapar, **parçalara dokunmaz**.
///
/// `pause` ile kapanış yolu aynı kuralı paylaşsın diye ayrı duruyor; saf
/// olduğu için `AppState` kurmadan test edilebiliyor.
fn pause_item(store: &mut Store, id: &str) -> Result<(), String> {
    let item = store.find_mut(id).ok_or("Indirme bulunamadi")?;
    match item.status {
        Status::Downloading | Status::Queued => {
            item.status = Status::Paused;
            item.speed_bps = 0;
        }
        other => return Err(format!("Bu durumda duraklatilamaz: {other:?}")),
    }
    Ok(())
}

/// Torrent pause planı — **saf** (Faz F3/R2 handlesız pause): motor
/// girişi yoksa (yükleme arkada hâlâ sürüyor) motor çağrısı hata verir;
/// onun yerine kayıt `Paused` işaretlenir ve yükleme bitince R2
/// hizalaması (`align_torrent_after_load`) Paused'ı motora da yansıtır.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TorrentPausePlan {
    PauseEngine,
    MarkPausedOnly,
}

fn torrent_pause_plan(has_handle: bool) -> TorrentPausePlan {
    if has_handle {
        TorrentPausePlan::PauseEngine
    } else {
        TorrentPausePlan::MarkPausedOnly
    }
}

pub async fn pause(state: &Arc<AppState>, id: &str) -> Result<(), String> {
    let kind = state.item(id).map(|d| d.kind).ok_or("Indirme bulunamadi")?;
    if kind == Kind::Torrent {
        let current = state.item(id).map(|d| d.status);
        if !matches!(current, Some(Status::Downloading) | Some(Status::Queued)) {
            return Err("Bu durumda duraklatılamaz".into());
        }
        match torrent_pause_plan(state.torrent.has_handle(id).await) {
            TorrentPausePlan::PauseEngine => {
                state.torrent.pause(state, id).await?;
            }
            TorrentPausePlan::MarkPausedOnly => {
                // Handlesız pause (F3/R2): hata döndürme, kaydı Paused
                // işaretle — arkada biten yükleme R2 hizalamasıyla
                // Paused'ı korur (iptal/duraklatma ezilmez).
                state.update_item(id, |item| {
                    item.status = Status::Paused;
                    item.speed_bps = 0;
                });
            }
        }
        let saved = state.persist_critical();
        state.emit_downloads();
        return saved;
    }
    let (token, saved) = {
        let mut store = state.store.lock().unwrap();
        pause_item(&mut store, id)?;
        state.bump_snapshot();
        // Kritik kayıt (A7): hata yüzeye taşınır ama işçi yine de durdurulur
        // (kullanıcının duraklatma isteği diskten bağımsız uygulanır).
        let saved = save_critical(&store);
        drop(store);
        (state.cancel_token(id), saved)
    };
    if let Some(token) = token {
        token.cancel();
    }
    state.emit_downloads();
    saved
}

/// Kapanışın **senkron** kısmı: kilidi kur, çalışan HTTP/HLS/DASH indirmelerini
/// `Queued` işaretle, işçilerini durdur, durumu kaydet.
///
/// Pencere kapanışı bunu doğrudan (senkron) çağırır — süreç kapanırken kaydın
/// bitmiş olması gerekir. Güncelleme yolu `pause_all_for_shutdown` üzerinden
/// **aynı** fonksiyonu kullanır, yani kayıt adımı atlanamaz.
///
/// Torrent'lere dokunmaz: motor yolunda kapanışı `pause_all_for_shutdown`
/// (güncelleme) veya `torrent.shutdown()` (süreç çıkışı) yapar.
pub fn pause_http_for_shutdown(state: &Arc<AppState>) {
    // 1) Önce kilitle. İşaretleme yuva boşaltacağı için `schedule()` kuyruğu
    //    terfi ettirmemeli; yoksa indirme başlar, kurulum onu keser.
    state.begin_shutdown();

    let released = {
        let mut store = state.store.lock().unwrap();
        let released = pause_for_shutdown(&mut store);
        state.bump_snapshot();
        if let Err(e) = store.save() {
            eprintln!("[hydra] durum kaydedilemedi: {e}");
        }
        released
    };
    // Kapanış garantisi (B2a): son sürümün yazılmasını bekle — süreç
    // çıkmadan önce kayıt diskte olmalı (önceki senkron save'in karşılığı).
    state.flush_persist();

    // 2) Çalışan işçileri durdur: kayıt `Queued` kalır (kullanıcı duraklatması
    //    değil), işçi sessizce döner (bkz. `run_http` iptal kontrolü) —
    //    parçalar diskte. Kilit açılınca veya açılışta kuyruk devam eder.
    for id in &released {
        if let Some(token) = state.cancel_token(id) {
            token.cancel();
        }
    }

    state.emit_downloads();
}

/// Güncelleme kurulumundan/kapanıştan önce: çalışan indirmeleri `Queued`
/// işaretle, durumu kaydet. **İptal değil** — parçalar ve baytlar korunur,
/// açılışta kaldığı yerden devam eder.
///
/// **Torrent motoru burada kapatılmaz.** Kurulum indirmesi başarısız olursa
/// `cancel_shutdown` kuyruğu ve torrent'leri geri açar; motorun kapanışı yalnız
/// süreç çıkışında (`lib.rs` → `WindowEvent::Destroyed`) yapılır.
pub async fn pause_all_for_shutdown(state: &Arc<AppState>) {
    pause_http_for_shutdown(state);

    let torrents: Vec<String> = {
        let store = state.store.lock().unwrap();
        store
            .items
            .iter()
            .filter(|d| d.kind == Kind::Torrent && d.status == Status::Downloading)
            .map(|d| d.id.clone())
            .collect()
    };
    for id in torrents {
        if let Err(err) = pause(state, &id).await {
            eprintln!("[hydra] kapanis oncesi torrent duraklatilamadi ({id}): {err}");
        } else {
            // Yalnizca gercekten duraklattiklarimiz: `cancel_shutdown` bunlari
            // geri baslatir.
            state.remember_shutdown_torrent(&id);
        }
    }

    state.persist();
    state.emit_downloads();
}

/// Kapanıştan vazgeç (kurulum indirmesi başarısız oldu / kullanıcı iptal etti).
///
/// Sıra: kilidi aç → kapanışın duraklattığı torrent'leri motordan geri başlat →
/// kuyruğu hareket ettir → kaydet + arayüze duyur. HTTP indirmeleri zaten
/// `Queued` işaretlendiği için `schedule` onları kendiliğinden başlatır;
/// kullanıcının kendi `Paused` kayıtlarına dokunulmaz.
pub async fn cancel_shutdown(state: &Arc<AppState>) {
    state.clear_shutdown();

    let tracked = state.take_shutdown_torrents();
    let resume_ids = {
        let store = state.store.lock().unwrap();
        restore_after_cancel(&store, &tracked)
    };
    for id in resume_ids {
        if let Err(err) = resume(state, &id).await {
            eprintln!("[hydra] kapanistan donuste torrent baslatilamadi ({id}): {err}");
        }
    }

    state.persist();
    state.emit_downloads();
    // En son: kuyruk terfi edebilsin (kilit artik acik).
    schedule(state);
}

pub async fn resume(state: &Arc<AppState>, id: &str) -> Result<(), String> {
    let kind = state.item(id).map(|d| d.kind).ok_or("Indirme bulunamadi")?;
    if kind == Kind::Torrent {
        let current = state.item(id).map(|d| d.status);
        if current == Some(Status::Completed) {
            return Err("Zaten tamamlanmış".into());
        }
        if current == Some(Status::Downloading) {
            return Ok(());
        }
        state.torrent.resume(state, id).await?;
        let saved = state.persist_critical();
        state.emit_downloads();
        return saved;
    }
    let saved = {
        let mut store = state.store.lock().unwrap();
        let item = store.find_mut(id).ok_or("Indirme bulunamadi")?;
        match item.status {
            Status::Paused | Status::Failed | Status::Cancelled | Status::Queued => {
                item.status = Status::Queued;
                item.error = None;
                item.finished_at = None;
                item.speed_bps = 0;
            }
            Status::Completed => return Err("Zaten tamamlanmis".into()),
            Status::Downloading => return Ok(()),
        }
        state.bump_snapshot();
        // Kritik kayıt (A7): yazılamazsa hata döner ve kuyruk ilerletilmez;
        // bellek durumu geri alınabilir bir sonraki ticker kaydıyla kalır.
        save_critical(&store)
    };
    saved?;
    state.emit_downloads();
    schedule(state);
    Ok(())
}

pub async fn cancel(state: &Arc<AppState>, id: &str) -> Result<(), String> {
    let kind = state.item(id).map(|d| d.kind).ok_or("Indirme bulunamadi")?;
    if kind == Kind::Torrent {
        let saved = {
            let mut store = state.store.lock().unwrap();
            let item = store.find_mut(id).ok_or("Indirme bulunamadi")?;
            if item.status == Status::Completed {
                return Err("Tamamlanmis indirme iptal edilemez".into());
            }
            item.status = Status::Cancelled;
            item.speed_bps = 0;
            item.finished_at = Some(now_ts());
            state.bump_snapshot();
            // Kritik kayıt (A7): hata saklanır, motor yine de kaldırılır.
            save_critical(&store)
        };
        state.torrent.remove(state, id, false).await;
        state.emit_downloads();
        return saved;
    }
    let (token, saved) = {
        let mut store = state.store.lock().unwrap();
        let item = store.find_mut(id).ok_or("Indirme bulunamadi")?;
        if item.status == Status::Completed {
            return Err("Tamamlanmis indirme iptal edilemez".into());
        }
        item.status = Status::Cancelled;
        item.speed_bps = 0;
        item.finished_at = Some(now_ts());
        state.bump_snapshot();
        // Kritik kayıt (A7): hata saklanır, işçi/parçalar yine de temizlenir.
        let saved = save_critical(&store);
        let token = state.cancel_token(id);
        (token, saved)
    };
    if let Some(token) = token {
        token.cancel();
    }
    let parts = state.parts_dir(id);
    http::remove_dir(&parts).await;
    state.emit_downloads();
    saved
}

pub async fn remove(state: &Arc<AppState>, id: &str, delete_file: bool) -> Result<(), String> {
    if state.torrent.has(id).await {
        state.torrent.remove(state, id, delete_file).await;
    }
    // Nesil kaydi da dusulur: kaldirilan indirmeyi bayat-hala-guncel
    // sayip sonra yazim deneyen isci olmasin (kayit zaten yok olur).
    state.worker_generations.lock().unwrap().remove(id);
    let handle = state.handles.lock().unwrap().remove(id);
    if let Some(handle) = handle {
        handle.cancel.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(5), handle.join).await;
    }
    let (item, saved) = {
        let mut store = state.store.lock().unwrap();
        let position = store.position(id).ok_or("Indirme bulunamadi")?;
        let item = store.items.remove(position);
        state.bump_snapshot();
        // Kritik kayıt (A7): hata saklanır; kayıt bellekten gittiği için
        // parça/dosya temizliği yine de yapılır, hata sonda yüzeye taşınır.
        let saved = save_critical(&store);
        (item, saved)
    };
    state.progress.lock().unwrap().remove(id);
    http::remove_dir(&state.parts_dir(id)).await;
    if delete_file {
        delete_item_paths(&item, &state.settings().download_dir).await;
    }
    // Telefondan yüklenen `.torrent` kopyası: kayıt gidince dosya da gitsin.
    // Aksi hâlde `torrents/` klasörü her silinen torrent için bir dosya biriktirir.
    remove_uploaded_torrent(state, &item).await;
    state.emit_downloads();
    saved
}

/// Yüklenen `.torrent` kopyasını siler — **yalnız** `torrents/` klasöründeyse.
///
/// Kullanıcının kendi `.torrent` dosyasını (başka bir klasörde) asla silmeyiz;
/// kaynak yolu uygulamanın kendi klasörüne ait değilse dokunmayız.
async fn remove_uploaded_torrent(state: &Arc<AppState>, item: &Download) {
    if item.kind != Kind::Torrent {
        return;
    }
    let Some(source) = item.source.as_deref() else {
        return;
    };
    let path = PathBuf::from(source);
    let root = state.torrents_root();
    // Klasör karşılaştırması: `canonicalize` ile sembolik bağlantı/`..` kaçışı elenir.
    let (Ok(file), Ok(root)) = (
        tokio::fs::canonicalize(&path).await,
        tokio::fs::canonicalize(&root).await,
    ) else {
        return;
    };
    if !file.starts_with(&root) || file.extension().and_then(|e| e.to_str()) != Some("torrent") {
        return;
    }
    let _ = tokio::fs::remove_file(&file).await;
}

/// Temizlenecek durumlar — **saf** seçim (toplu temizlik ile tekil silme
/// aynı prosedürü paylaşır, Faz A9; hangi durumların gideceği değişmedi).
fn is_finished(status: Status) -> bool {
    matches!(
        status,
        Status::Completed | Status::Failed | Status::Cancelled
    )
}

/// Bitmiş kayıtların id'leri (store sırasıyla) — **saf**.
fn finished_ids(store: &Store) -> Vec<String> {
    store
        .items
        .iter()
        .filter(|d| is_finished(d.status))
        .map(|d| d.id.clone())
        .collect()
}

/// Toplu temizlik (Faz A9): her kayıt tekil `remove` prosedüründen geçer —
/// işçi iptali, torrent motor kaydı kaldırma, parça dizini ve (istenirse)
/// dosya temizliği. Eskiden yalnız store'dan çıkarılıyordu; sahipsiz parça
/// dizinleri ve yaşayan torrent motor kayıtları kalabiliyordu.
///
/// Dönüş: ilk kayıt hatası (diğer kayıtlar yine de temizlenir).
pub async fn clear_finished(state: &Arc<AppState>, delete_file: bool) -> Result<(), String> {
    let ids = {
        let store = state.store.lock().unwrap();
        finished_ids(&store)
    };
    let mut first_err: Option<String> = None;
    for id in ids {
        // Seçim ile silme arasında kayıt dirilebilir (Failed → resume):
        // güncel durumu yeniden denetle, bitmemişse dokunma.
        let still_finished = state
            .item(&id)
            .map(|d| is_finished(d.status))
            .unwrap_or(false);
        if !still_finished {
            continue;
        }
        if let Err(err) = remove(state, &id, delete_file).await {
            if first_err.is_none() {
                first_err = Some(err);
            }
        }
    }
    state.emit_downloads();
    match first_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// Ayarı store'a uygulayıp kritik kayıtla kalıcılaştırır; yazma başarısızsa
/// bellek ayarını geri alır ve eski ayarı yeniden yazmayı dener (Faz A7).
/// Store kilidi altında çağrılır; `AppState` gerektirmediği için testte
/// yazılamaz dizin senaryosu doğrudan koşulabilir.
fn apply_settings_to_store(store: &mut Store, settings: Settings) -> Result<(), String> {
    let previous = store.settings.clone();
    store.settings = settings;
    if let Err(err) = save_critical(store) {
        store.settings = previous;
        if let Err(rb) = save_critical(store) {
            eprintln!("[hydra] ayar geri alması da yazılamadı: {rb}");
        }
        return Err(err);
    }
    Ok(())
}

/// Web token garantisi — **ortak katman** (R5): `save_settings` üzerinden
/// geçen **her** yol (masaüstü komutu, web `PUT`, içe aktarma) kapalı→açık
/// geçişinde boş token yerine güvenli anahtar üretir. Eskiden yalnız
/// `web.rs put_settings` çağırıyordu; token'sız yedek ortak yoldan
/// geri yüklenince web anahtarsız (auth atlanan) açılabiliyordu.
/// İdempotenttir: mevcut token ezilmez, açıkken boş bırakılana dokunulmaz.
fn apply_web_token_guarantee(previous: &Settings, next: &mut Settings) {
    crate::store::ensure_web_token_on_enable(previous, next);
}

pub fn save_settings(state: &Arc<AppState>, mut settings: Settings) -> Result<Settings, String> {
    settings.normalize();
    // R5: garanti burada, tek yerden (normalize sonrası token temizlenir).
    let previous = state.settings();
    apply_web_token_guarantee(&previous, &mut settings);
    if settings.download_dir.as_os_str().is_empty() {
        settings.download_dir = default_download_dir();
    }
    std::fs::create_dir_all(&settings.download_dir)
        .map_err(|e| format!("Klasor olusturulamadi: {e}"))?;
    {
        let mut store = state.store.lock().unwrap();
        // Kritik kayıt (A7): yazılamazsa bellek ayarını geri al (sunucu
        // yeniden başlatması hiç yapılmaz) ve eski ayarı yeniden yazmayı dene.
        // Ayar değişimi `Download[]` snapshot'ını değiştirmez: sürüm artmaz.
        apply_settings_to_store(&mut store, settings.clone())
            .map_err(|e| format!("Ayarlar kaydedilemedi: {e}"))?;
    }
    state.limiter.set_limit(settings.speed_limit_bytes());
    // Proxy degistiyse yeni indirmeler yeni istemciyi kullanir.
    state.rebuild_http();
    state.emit_downloads();
    schedule(state);
    Ok(settings)
}

/// Ayar değişiminde sunucuları yeniden başlatır (yakalama + web).
/// Yalnız değişen alanlar için yeniden başlatma yapılır.
pub async fn restart_for_settings(
    state: &Arc<AppState>,
    previous: &Settings,
    saved: &Settings,
) -> Result<(), String> {
    if previous.capture_enabled != saved.capture_enabled
        || previous.capture_port != saved.capture_port
    {
        crate::capture::restart(state, saved.capture_enabled, saved.capture_port).await?;
    }
    if crate::web::web_restart_needed(previous, saved) {
        crate::web::restart_web(state, saved).await?;
    }
    Ok(())
}

/// Ayarları geri alır (Faz A7): eski ayarı kaydeder ve sunucuları eski
/// değerlerle yeniden başlatmayı dener. Sunucu geri başlatması da
/// başarısızsa hata metnine eklenir (kayıt geri alınmış sayılmaz —
/// çağıran kullanıcıya her iki durumu da raporlar).
pub async fn rollback_settings(
    state: &Arc<AppState>,
    previous: &Settings,
) -> Result<Settings, String> {
    let current = state.settings();
    let restored = save_settings(state, previous.clone())?;
    restart_for_settings(state, &current, &restored).await?;
    Ok(restored)
}

/// Kayıt sonrası sunucu yeniden başlatma; başarısızsa eski ayarlara
/// geri alma deneyi (Faz A7: yarı uygulanmış ayar kalmasın).
async fn restart_or_rollback(
    state: &Arc<AppState>,
    previous: &Settings,
    saved: &Settings,
) -> Result<(), String> {
    if let Err(err) = restart_for_settings(state, previous, saved).await {
        return match rollback_settings(state, previous).await {
            Ok(_) => Err(format!(
                "Sunucu yeniden başlatılamadı; eski ayarlar geri yüklendi: {err}"
            )),
            Err(rb) => Err(format!(
                "Sunucu yeniden başlatılamadı ({err}); geri alma da başarısız: {rb}"
            )),
        };
    }
    Ok(())
}

/// Ayar uygulama akışı (Faz A7): doğrula/normalize → senkron kaydet →
/// sunucuları yeniden başlat; yeniden başlatma başarısızsa geri al.
pub async fn apply_settings(state: &Arc<AppState>, settings: Settings) -> Result<Settings, String> {
    let previous = state.settings();
    let saved = save_settings(state, settings)?;
    restart_or_rollback(state, &previous, &saved).await?;
    Ok(saved)
}

/// İçe aktarılan ayar paketini uygular: doğrula → kaydet → sunucuları gerekiyorsa
/// yeniden başlat. Masaüstü (Tauri komutu) ve telefon (HTTP) **aynı** yolu kullanır.
///
/// Dönüş: uygulanan ayarlar + değişen alanlar + uyarılar. Hata olursa ayarlar
/// **değiştirilmez** (`apply_import` ve `verify_download_dir` önce çalışır).
pub async fn import_settings(
    state: &Arc<AppState>,
    payload: &serde_json::Value,
) -> Result<crate::store::ImportReport, String> {
    let previous = state.settings();
    let outcome = crate::store::apply_import(&previous, payload)?;
    let (settings, dir_warnings) = crate::store::verify_download_dir(&outcome.settings, &previous);

    let saved = save_settings(state, settings)?;

    let mut warnings = dir_warnings;
    warnings.extend(outcome.warnings);

    // Yeniden başlatma başarısızsa eski ayarlara geri al (Faz A7):
    // kayıt tek başına kalıcılaşıp sunucu eski ayarlarla koşmasın.
    restart_or_rollback(state, &previous, &saved).await?;

    Ok(crate::store::ImportReport {
        settings: saved,
        changed: outcome.changed,
        warnings,
    })
}

/// Uygulama acilisinda yarim kalanlari kuyruga al.
pub fn resume_pending(state: &Arc<AppState>) {
    if !state.settings().auto_resume {
        let mut store = state.store.lock().unwrap();
        for item in &mut store.items {
            if item.status == Status::Queued {
                item.status = Status::Paused;
            }
        }
        state.bump_snapshot();
        let _ = store.save();
        drop(store);
        state.emit_downloads();
        return;
    }
    schedule(state);
}

/// Acilista yarim kalan torrent'leri motors uz yeniden baglar.
///
/// Karar tek tablodan (`torrent_resume_action`) verilir ve her kayıt motoru
/// için **taze** okunur (kuyruk beklerken kullanıcı duraklatmış/iptal etmiş
/// olabilir). `torrent_enabled` kapalıyken hiçbiri yüklenmez ve kayıtlara
/// dokunulmaz. Kısmi dosya seçimi kayıtlı `torrent_files`'tan motora aynen
/// geçer (`torrent_saved_selection`); zamanlanmış kayıt `Queued` kalır,
/// motoru duraklatılmış yüklenir ve ticker zamanı gelince başlatır.
pub fn resume_torrents(state: &Arc<AppState>) {
    if !state.settings().torrent_enabled {
        return;
    }
    let pending: Vec<String> = {
        let store = state.store.lock().unwrap();
        store
            .items
            .iter()
            .filter(|d| d.kind == Kind::Torrent)
            .map(|d| d.id.clone())
            .collect()
    };
    if pending.is_empty() {
        return;
    }
    let state = state.clone();
    tauri::async_runtime::spawn(async move {
        for id in pending {
            let Some(fresh) = state.item(&id) else {
                continue;
            };
            let Some(source) = fresh.source.clone() else {
                continue;
            };
            // Faz F3/R2 seçim penceresi: yalnız dolu kayıtlı liste
            // "seçim biliniyor" sayılır (None/boş = yükleme hiç bitmemiş).
            let selection_known = fresh
                .torrent_files
                .as_deref()
                .map(|files| !files.is_empty())
                .unwrap_or(false);
            let action = torrent_resume_action(
                fresh.status,
                not_before_in_future(fresh.not_before.as_deref()),
                state.settings().torrent_enabled,
                selection_known,
            );
            if action == ResumeAction::Skip {
                continue;
            }
            let loaded_status = fresh.status;
            let record_status = torrent_record_status_after_load(action, loaded_status);
            let files = torrent_saved_selection(fresh.torrent_files.as_deref());
            let add_result = state
                .torrent
                .add(
                    &state,
                    &state.http(),
                    TorrentJob {
                        id: id.clone(),
                        source: &source,
                        dir: fresh.dir.clone(),
                        name: Some(fresh.filename.clone()),
                        start_paused: action != ResumeAction::LoadRunning,
                        record_status,
                        files,
                    },
                )
                .await;
            // R2 başarı yolu: yükleme sürerken kullanıcı iptal/duraklatma
            // yaptıysa motor girişini güncel kayıtla hizala (hata yolundaki
            // koruma aşağıda aynen durur).
            if add_result.is_ok() {
                align_torrent_after_load(&state, &id, record_status).await;
                continue;
            }
            if let Err(err) = add_result {
                // Yükleme sırasında kullanıcı kaydı değiştirdiyse (örn. iptal
                // ettiyse) onu ezme: yalnız hâlâ yüklendiği durumdaki kaydı
                // Failed işaretle.
                state.update_item(&id, |d| {
                    if d.status == loaded_status {
                        d.status = Status::Failed;
                        d.error = Some(format!("Torrent yeniden yüklenemedi: {err}"));
                    }
                });
            }
        }
        state.persist();
        state.emit_downloads();
    });
}

/// Zamanı gelen planlı torrent'leri başlatır.
///
/// Torrent'ler `take_queued`'ya girmez; `notBefore` ile eklenen torrent
/// kaydı `Queued` ve motoru duraklatılmış doğar. Ticker her turda zamanı
/// gelenleri tek tek `resume` eder (kullanıcının `Paused`'ına dokunmaz —
/// elle duraklatılan kayıt `Paused` olur, buraya girmez).
async fn promote_scheduled_torrents(state: &Arc<AppState>) {
    let due: Vec<String> = {
        let store = state.store.lock().unwrap();
        let now = now_ts();
        store
            .items
            .iter()
            .filter(|d| d.kind == Kind::Torrent && d.status == Status::Queued)
            .filter(|d| not_before_due(d.not_before.as_deref(), now))
            .map(|d| d.id.clone())
            .collect()
    };
    for id in due {
        let _ = resume(state, &id).await;
    }
}

pub fn start_ticker(state: &Arc<AppState>) {
    let weak = Arc::downgrade(state);
    tauri::async_runtime::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(400));
        let mut last: HashMap<String, (u64, Instant)> = HashMap::new();
        let mut last_save = Instant::now();
        loop {
            tick.tick().await;
            let Some(state) = weak.upgrade() else { break };
            let atoms = state.progress.lock().unwrap().clone();
            let mut active = false;
            {
                let mut store = state.store.lock().unwrap();
                let now = Instant::now();
                for item in &mut store.items {
                    if let Some(seg_atoms) = atoms.get(&item.id) {
                        let mut sum = 0u64;
                        for (i, seg) in item.segments.iter_mut().enumerate() {
                            if let Some(atom) = seg_atoms.get(i) {
                                let value = atom.load(Ordering::Relaxed);
                                seg.done =
                                    seg.total_len().map(|len| value.min(len)).unwrap_or(value);
                            }
                            sum = sum.saturating_add(seg.done);
                        }
                        item.downloaded_bytes = sum;
                    }
                    if item.status == Status::Downloading {
                        active = true;
                        match last.get(&item.id).copied() {
                            Some((prev_bytes, prev_at)) if now > prev_at => {
                                let dt = now.duration_since(prev_at).as_secs_f64();
                                let delta = item.downloaded_bytes.saturating_sub(prev_bytes);
                                let instant = (delta as f64 / dt) as u64;
                                item.speed_bps =
                                    (item.speed_bps as f64 * 0.55 + instant as f64 * 0.45) as u64;
                                last.insert(item.id.clone(), (item.downloaded_bytes, now));
                            }
                            Some(_) => {}
                            None => {
                                last.insert(item.id.clone(), (item.downloaded_bytes, now));
                                item.speed_bps = 0;
                            }
                        }
                    } else {
                        last.remove(&item.id);
                        item.speed_bps = 0;
                    }
                }
                if active {
                    // İlerleme/hız alanları her turda yazıldı: sürümü artır
                    // (boştayken artırma — önbellek boş turda da geçerli kalsın).
                    state.bump_snapshot();
                }
                if active && last_save.elapsed() >= Duration::from_secs(2) {
                    let _ = store.save();
                    last_save = Instant::now();
                }
            }
            // Torrent motoru kendi hiz/ilerleme verisini yazar (hiz hesabi orada).
            let torrent_active = state.torrent.refresh(&state).await;
            if active || torrent_active {
                state.emit_downloads();
            }
            // Tray tooltip: aktif indirme + toplam hiz (her turda guncel).
            // Paylaşılan snapshot: tooltip alanları (durum/hız) sanitize'den
            // etkilenmez; tam klon yerine önbellek paylaşılır.
            let tooltip = crate::tray::tooltip_from_state("Hydra DL", &state.snapshot_shared());
            crate::tray::update_tooltip(&state.app, &tooltip);
            schedule(&state);
            promote_scheduled_torrents(&state).await;
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Segment;

    fn sample(id: &str) -> Download {
        Download {
            id: id.into(),
            url: "https://example.com/f.bin".into(),
            filename: "f.bin".into(),
            dir: PathBuf::from("C:/ornek/indirilenler"),
            kind: Kind::Http,
            status: Status::Queued,
            total_bytes: Some(8192),
            downloaded_bytes: 0,
            segments: Vec::new(),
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

    /// Faz B2a: sürüm değişmedikçe aynı `Arc` (tek sanitize); değişince yeni
    /// `Arc` ve yeni içerik. Önbellekte de sanitize uygulanır.
    #[test]
    fn snapshot_onbellegi_surum_degisince_ve_sanitize_ile_uretilir() {
        use std::sync::atomic::AtomicUsize;
        let cache = SnapshotCache::new();
        let builds = AtomicUsize::new(0);
        let mut item = sample("a");
        item.cookie = Some("oturum=gizli".into());
        item.extra_headers = Some(BTreeMap::from([("X-Gizli".into(), "v".into())]));
        item.proxy_url = Some("http://127.0.0.1:8080".into());
        let build = |builds: &AtomicUsize, item: &Download| {
            builds.fetch_add(1, Ordering::SeqCst);
            crate::model::sanitized_list_for_api(std::slice::from_ref(item))
        };

        let first = cache.get_or_build(&|| build(&builds, &item));
        // Sanitize önbellek girdisinde de geçerli.
        assert!(first.items[0].cookie.is_none(), "cookie önbellekte de yok");
        assert!(first.items[0].extra_headers.is_none());
        assert!(first.items[0].proxy_url.is_none());
        assert_eq!(first.version, 0);
        // İkinci çağrı: aynı Arc, build tekrar koşmadı.
        let second = cache.get_or_build(&|| build(&builds, &item));
        assert!(Arc::ptr_eq(&first, &second), "surum ayniysa ayni Arc");
        assert_eq!(builds.load(Ordering::SeqCst), 1, "tek sanitize");
        // JSON da paylaşılır (aynı Arc<String>).
        assert!(Arc::ptr_eq(&first.json(), &first.json()));

        // Sürüm artışı: yeni Arc + yeni içerik.
        item.downloaded_bytes = 555;
        cache.bump();
        let third = cache.get_or_build(&|| build(&builds, &item));
        assert!(!Arc::ptr_eq(&first, &third), "surum degisince yeni Arc");
        assert_eq!(third.version, 1);
        assert_eq!(third.items[0].downloaded_bytes, 555);
        assert_eq!(builds.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn indirme_basina_secenkler_dogrulanir() {
        let base = AddOptions::default();
        assert!(validate_add_options(&base).is_ok(), "varsayilan gecerli");

        // Hız: sınırlar geçerli, üstü reddedilir.
        let mut o = AddOptions {
            speed_limit_kbps: Some(0),
            ..Default::default()
        };
        assert!(validate_add_options(&o).is_ok(), "0 = sinirsiz, gecerli");
        o.speed_limit_kbps = Some(10_000_000);
        assert!(validate_add_options(&o).is_ok(), "ust sinir gecerli");
        o.speed_limit_kbps = Some(10_000_001);
        assert!(
            validate_add_options(&o).is_err(),
            "ust sinir asimi reddedilir"
        );

        // Bağlantı: 1..=16.
        for (value, ok) in [(1usize, true), (16, true), (0, false), (17, false)] {
            let o = AddOptions {
                connections: Some(value),
                ..Default::default()
            };
            assert_eq!(validate_add_options(&o).is_ok(), ok, "connections={value}");
        }

        // Başlıklar: ad/değer kuralları + sayı sınırı.
        let iyi = |h: BTreeMap<String, String>| AddOptions {
            headers: Some(h),
            ..Default::default()
        };
        assert!(validate_add_options(&iyi(BTreeMap::from([(
            "User-Agent".into(),
            "Hydra".into()
        )])))
        .is_ok());
        for bozuk in [
            BTreeMap::from([("".to_string(), "v".to_string())]),
            BTreeMap::from([("Kotu Ad".to_string(), "v".to_string())]),
            BTreeMap::from([("X:Ad".to_string(), "v".to_string())]),
            BTreeMap::from([("X-Ad".to_string(), "a\r\nb".to_string())]),
            BTreeMap::from([("X-Ad".to_string(), "a\0b".to_string())]),
            BTreeMap::from([("X-Ad".to_string(), "x".repeat(8 * 1024 + 1))]),
        ] {
            assert!(
                validate_add_options(&iyi(bozuk)).is_err(),
                "bozuk baslik reddedilmeli"
            );
        }
        let cok: BTreeMap<String, String> = (0..33)
            .map(|i| (format!("X-{i}"), "v".to_string()))
            .collect();
        assert!(
            validate_add_options(&iyi(cok)).is_err(),
            "33 baslik reddedilir"
        );
        let tam: BTreeMap<String, String> = (0..32)
            .map(|i| (format!("X-{i}"), "v".to_string()))
            .collect();
        assert!(validate_add_options(&iyi(tam)).is_ok(), "32 baslik gecerli");

        // Proxy şeması: boş = bu indirmede yok (geçerli), tanınan şemalar geçerli.
        for (value, ok) in [
            ("".to_string(), true),
            ("http://127.0.0.1:8080".to_string(), true),
            ("socks5h://127.0.0.1:1080".to_string(), true),
            ("ftp://127.0.0.1:21".to_string(), false),
            ("127.0.0.1:8080".to_string(), false),
        ] {
            let o = AddOptions {
                proxy_url: Some(value.clone()),
                ..Default::default()
            };
            assert_eq!(validate_add_options(&o).is_ok(), ok, "proxy={value}");
        }

        // notBefore: RFC 3339 zorunlu.
        let o = AddOptions {
            not_before: Some("2026-12-14T02:00:00+03:00".into()),
            ..Default::default()
        };
        assert!(validate_add_options(&o).is_ok());
        for kotu in ["2026-13-01T00:00:00Z", "yarin", ""] {
            let o = AddOptions {
                not_before: Some(kotu.into()),
                ..Default::default()
            };
            assert!(
                validate_add_options(&o).is_err(),
                "notBefore={kotu} reddedilmeli"
            );
        }
    }

    /// Planlı torrent'in zamanı: geçmiş/erkeninden önce başlamamalı.
    #[test]
    fn not_before_due_zaman_hesabi() {
        // 2026-12-13T23:00:00Z = 2026-12-14T02:00:00+03:00 (ayni an).
        let due = "2026-12-14T02:00:00+03:00";
        let epoch = crate::model::parse_rfc3339_epoch(due).expect("gecerli RFC3339");
        assert!(not_before_due(Some(due), epoch), "tam zamanda baslamali");
        assert!(!not_before_due(Some(due), epoch - 1), "erken baslamamali");
        assert!(not_before_due(Some(due), epoch + 3600));
        assert!(
            !not_before_due(None, epoch),
            "notBefore yoksa due degil (Queued filtresi)"
        );
        assert!(!not_before_due(Some("bozuk"), epoch));
    }

    /// Faz A1 durum tablosu: tüm durum × notBefore × torrent_enabled
    /// kombinasyonları. İptal/tamamlanmış asla motora girmez, motor kapalıyken
    /// hiçbiri girmez, Paused/Failed trafik kapalı yüklenir, zamanlanmış
    /// kayıt zamanı gelene dek scheduled yüklenir.
    #[test]
    fn torrent_resume_tablosu_tum_kombinasyonlar() {
        use ResumeAction::*;
        let all = [
            Status::Queued,
            Status::Downloading,
            Status::Paused,
            Status::Completed,
            Status::Failed,
            Status::Cancelled,
        ];
        // Motor kapalıyken: durum ve notBefore ne olursa olsun hepsi Skip.
        for status in all {
            for future in [false, true] {
                assert_eq!(
                    torrent_resume_action(status, future, false, true),
                    Skip,
                    "motor kapaliyken {status:?} future={future}"
                );
            }
        }
        // Motor açıkken, notBefore gelecekte değil.
        for (status, expected) in [
            (Status::Queued, LoadRunning),
            (Status::Downloading, LoadRunning),
            (Status::Paused, LoadPaused),
            (Status::Completed, Skip),
            (Status::Failed, LoadPaused),
            (Status::Cancelled, Skip),
        ] {
            assert_eq!(
                torrent_resume_action(status, false, true, true),
                expected,
                "{status:?} future=false"
            );
        }
        // Motor açıkken, notBefore gelecekte.
        for (status, expected) in [
            (Status::Queued, LoadPausedScheduled),
            (Status::Downloading, LoadPausedScheduled),
            // Kullanıcı duraklatması baskın: gelecek notBefore onu scheduled yapmaz.
            (Status::Paused, LoadPaused),
            (Status::Completed, Skip),
            (Status::Failed, LoadPaused),
            (Status::Cancelled, Skip),
        ] {
            assert_eq!(
                torrent_resume_action(status, true, true, true),
                expected,
                "{status:?} future=true"
            );
        }
        // Faz F3/R2 seçim penceresi: Downloading + seçim bilinmiyor →
        // LoadPaused (tüm arşiv kendiliğinden başlamaz; kullanıcı gözden
        // geçirir). Seçim biliniyorsa ve diğer durumlarda tablo aynen.
        assert_eq!(
            torrent_resume_action(Status::Downloading, false, true, false),
            LoadPaused,
            "secimsiz Downloading guvenli varsayilana inmeli"
        );
        assert_eq!(
            torrent_resume_action(Status::Downloading, true, true, false),
            LoadPaused,
            "secimsiz Downloading zamanlanmis bile olsa acilmamali"
        );
        assert_eq!(
            torrent_resume_action(Status::Downloading, false, true, true),
            LoadRunning,
            "secim bilinen Downloading aynen surmeli"
        );
        for (status, future, expected) in [
            (Status::Queued, false, LoadRunning),
            (Status::Queued, true, LoadPausedScheduled),
            (Status::Paused, false, LoadPaused),
            (Status::Failed, false, LoadPaused),
            (Status::Completed, false, Skip),
            (Status::Cancelled, false, Skip),
        ] {
            assert_eq!(
                torrent_resume_action(status, future, true, false),
                expected,
                "secim penceresi yalniz Downloading'i etkiler: {status:?}"
            );
        }
    }

    /// Yükleme sonrası kayıt durumu (saf): zamanlanmış `Queued` kalır
    /// (ticker ancak öyle başlatır), motoru kapalı yüklenen `Failed`
    /// `Failed` kalır, kullanıcı `Paused`'ı `Paused` kalır.
    #[test]
    fn torrent_yukleme_sonrasi_kayit_durumu() {
        use ResumeAction::*;
        // Scheduled: motor paused ama kayıt Queued (A3 regresyonu).
        assert_eq!(
            torrent_record_status_after_load(LoadPausedScheduled, Status::Queued),
            Status::Queued
        );
        assert_eq!(
            torrent_record_status_after_load(LoadPausedScheduled, Status::Downloading),
            Status::Queued
        );
        // Zamanı gelmiş/geçersiz notBefore ile çalışanlar Downloading.
        assert_eq!(
            torrent_record_status_after_load(LoadRunning, Status::Queued),
            Status::Downloading
        );
        assert_eq!(
            torrent_record_status_after_load(LoadRunning, Status::Downloading),
            Status::Downloading
        );
        // Trafik kapalı yüklenenler: Paused korunur, Failed Failed kalır.
        assert_eq!(
            torrent_record_status_after_load(LoadPaused, Status::Paused),
            Status::Paused
        );
        assert_eq!(
            torrent_record_status_after_load(LoadPaused, Status::Failed),
            Status::Failed
        );
        // Skip kayda dokunmaz.
        for status in [Status::Completed, Status::Cancelled, Status::Paused] {
            assert_eq!(torrent_record_status_after_load(Skip, status), status);
        }
        // Tablo + kayıt kararı birlikte: scheduled kayıt LoadPausedScheduled
        // → Queued; yani ticker'ın `Queued && due` filtresi onu görebilir.
        let action = torrent_resume_action(Status::Queued, true, true, true);
        assert_eq!(action, LoadPausedScheduled);
        assert_eq!(
            torrent_record_status_after_load(action, Status::Queued),
            Status::Queued
        );
    }

    /// Kayıtlı seçimden motora giden indeksler (saf): hepsi → None, kısmi →
    /// dahil indeksler, liste yok/boş → None, hiçbiri dahil değilse savunmacı
    /// olarak en küçük dosya (açılışta tüm arşiv başlamasın diye).
    #[test]
    fn torrent_kayitli_secimden_indeksler() {
        let dosya = |index: usize, length: u64, included: bool| TorrentFile {
            index,
            path: format!("dosya-{index}"),
            length,
            included,
        };
        // Liste yok ve boş liste: seçim bilgisi yok, hepsi.
        assert_eq!(torrent_saved_selection(None), None);
        assert_eq!(torrent_saved_selection(Some(&[])), None);
        // Hepsi dahil (tek dosya dahil): None = hepsi.
        assert_eq!(torrent_saved_selection(Some(&[dosya(0, 10, true)])), None);
        assert_eq!(
            torrent_saved_selection(Some(&[dosya(0, 10, true), dosya(1, 20, true)])),
            None
        );
        // Kısmi seçim korunur (A1): yalnız dahil indeksler, sıralı.
        assert_eq!(
            torrent_saved_selection(Some(&[
                dosya(0, 10, false),
                dosya(1, 20, true),
                dosya(2, 30, false),
                dosya(3, 40, true),
            ])),
            Some(vec![1, 3])
        );
        // Hiçbiri dahil değilse: en küçük dosya (boyut, sonra indeks).
        assert_eq!(
            torrent_saved_selection(Some(&[
                dosya(0, 100, false),
                dosya(1, 10, false),
                dosya(2, 50, false),
            ])),
            Some(vec![1])
        );
        assert_eq!(
            torrent_saved_selection(Some(&[dosya(2, 10, false), dosya(1, 10, false)])),
            Some(vec![1]),
            "boyut esitse en kucuk indeks"
        );
    }

    /// R2: yükleme sırasında kullanıcı isteği (Cancelled/Paused/Completed)
    /// koşulsuz `record_status` yazımıyla ezilmez; motor hizalama kararı
    /// iptalde kaldırma, duraklatmada motoru durdurma verir.
    #[test]
    fn yukleme_sirasindaki_kullanici_istegi_ezilmez() {
        for intended in [
            Status::Downloading,
            Status::Queued,
            Status::Paused,
            Status::Failed,
        ] {
            assert_eq!(
                torrent_status_after_add(Status::Cancelled, intended),
                Status::Cancelled,
                "iptal {intended:?} amacini ezmeli"
            );
            assert_eq!(
                torrent_status_after_add(Status::Completed, intended),
                Status::Completed
            );
        }
        // Kullanıcı duraklatması her amaçta korunur.
        for intended in [Status::Downloading, Status::Queued, Status::Failed] {
            assert_eq!(
                torrent_status_after_add(Status::Paused, intended),
                Status::Paused,
                "duraklatma {intended:?} amacini ezmeli"
            );
        }
        // Normal akışlar (kullanıcı dokunmadı): amaçlanan durum yazılır.
        assert_eq!(
            torrent_status_after_add(Status::Queued, Status::Downloading),
            Status::Downloading
        );
        assert_eq!(
            torrent_status_after_add(Status::Paused, Status::Paused),
            Status::Paused
        );
        assert_eq!(
            torrent_status_after_add(Status::Failed, Status::Failed),
            Status::Failed
        );
        // Motor hizalaması: iptal → kaldır, duraklatma → durdur, diğerleri → dokunma.
        assert_eq!(
            torrent_post_load_align(Some(Status::Cancelled), Status::Downloading),
            PostLoadAlign::RemoveEngine
        );
        assert_eq!(
            torrent_post_load_align(Some(Status::Paused), Status::Downloading),
            PostLoadAlign::PauseEngine
        );
        assert_eq!(
            torrent_post_load_align(Some(Status::Paused), Status::Queued),
            PostLoadAlign::PauseEngine,
            "zamanli kayit duraklatildiysa ticker onu baslatmamali"
        );
        assert_eq!(
            torrent_post_load_align(Some(Status::Paused), Status::Paused),
            PostLoadAlign::Keep,
            "zaten duraklatilmis yukleme dokunma gerektirmez"
        );
        assert_eq!(
            torrent_post_load_align(Some(Status::Downloading), Status::Downloading),
            PostLoadAlign::Keep
        );
        assert_eq!(
            torrent_post_load_align(Some(Status::Queued), Status::Queued),
            PostLoadAlign::Keep
        );
        assert_eq!(
            torrent_post_load_align(Some(Status::Completed), Status::Downloading),
            PostLoadAlign::Keep,
            "bitmis torrent refresh'te yol cozume devam etmeli"
        );
        // Faz F3/R2 silme yarışı: kayıt yoksa (yükleme sürerken silindi)
        // sahipsiz motor girişi kaldırılır; amaçlanan durum ne olursa olsun.
        for intended in [
            Status::Downloading,
            Status::Queued,
            Status::Paused,
            Status::Failed,
        ] {
            assert_eq!(
                torrent_post_load_align(None, intended),
                PostLoadAlign::RemoveEngine,
                "silinmis kayit {intended:?} amacinda motoru kaldirtmali"
            );
        }
    }

    /// Faz F3/R2 handlesız pause: motor girişi yoksa hata yerine kayıt
    /// Paused işaretlenir (MarkPausedOnly); girişi varsa motor duraklatılır.
    #[test]
    fn handlesiz_torrent_pause_kaydi_isaretler() {
        assert_eq!(
            torrent_pause_plan(false),
            TorrentPausePlan::MarkPausedOnly,
            "yuklemesi bitmemis torrent hata vermeden Paused isaretlenmeli"
        );
        assert_eq!(
            torrent_pause_plan(true),
            TorrentPausePlan::PauseEngine,
            "motor girisi olan torrent motordan duraklatilmali"
        );
    }

    /// R5: ortak katman token garantisi — kapalı→açık+boş token'da üretilir,
    /// içe aktarma zincirinde (apply_import → garanti) da aynı sonuç çıkar;
    /// mevcut token ve "açıkken boş" durumu korunur.
    #[test]
    fn ortak_ayar_yolunda_token_garantisi() {
        let previous = Settings::default(); // kapalı, token boş
        let mut next = Settings {
            web_enabled: true,
            ..Default::default()
        };
        apply_web_token_guarantee(&previous, &mut next);
        assert_eq!(
            next.web_token.len(),
            32,
            "kapali->acik bos token uretilmeli"
        );

        // İçe aktarma: token'sız yedek (webEnabled=true) kapalı kurulumda.
        let payload = serde_json::json!({
            "format": crate::store::SETTINGS_FORMAT,
            "version": crate::store::SETTINGS_EXPORT_VERSION,
            "settings": { "webEnabled": true, "webPort": 6791 }
        });
        let report = crate::store::apply_import(&previous, &payload).unwrap();
        let mut imported = report.settings;
        assert!(imported.web_enabled && imported.web_token.is_empty());
        apply_web_token_guarantee(&previous, &mut imported);
        assert_eq!(
            imported.web_token.len(),
            32,
            "import sonrasi da token uretilmeli"
        );

        // Mevcut token ezilmez; açıkken boş bırakılana dokunulmaz.
        let acik = Settings {
            web_enabled: true,
            web_token: "benim-anahtarim".into(),
            ..Default::default()
        };
        let mut mevcut = acik.clone();
        apply_web_token_guarantee(&Settings::default(), &mut mevcut);
        assert_eq!(mevcut.web_token, "benim-anahtarim");
        let mut bos_acik = Settings {
            web_enabled: true,
            ..Default::default()
        };
        apply_web_token_guarantee(&acik, &mut bos_acik);
        assert!(bos_acik.web_token.is_empty(), "acikken bosa dokunulmaz");
        // Kapalı kalırsa üretim yok.
        let mut kapali = Settings::default();
        apply_web_token_guarantee(&previous, &mut kapali);
        assert!(kapali.web_token.is_empty());
    }

    /// Kapanış yolu: çalışanlar `Queued`'ya çekilir; baytlar, segmentler ve
    /// kuyruk korunur; kullanıcının kendi `Paused` kaydına dokunulmaz.
    ///
    /// `Paused` **değil** `Queued` işaretlenir: bu duraklatma bizim, kullanıcının
    /// değil. Açılışta `resume_pending()` yalnız `Queued`'ları başlatır; `Paused`
    /// bırakmak "kaldığı yerden devam eder" sözünü yalan yapardı (HTTP indirmeleri
    /// sonsuza dek dururdu) ve başarısız kurulumda kurtarma için özel mantık
    /// gerekirdi.
    ///
    /// Test **sevk edilen fonksiyonu** (`pause_for_shutdown`) çağırır ve
    /// `Store`'u doğrudan okur: `Store::load` yolu `Downloading → Queued`
    /// normalize ettiği için yanlışlıkla başlatılmış bir kaydı gizleyebilirdi.
    #[test]
    fn kapanis_icin_duraklatma_calisanlari_durdurur() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());

        let mut running = sample("a");
        running.status = Status::Downloading;
        running.downloaded_bytes = 4096;
        running.speed_bps = 1_000;
        running.segments = vec![
            Segment {
                index: 0,
                start: 0,
                end: Some(4095),
                done: 4096,
            },
            Segment {
                index: 1,
                start: 4096,
                end: Some(8191),
                done: 0,
            },
        ];
        let mut queued = sample("b");
        queued.status = Status::Queued;
        let mut cancelled = sample("c");
        cancelled.status = Status::Cancelled;
        let mut torrent = sample("d");
        torrent.kind = Kind::Torrent;
        torrent.status = Status::Downloading;
        // Kullanicinin kendi duraklattigi kayit: bizim isaretimiz degil.
        let mut user_paused = sample("e");
        user_paused.status = Status::Paused;
        store.items = vec![running, queued, cancelled, torrent, user_paused];
        store.save_sync().unwrap();

        let segment_before = store.items[0].segments.clone();
        let released = pause_for_shutdown(&mut store);

        assert_eq!(
            released,
            vec!["a".to_string()],
            "yalniz calisan HTTP hedefi"
        );
        assert_eq!(
            store.items[0].status,
            Status::Queued,
            "kapanis isareti Queued (Paused degil)"
        );
        assert_eq!(store.items[0].downloaded_bytes, 4096, "baytlar korundu");
        assert_eq!(store.items[0].speed_bps, 0, "hiz sifirlandi");
        assert_eq!(
            store.items[0].segments, segment_before,
            "segment plani/ilerlemesi bozulmadi"
        );
        assert_eq!(
            store.items[1].status,
            Status::Queued,
            "kuyruktakine dokunulmadi"
        );
        assert_eq!(
            store.items[2].status,
            Status::Cancelled,
            "iptal edilmis kayit geri diriltilmedi"
        );
        assert_eq!(
            store.items[3].status,
            Status::Downloading,
            "torrent motor yoluna birakildi (burada duraklatilmaz)"
        );
        assert_eq!(
            store.items[4].status,
            Status::Paused,
            "kullanicinin duraklattigi kayit duraklatilmis kalir"
        );
        // Iptal sayisi degismedi: kapanis yolu hicbir kaydi iptal etmez
        // (parcalar silinmesin).
        assert_eq!(
            store
                .items
                .iter()
                .filter(|d| d.status == Status::Cancelled)
                .count(),
            1,
            "yalniz onceden iptal edilmis kayit iptal"
        );

        // Kapanistan sonraki acilisin gordugu durum: kalicilik da dogru.
        store.save_sync().unwrap();
        let reloaded = Store::load(dir.path());
        assert_eq!(reloaded.items[0].status, Status::Queued);
        assert_eq!(reloaded.items[0].downloaded_bytes, 4096);
        assert_eq!(reloaded.items[0].segments[0].done, 4096);
        assert_eq!(
            reloaded.items[4].status,
            Status::Paused,
            "kullanici kaydi korunur"
        );
    }

    /// `cancel_shutdown`'ın saf parçası: yalnız **bizim** duraklattığımız
    /// torrent'ler geri başlatılır; kullanıcının kendi `Paused` torrent'i asla.
    #[test]
    fn kapanistan_donuste_yalniz_bizim_torrentler_baslar() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        let mut ours = sample("bizim");
        ours.kind = Kind::Torrent;
        ours.status = Status::Paused;
        let mut theirs = sample("kullanici");
        theirs.kind = Kind::Torrent;
        theirs.status = Status::Paused;
        let mut already_running = sample("calisan");
        already_running.kind = Kind::Torrent;
        already_running.status = Status::Downloading;
        store.items = vec![ours, theirs, already_running];

        let resume_ids = restore_after_cancel(
            &store,
            &[
                "bizim".to_string(),
                "calisan".to_string(),
                "yok".to_string(),
            ],
        );
        assert_eq!(
            resume_ids,
            vec!["bizim".to_string()],
            "yalniz bizim torrent"
        );
        assert_eq!(
            store.find("kullanici").unwrap().status,
            Status::Paused,
            "kullanici torrent'i kendiliginden baslamaz"
        );
    }

    /// Kapanış kilidi açıkken kuyruk terfi etmez — düzeltilen hata buydu:
    /// duraklatma yuva bosaltiyor, `schedule` yeni is baslatiyor, kurulum
    /// onu kesiyordu. `schedule` `AppState` (Tauri `AppHandle`) istedigi icin
    /// test, `schedule`'in cagirdigi **ayni** yardimciyi dogrular.
    #[test]
    fn kapanis_kilidi_kuyrugu_terfi_ettirmez() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        let mut queued = sample("b");
        queued.status = Status::Queued;
        store.items = vec![queued];

        assert!(
            take_queued_for_schedule(&mut store, 4, true).is_empty(),
            "kapanista kuyruktan is secilmedi"
        );
        assert_eq!(
            store.items[0].status,
            Status::Queued,
            "kuyruk yerinde kaldi"
        );
        assert_eq!(store.running_count(), 0, "calisan is yok");

        // Kilit yokken ayni yardimci normal calisir (kapi hep kapali degil).
        assert_eq!(
            take_queued_for_schedule(&mut store, 4, false),
            vec!["b".to_string()]
        );
    }

    /// Zaman penceresi disinda kuyruk terfi etmez; icinde eder.
    ///
    /// Kullanici "yalniz 02:00-06:00 arasi indir" der. Pencere disinda bekleyen
    /// isler `Queued` kalir; pencere acilinca (ticker) kendiliginden baslar.
    #[test]
    fn zaman_penceresi_kuyrugu_kapilar() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        let mut queued = sample("b");
        queued.status = Status::Queued;
        store.items = vec![queued];
        store.settings.schedule_start = "02:00".into();
        store.settings.schedule_end = "06:00".into();

        // Pencere disi (01:00 = 60): terfi yok.
        assert!(
            take_queued_for_schedule_at(&mut store, 4, false, 60).is_empty(),
            "pencere disinda kuyruk bekler"
        );
        assert_eq!(store.items[0].status, Status::Queued);

        // Pencere ici (03:00 = 180): terfi var.
        assert_eq!(
            take_queued_for_schedule_at(&mut store, 4, false, 180),
            vec!["b".to_string()]
        );
    }

    /// Pencere bos birakilirsa (varsayilan) kuyruk her zaman acik.
    #[test]
    fn pencere_yoksa_kuyruk_hep_acik() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        let mut queued = sample("b");
        queued.status = Status::Queued;
        store.items = vec![queued];

        assert_eq!(
            take_queued_for_schedule_at(&mut store, 4, false, 60),
            vec!["b".to_string()],
            "pencere tanimsizsa her saat calisir"
        );
    }

    #[test]
    fn bildirim_govdesi_dosya_adini_tasir() {
        assert_eq!(notify_body("arsiv.zip", None), "arsiv.zip indirildi");
        assert_eq!(
            notify_body("arsiv.zip", Some("sunucu 404 dondurdu")),
            "arsiv.zip: sunucu 404 dondurdu"
        );
        // Bos hata metni: sade bir cumle.
        assert_eq!(notify_body("a.bin", Some("   ")), "a.bin indirilemedi");
    }

    #[test]
    fn bildirim_govdesi_uzun_metni_kirpar() {
        let name = "x".repeat(200);
        let body = notify_body(&name, None);
        // 80 karakter ad + " indirildi"
        assert_eq!(body.chars().count(), 80 + " indirildi".chars().count());

        let err = "e".repeat(500);
        let body = notify_body("dosya.iso", Some(&err));
        assert!(body.starts_with("dosya.iso: "));
        assert!(body.chars().count() <= 80 + 2 + 140);
    }

    /// Kayit aninda hesaplanan alt klasor: ad varsa `parent/<ad>`, yoksa
    /// `parent/<id>`. Tehlikeli ad kok disina cikamaz.
    #[test]
    fn torrent_kaydi_alt_klasor_alir() {
        let parent = tempfile::tempdir().unwrap();
        let id = "abc";
        let dir = claim_torrent_dir(parent.path(), Some("Ubuntu 24.04"), id).unwrap();
        assert_eq!(dir, parent.path().join("Ubuntu 24.04"));
        // Ad yoksa id kullanilir.
        let dir2 = claim_torrent_dir(parent.path(), None, id).unwrap();
        assert_eq!(dir2, parent.path().join("abc"));
        // Tehlikeli ad temizlenir.
        let dir3 = claim_torrent_dir(parent.path(), Some("..\\..\\etc"), id).unwrap();
        assert!(dir3.starts_with(parent.path()), "{dir3:?}");
        assert_eq!(dir3.parent().unwrap(), parent.path(), "alt klasor olmali");
    }

    /// Kayitli `dir` resume'da AYNEN kullanilir; yeniden hesaplanmaz.
    ///
    /// Yukseltme sonrasi eski kayitlarin klasoru degisirse yarim torrent bos
    /// bir klasore bakar, hash kontrolu bir sey bulamaz ve bastan indirir.
    /// Bu test o sozlesmeyi kilitler: `downloads.json` tur atinca `dir` ayni.
    #[test]
    fn yarim_torrent_kendi_klasorunde_devam_eder() {
        // Kayitli dir resume'da AYNEN kullanilir; yeniden hesaplanmaz.
        let dir = tempfile::tempdir().unwrap();
        let legacy = dir.path().join("flat"); // eski duz klasor
        std::fs::create_dir_all(&legacy).unwrap();
        let mut store = Store::load(dir.path());
        let mut item = sample("t");
        item.kind = Kind::Torrent;
        item.dir = legacy.clone();
        item.status = Status::Downloading;
        item.file_path = None;
        store.items = vec![item];
        store.save_sync().unwrap();

        let reloaded = Store::load(dir.path());
        assert_eq!(reloaded.items[0].dir, legacy, "kayitli klasor degismedi");
    }

    /// Yerel `.torrent` varsa ad bencode `info.name`'den; magnet'te `dn=`'den.
    /// Boylece klasor adi bilinmedigi durumda kayit id'sine dusulur.
    #[tokio::test]
    async fn yerel_torrent_klasor_adi_bayttan_gelir() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.torrent");
        // d 4:info d 4:name 6:"Klasor" e e
        std::fs::write(&path, b"d4:infod4:name6:Klasoree").unwrap();
        let source = path.to_str().unwrap();
        assert_eq!(
            torrent_folder_name_for(source).await.as_deref(),
            Some("Klasor")
        );

        // Olmayan dosya: bayt okunmaz; URL ipucu cozulemezse genel ad kalir.
        let missing = dir.path().join("yok.torrent");
        assert_eq!(
            torrent_folder_name_for(missing.to_str().unwrap())
                .await
                .as_deref(),
            Some("torrent"),
            "okunamayan yerel yol icin genel ad"
        );

        assert_eq!(
            torrent_folder_name_for("magnet:?xt=urn:btih:abc").await,
            None,
            "dn= yoksa kayit id'si kullanilir"
        );
        assert_eq!(
            torrent_folder_name_for("magnet:?xt=urn:btih:abc&dn=Ad%20Bir")
                .await
                .as_deref(),
            Some("Ad Bir")
        );
    }

    /// Silmede: torrent'in bosaltilan klasoru silinir, **dolu** klasor ve
    /// kullanici verisi asla silinmez; torrent olmayan kayitta klasor elde
    /// tutulur (`remove_dir` ozyinelemeli degil).
    #[tokio::test]
    async fn torrent_silmede_bos_klasor_temizlenir_dolu_klasor_kalir() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("indirmeler");
        std::fs::create_dir_all(&root).unwrap();

        // Bos torrent klasoru: silinir.
        let empty = root.join("bos-torrent");
        std::fs::create_dir_all(&empty).unwrap();
        let mut item = sample("t");
        item.kind = Kind::Torrent;
        item.dir = empty.clone();
        item.file_path = None;
        delete_item_paths(&item, &root).await;
        assert!(!empty.exists(), "bos torrent klasoru silinmeli");

        // Dolu torrent klasoru: KALIR (asla ozyinelemeli silme).
        let full = root.join("dolu-torrent");
        std::fs::create_dir_all(&full).unwrap();
        std::fs::write(full.join("kullanici.bin"), b"veri").unwrap();
        let mut item2 = sample("t2");
        item2.kind = Kind::Torrent;
        item2.dir = full.clone();
        item2.file_path = None;
        delete_item_paths(&item2, &root).await;
        assert!(full.join("kullanici.bin").exists(), "veri korunmali");
        assert!(full.exists(), "dolu klasor silinmemeli");

        // Torrent olmayan kayit: klasor silinmez, yalniz dosya yolu denenir.
        let http_dir = root.join("http");
        std::fs::create_dir_all(&http_dir).unwrap();
        let file = http_dir.join("f.bin");
        std::fs::write(&file, b"veri").unwrap();
        let mut item3 = sample("h");
        item3.dir = http_dir.clone();
        item3.file_path = Some(file.clone());
        delete_item_paths(&item3, &root).await;
        assert!(!file.exists(), "HTTP dosyasi silinmeli");
        assert!(http_dir.exists(), "HTTP klasoru silinmemeli");
    }

    /// Eski (duz) torrent kayitlarinin `dir`'i kokun kendisiydi. Boyle bir
    /// kaydi "dosyalariyla sil" **kok klasoru kaldirmamali**.
    #[tokio::test]
    async fn eski_torrent_kaydi_indirme_kokunu_silmez() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("indirmeler");
        std::fs::create_dir_all(&root).unwrap();

        let mut legacy = sample("eski");
        legacy.kind = Kind::Torrent;
        legacy.dir = root.clone(); // bu surumden once: duz yerlesim
        legacy.file_path = None;
        delete_item_paths(&legacy, &root).await;

        assert!(root.exists(), "indirme kok klasoru asla silinmemeli");
    }

    /// Dolu bir kok klasorde eski kayit silinirse icerik de korunmali.
    #[tokio::test]
    async fn eski_torrent_kaydi_kok_icerigini_silmez() {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("indirmeler");
        std::fs::create_dir_all(&root).unwrap();
        let other = root.join("baska-indirme.bin");
        std::fs::write(&other, b"veri").unwrap();

        let mut legacy = sample("eski2");
        legacy.kind = Kind::Torrent;
        legacy.dir = root.clone();
        legacy.file_path = None;
        delete_item_paths(&legacy, &root).await;

        assert!(other.exists(), "kokteki diger dosyalar korunmali");
    }

    /// Ayni adli iki torrent arka arkaya eklenince **farkli** klasor alir.
    ///
    /// Klasor kayit aninda olusturulmazsa `unique_folder` ikisine de ayni
    /// yolu verir; iki torrent tek klasoru paylasir ve birini silmek
    /// digerinin dosyalarini goturur.
    #[tokio::test]
    async fn ayni_adli_iki_torrent_ayri_klasor_alir() {
        let parent = tempfile::tempdir().unwrap();
        let a = claim_torrent_dir(parent.path(), Some("Dizi"), "id-a").unwrap();
        let b = claim_torrent_dir(parent.path(), Some("Dizi"), "id-b").unwrap();
        assert_ne!(a, b, "iki torrent ayni klasoru almamali");
        assert_eq!(a, parent.path().join("Dizi"));
        assert_eq!(b, parent.path().join("Dizi (2)"));
        assert!(a.is_dir() && b.is_dir(), "klasorler gercekten olusmali");
    }

    /// Askıda kalma (stall) tüm-dosya turunda **ikinci kez denenmez** (Faz 0B,
    /// değişmez 13): çekirdekteki stall bütçesi 1 iken dış turda +1 deneme
    /// 2×30 sn bekletirdi. Stall olmayan geçici hata bir kez denenir.
    #[test]
    fn askida_kalan_indirme_ikinci_kez_denenmez() {
        // Iki stall bicimi de (veri gelmedi / yanit gelmedi) retryable sayilir
        // ama yine de ikinci tura cikmamali.
        for message in [
            "sunucu 20 sn boyunca veri gondermedi",
            "sunucu 30 sn icinde yanit vermedi",
        ] {
            let stall = HttpError::Network(message.into());
            assert!(stall.is_stall(), "{message}");
            assert!(stall.retry_after().is_some(), "on koruma: {message}");
            assert!(
                !should_retry_whole_file(&stall, 1, false),
                "stall ikinci kez denenmemeli: {message}"
            );
        }

        // Gecici ag hatasi: ilk turda bir kez, ikinci turda hayir.
        let reset = HttpError::Network("error sending request: connection reset".into());
        assert!(should_retry_whole_file(&reset, 1, false));
        assert!(!should_retry_whole_file(&reset, 2, false));

        // 503 gecici; 404 ve disk hatasi tekrar denemeye deger degil.
        assert!(should_retry_whole_file(
            &HttpError::Status(503, None),
            1,
            false
        ));
        assert!(!should_retry_whole_file(
            &HttpError::Status(404, None),
            1,
            false
        ));
        assert!(!should_retry_whole_file(
            &HttpError::Io("disk dolu".into()),
            1,
            false
        ));

        // Iptal varken hicbir durumda denenmez.
        assert!(!should_retry_whole_file(&reset, 1, true));
    }

    /// Ad yoksa id klasoru; ayni id iki kez istenirse hata degil, mevcut klasor.
    #[tokio::test]
    async fn adsiz_torrent_id_klasoru_alir() {
        let parent = tempfile::tempdir().unwrap();
        let dir = claim_torrent_dir(parent.path(), None, "abc-123").unwrap();
        assert_eq!(dir, parent.path().join("abc-123"));
        assert!(dir.is_dir());
    }

    /// İşçi nesli kararı (saf): duraklat→hızlı devam sonrası eski
    /// işçinin nesli güncel değildir; yeni işçininki günceldir;
    /// kayıt yoksa hiçbiri güncel sayılmaz (Faz A4, A6).
    #[test]
    fn eski_nesil_guncel_sayilmaz() {
        assert!(generation_is_current(Some(1), 1), "kendi nesli guncel");
        assert!(
            !generation_is_current(Some(2), 1),
            "yeni nesil varken eski isci yazamaz/temizleyemez"
        );
        assert!(generation_is_current(Some(2), 2));
        assert!(
            !generation_is_current(Some(1), 2),
            "gelecekteki nesil hicbir kayda yazamaz"
        );
        assert!(!generation_is_current(None, 1), "kayi yoksa guncel yok");
        assert!(!generation_is_current(None, 0));
    }

    /// Faz A7: yazılamaz dizinde kritik kayıt hatayı yüzeye taşır;
    /// `save_sync` tek başına yazıcı hatasını yuttuğu için doğrulama
    /// (verify_state_on_disk) bunu yakalar.
    #[test]
    fn kritik_kayit_yazilamaz_dizinde_hata_doner() {
        let dir = tempfile::tempdir().unwrap();
        // base_dir yerine bir dosya: downloads.json bu yolun altına yazılamaz.
        let file_base = dir.path().join("dosya");
        std::fs::write(&file_base, b"x").unwrap();
        let mut store = Store::load(&file_base);
        let before = store.settings.max_concurrent;
        let mut next = store.settings.clone();
        next.max_concurrent = before + 3;
        let err = apply_settings_to_store(&mut store, next).unwrap_err();
        assert!(
            err.contains("kaydedilemedi") || err.contains("doğrulanamadı"),
            "hata: {err}"
        );
        assert_eq!(
            store.settings.max_concurrent, before,
            "yazılamayan ayar bellekte de geri alınmalı"
        );
    }

    /// Faz A7: yazılabilir dizinde kritik kayıt başarılıdır ve diskte
    /// yeni ayar okunur.
    #[test]
    fn kritik_kayit_yazilabilir_dizinde_ayar_kalicilasir() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        let mut next = store.settings.clone();
        next.max_concurrent = 7;
        apply_settings_to_store(&mut store, next).unwrap();
        let reloaded = Store::load(dir.path());
        assert_eq!(reloaded.settings.max_concurrent, 7);
    }

    /// R1 regresyonu (Astra doğrulama turu): çerezli Completed kayıt varken
    /// kritik kayıt, diskte sır temizlendiği için BELLEKLE karşılaştırılırsa
    /// yanlışlıkla hata verirdi. Doğrulama kanonik disk temsiliyle yapılır:
    /// işlem başarılı olmalı, diskte çerez olmamalı, bellek korunmalı.
    #[test]
    fn kritik_kayit_cerezli_tamamlanmis_kayitta_basarisiz_olmaz() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        let mut done = sample("done-cookie");
        done.status = Status::Completed;
        done.cookie = Some("sid=gizli".into());
        store.items.push(done);
        let mut next = store.settings.clone();
        next.max_concurrent = 7;
        apply_settings_to_store(&mut store, next).unwrap();
        // Disk: sır temizlenmiş, ayar kalıcı.
        let text = std::fs::read_to_string(dir.path().join("downloads.json")).unwrap();
        assert!(!text.contains("sid=gizli"), "cerez diske yazilmamali");
        assert_eq!(Store::load(dir.path()).settings.max_concurrent, 7);
        // Bellek: çerez Failed→resume için korunmaya devam eder (Completed'da
        // bile bellek temizliği motor yollarının işidir; disk sınırı ayrı).
        assert_eq!(store.items[0].cookie.as_deref(), Some("sid=gizli"));
    }

    /// Faz A9: toplu temizlik seçimi yalnız bitmiş durumları alır,
    /// sıra korunur (tekil `remove` prosedürü bu id'lerden geçer).
    #[test]
    fn toplu_temizlik_yalniz_bitmisleri_secer() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::load(dir.path());
        let mut done = sample("done");
        done.status = Status::Completed;
        let mut failed = sample("failed");
        failed.status = Status::Failed;
        let mut cancelled = sample("cancelled");
        cancelled.status = Status::Cancelled;
        let mut running = sample("running");
        running.status = Status::Downloading;
        let mut paused = sample("paused");
        paused.status = Status::Paused;
        store.items = vec![done, running, failed, paused, cancelled];
        assert_eq!(
            finished_ids(&store),
            vec![
                "done".to_string(),
                "failed".to_string(),
                "cancelled".to_string()
            ]
        );
    }
}
