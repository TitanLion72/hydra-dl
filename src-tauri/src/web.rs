//! Yerel HTTP API'si ve mobil web arayuzu.
//!
//! Ayni yonlendirici iki yerde kullanilir:
//! - yakalama sunucusu (`127.0.0.1:6712`, tarayici eklentisi, token yok)
//! - web sunucusu (`0.0.0.0:6790`, telefon/tablet, istege bagli token)

use crate::manager::{self, AddOptions, AppState};
use crate::model::{Download, Kind};
use crate::store::Settings;
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, Request, StatusCode},
    middleware::{self, Next},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{delete, get, post},
    Json, Router,
};
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};
use std::path::{Component, Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tauri::Manager;
use tokio::sync::oneshot;

pub struct WebHandle {
    pub port: u16,
    /// `true` ise sunucu HTTPS (kendinden imzalı sertifika) ile servis ediyor.
    pub tls: bool,
    shutdown: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for WebHandle {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        self.task.abort();
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebStatus {
    pub enabled: bool,
    pub running: bool,
    pub port: u16,
    pub bind: String,
    pub url: Option<String>,
    pub lan_urls: Vec<String>,
    pub token_required: bool,
    /// Sunucu HTTPS mi? (kendinden imzalı sertifika)
    pub tls: bool,
}

// ---------------------------------------------------------------------------
// İstek gövdeleri
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct ProbeBody {
    pub url: String,
    #[serde(default)]
    pub media: Option<bool>,
    /// Giris isteyen siteler icin sayfa adresi ve oturum cerezi.
    #[serde(default)]
    pub referer: Option<String>,
    #[serde(default)]
    pub cookie: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddBody {
    pub url: String,
    #[serde(default)]
    pub dir: Option<String>,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub referer: Option<String>,
    /// Giris isteyen siteler icin oturum cerezi (name=value; ...).
    #[serde(default)]
    pub cookie: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub media: Option<bool>,
    /// Torrent'te indirilecek dosya indeksleri.
    #[serde(default)]
    pub files: Option<Vec<usize>>,
    /// İndirme başına seçenekler (yok/null = küresel ayar).
    #[serde(default)]
    pub speed_limit_kbps: Option<u64>,
    #[serde(default)]
    pub connections: Option<usize>,
    #[serde(default)]
    pub start_paused: bool,
    #[serde(default)]
    pub not_before: Option<String>,
    #[serde(default)]
    pub headers: Option<std::collections::BTreeMap<String, String>>,
    #[serde(default)]
    pub proxy_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddQuery {
    pub url: String,
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub dir: Option<String>,
    #[serde(default)]
    pub referer: Option<String>,
    #[serde(default)]
    pub cookie: Option<String>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub media: Option<bool>,
    /// GET sorgusu: sayısal alanlar metin gelir; çözülemez değer 400'dür
    /// (axum'un düz metin reddi yerine JSON hata deseni için elde çözülür).
    #[serde(default)]
    pub speed_limit_kbps: Option<String>,
    #[serde(default)]
    pub connections: Option<String>,
    #[serde(default)]
    pub start_paused: Option<String>,
    #[serde(default)]
    pub not_before: Option<String>,
    #[serde(default)]
    pub proxy_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct TorrentBody {
    pub source: String,
    #[serde(default)]
    pub dir: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct TorrentFilesBody {
    /// Dosya listesini isteyecegimiz torrent kaynagi.
    #[serde(default)]
    pub source: Option<String>,
    /// Indirme kimligi (eklenmis bir torrent'in secimini degistirmek icin).
    #[serde(default)]
    pub id: Option<String>,
    /// Yeni secim; `source` verildiginde yok sayilir.
    #[serde(default)]
    pub files: Option<Vec<usize>>,
}

/// `POST /torrent/upload`: telefondan `.torrent` yükleme gövdesi.
#[derive(Debug, Deserialize)]
pub struct TorrentUploadBody {
    /// Yalnız **görünen ad** için; dosya yolunda kullanılmaz.
    #[serde(default)]
    pub filename: Option<String>,
    /// `.torrent` içeriği, base64 (`data:...;base64,` öneki de kabul edilir).
    pub data: String,
    /// İndirilecek dosya indeksleri; boş/`None` → hepsi.
    #[serde(default)]
    pub files: Option<Vec<usize>>,
}

#[derive(Debug, Deserialize)]
pub struct DeleteQuery {
    #[serde(default, rename = "deleteFile")]
    pub delete_file: Option<bool>,
}

fn error_response(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        Json(serde_json::json!({ "ok": false, "error": message.into() })),
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// İşleyiciler
// ---------------------------------------------------------------------------

async fn health(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    // Yalnız sayı gerekli: ham tam liste klonu yerine paylaşılan snapshot.
    let items = state.snapshot_shared();
    // Tray gercekten kuruldu mu? (Windows'ta sessiz basarisizlik olmamali)
    let tray = state
        .app
        .try_state::<crate::tray::TrayState>()
        .map(|t| t.is_ready())
        .unwrap_or(false);
    Json(serde_json::json!({
        "app": "hydra-dl",
        "version": env!("CARGO_PKG_VERSION"),
        "uptimeSecs": state.uptime_secs(),
        "downloads": items.len(),
        "active": items.iter().filter(|d| d.status.is_running()).count(),
        "tray": tray,
        // Web sunucusu HTTPS mi? İstemci/telefon doğru şemayı seçebilsin.
        "tls": state.web.lock().unwrap().as_ref().map(|h| h.tls).unwrap_or(false),
    }))
}

async fn list_downloads(State(state): State<Arc<AppState>>) -> Json<Vec<Download>> {
    Json(state.snapshot_for_api())
}

/// SSE: her degisiklikte tam listeyi yayinlar.
async fn events(
    State(state): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let stream = async_stream::stream! {
        // Faz B2a: sürümlü paylaşılan snapshot — sürüm değişmedikçe aynı
        // JSON string'i (istemci başına sanitize + serileştirme yok).
        let mut last_version = u64::MAX;
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tick.tick().await;
            let (version, payload) = state.snapshot_json_shared();
            if version != last_version {
                last_version = version;
                yield Ok(Event::default().event("downloads").data((*payload).clone()));
            } else {
                yield Ok(Event::default().comment("ping"));
            }
            if state.uptime_secs() > 60 * 60 * 24 * 30 {
                break;
            }
        }
    };
    Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

async fn probe(State(state): State<Arc<AppState>>, Json(body): Json<ProbeBody>) -> Response {
    probe_impl(state, body).await
}

async fn probe_get(State(state): State<Arc<AppState>>, Query(query): Query<ProbeBody>) -> Response {
    probe_impl(state, query).await
}

async fn probe_impl(state: Arc<AppState>, body: ProbeBody) -> Response {
    let url = body.url;
    let media = body.media;
    if url.trim().is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "url gerekli");
    }
    let settings = state.settings();
    let ytdlp = crate::ytdlp::resolve(&state.app, &settings.ytdlp_path);
    match crate::extract::probe_with(
        &state.http(),
        ytdlp.as_deref(),
        &url,
        media,
        body.referer.as_deref(),
        body.cookie.as_deref(),
    )
    .await
    {
        Ok(result) => (StatusCode::OK, Json(result)).into_response(),
        Err(err) => error_response(StatusCode::UNPROCESSABLE_ENTITY, err),
    }
}

async fn add(State(state): State<Arc<AppState>>, Json(body): Json<AddBody>) -> Response {
    add_impl(state, body).await
}

/// GET sorgusundaki sayısal/bool alanları çözer; çözülemez değer `Err` → 400.
fn add_query_scalars(query: &AddQuery) -> Result<(Option<u64>, Option<usize>, bool), String> {
    let speed = query
        .speed_limit_kbps
        .as_deref()
        .map(|s| {
            s.trim()
                .parse::<u64>()
                .map_err(|_| "speedLimitKbps sayı olmalı".to_string())
        })
        .transpose()?;
    let connections = query
        .connections
        .as_deref()
        .map(|s| {
            s.trim()
                .parse::<usize>()
                .map_err(|_| "connections sayı olmalı".to_string())
        })
        .transpose()?;
    let start_paused = match query.start_paused.as_deref() {
        None => false,
        Some(raw) => match raw.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => true,
            "false" | "0" => false,
            _ => return Err("startPaused true/false olmalı".into()),
        },
    };
    Ok((speed, connections, start_paused))
}

async fn add_get(State(state): State<Arc<AppState>>, Query(query): Query<AddQuery>) -> Response {
    let (speed_limit_kbps, connections, start_paused) = match add_query_scalars(&query) {
        Ok(values) => values,
        Err(err) => return error_response(StatusCode::BAD_REQUEST, err),
    };
    add_impl(
        state,
        AddBody {
            url: query.url,
            dir: query.dir,
            filename: query.filename,
            referer: query.referer,
            cookie: query.cookie,
            format: query.format,
            media: query.media,
            files: None,
            speed_limit_kbps,
            connections,
            start_paused,
            not_before: query.not_before,
            headers: None, // headers yalnız POST gövdesinde (sözleşme).
            proxy_url: query.proxy_url,
        },
    )
    .await
}

async fn add_impl(state: Arc<AppState>, body: AddBody) -> Response {
    if body.url.trim().is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "url gerekli");
    }
    let options = AddOptions {
        dir: body.dir.filter(|d| !d.trim().is_empty()).map(PathBuf::from),
        filename: body.filename.filter(|f| !f.trim().is_empty()),
        referer: body.referer,
        cookie: body.cookie,
        media: body.media,
        format: body.format.filter(|f| !f.trim().is_empty()),
        files: body.files,
        speed_limit_kbps: body.speed_limit_kbps,
        connections: body.connections,
        start_paused: body.start_paused,
        not_before: body.not_before,
        headers: body.headers,
        proxy_url: body.proxy_url,
    };
    if let Err(err) = manager::validate_add_options(&options) {
        return error_response(StatusCode::BAD_REQUEST, err);
    }
    match manager::add(&state, &body.url, options).await {
        Ok(item) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "id": item.id,
                "filename": item.filename,
                "totalBytes": item.total_bytes,
                "media": matches!(item.kind, Kind::Media),
                "torrent": matches!(item.kind, Kind::Torrent),
            })),
        )
            .into_response(),
        Err(err) => error_response(StatusCode::BAD_REQUEST, err),
    }
}

async fn pause(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match manager::pause(&state, &id).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(err) => error_response(StatusCode::BAD_REQUEST, err),
    }
}

async fn resume(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match manager::resume(&state, &id).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(err) => error_response(StatusCode::BAD_REQUEST, err),
    }
}

async fn cancel(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    match manager::cancel(&state, &id).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(err) => error_response(StatusCode::BAD_REQUEST, err),
    }
}

async fn remove(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(query): Query<DeleteQuery>,
) -> Response {
    match manager::remove(&state, &id, query.delete_file.unwrap_or(false)).await {
        Ok(()) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(err) => error_response(StatusCode::BAD_REQUEST, err),
    }
}

async fn get_settings(State(state): State<Arc<AppState>>) -> Json<Settings> {
    Json(state.settings())
}

/// Capture sunucusunun dar ayar yanıtı (R4): eklenti paneli ayarların
/// yalnız `downloadDir` alanını okur (`extension/panel.js:507-518` gösterir
/// ve `payload.dir`'e yazar; ayrıca `shared.js:231` `hydraSettings` tam
/// gövdeyi iletir ama panel başka alana dokunmaz). Tam `Settings`
/// (`webToken`, `proxyUrl` dahil) yalnız web sunucusunda kalır.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureSettingsDto {
    pub download_dir: PathBuf,
}

pub fn capture_settings_dto(settings: &Settings) -> CaptureSettingsDto {
    CaptureSettingsDto {
        download_dir: settings.download_dir.clone(),
    }
}

async fn get_capture_settings(State(state): State<Arc<AppState>>) -> Json<CaptureSettingsDto> {
    Json(capture_settings_dto(&state.settings()))
}

/// Ayarları dışa aktarır (telefon/istemci dosya olarak indirir).
///
/// **`includeToken=1`** yalnız açıkça istenirse erişim anahtarını dosyaya koyar;
/// varsayılan olarak anahtar dışarıda bırakılır (dosya paylaşılabilir kalsın).
///
/// Dikkat: sorgudaki `token` parametresi **kimlik doğrulama** anahtarıdır
/// (`auth_middleware`). Bu yüzden buradaki bayrak ayrı ad taşır; aynı adı
/// kullanmak auth token'ını bool gibi ayrıştırmaya çalışıp 400 verirdi.
async fn export_settings(
    State(state): State<Arc<AppState>>,
    Query(params): Query<ExportQuery>,
) -> Response {
    let settings = state.settings();
    let include_token = params
        .include_token
        .as_deref()
        .map(flag_truthy)
        .unwrap_or(false);
    let stamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let payload = crate::store::export_payload(&settings, include_token, &stamp);
    let mut response = Json(payload).into_response();
    // Tarayıcı "dosya indir" davranışı için indirilebilir ad öner.
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"hydra-ayarlar.json\""),
    );
    response
}

/// Sorgu bayrağı: `1`, `true`, `yes`, `on` → doğru.
pub fn flag_truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

#[derive(Debug, Deserialize)]
pub struct ExportQuery {
    /// `1`/`true` ise erişim anahtarı da dosyaya yazılır.
    #[serde(rename = "includeToken", default)]
    pub include_token: Option<String>,
}

/// Ayar dosyasını uygular. Gövde: `{format, version, settings}`.
///
/// Hatalar 400 ile döner ve **ayarlar değişmez**: doğrulama kaydetmeden önce.
async fn import_settings(State(state): State<Arc<AppState>>, body: axum::body::Bytes) -> Response {
    // Ayar dosyası 1 MB'ı geçemez; belleği şişirmeyelim.
    if body.len() > 1024 * 1024 {
        return error_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Dosya çok büyük; bir ayar dosyası en fazla 1 MB olabilir.",
        );
    }
    let payload: serde_json::Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(err) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                format!("Dosya geçerli JSON değil: {err}"),
            )
        }
    };
    match manager::import_settings(&state, &payload).await {
        Ok(report) => (StatusCode::OK, Json(report)).into_response(),
        Err(err) => error_response(StatusCode::BAD_REQUEST, err),
    }
}

/// Ayarlar değişince web sunucusunun yeniden başlatılması gerekiyor mu?
///
/// **Kritik:** bu listede bir alan eksik olursa o ayar sessizce yok sayılır.
/// `web_tls` bir kez eksikti: kullanıcı HTTPS'i açıyor, ayar kaydediliyor ama
/// sunucu yeniden başlamadığı için düz HTTP servis etmeye devam ediyordu.
pub fn web_restart_needed(previous: &Settings, saved: &Settings) -> bool {
    previous.web_enabled != saved.web_enabled
        || previous.web_port != saved.web_port
        || previous.web_bind != saved.web_bind
        || previous.web_token != saved.web_token
        || previous.web_tls != saved.web_tls
}

async fn put_settings(
    State(state): State<Arc<AppState>>,
    Json(settings): Json<Settings>,
) -> Response {
    let previous = state.settings();
    // R5: token garantisi ortak katmanda (`manager::save_settings`);
    // burada ikinci kez üretilmez — içe aktarma yolu da aynı garantiyi alır.
    match manager::save_settings(&state, settings) {
        Ok(saved) => {
            // Kayıt senkron doğrulandı (Faz A7); sunucu yeniden başlatma
            // başarısızsa eski ayarlara geri al ve çakışmayı bildir.
            if let Err(err) = manager::restart_for_settings(&state, &previous, &saved).await {
                let note = match manager::rollback_settings(&state, &previous).await {
                    Ok(_) => "eski ayarlar geri yüklendi".to_string(),
                    Err(rb) => format!("geri alma da başarısız: {rb}"),
                };
                return error_response(
                    StatusCode::CONFLICT,
                    format!("Sunucu yeniden başlatılamadı; {note}: {err}"),
                );
            }
            Json(saved).into_response()
        }
        Err(err) => error_response(StatusCode::BAD_REQUEST, err),
    }
}

/// `GET /torrents` — indirme listesindeki torrent'lerin ozeti (dokumandaki soz).
///
/// Ayrintili veri `/downloads` icinde durur; bu ucnokta hata ayiklarken torrent
/// durumunu tek yerden gormek icin var.
async fn list_torrents(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let torrents: Vec<serde_json::Value> = state
        .snapshot()
        .into_iter()
        .filter(|d| matches!(d.kind, Kind::Torrent))
        .map(|d| {
            serde_json::json!({
                "id": d.id,
                "filename": d.filename,
                "status": d.status,
                "downloadedBytes": d.downloaded_bytes,
                "totalBytes": d.total_bytes,
                "speedBps": d.speed_bps,
                "peers": d.swarm.as_ref().map(|s| s.peers),
                "error": d.error,
                "filePath": d.file_path,
            })
        })
        .collect();
    Json(serde_json::json!({ "ok": true, "torrents": torrents }))
}

async fn add_torrent(
    State(state): State<Arc<AppState>>,
    Json(body): Json<TorrentBody>,
) -> Response {
    let options = AddOptions {
        dir: body.dir.filter(|d| !d.trim().is_empty()).map(PathBuf::from),
        ..Default::default()
    };
    match manager::add(&state, &body.source, options).await {
        Ok(item) => (
            StatusCode::OK,
            Json(serde_json::json!({ "ok": true, "id": item.id, "filename": item.filename })),
        )
            .into_response(),
        Err(err) => error_response(StatusCode::BAD_REQUEST, err),
    }
}

/// `POST /notify/test` — bildirim altyapısını dener (ayar açık olmasa da gönderir).
async fn notify_test(State(state): State<Arc<AppState>>) -> Response {
    match state.send_notification("Hydra DL", "Bildirimler çalışıyor.") {
        Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response(),
        Err(err) => error_response(StatusCode::BAD_GATEWAY, err),
    }
}

/// `POST /torrent/upload` — telefondan `.torrent` dosyası yükleme.
///
/// Gövde: `{ "filename": "ornek.torrent", "data": "<base64>" }`
///
/// Neden bu uç var: telefon masaüstündeki dosya yolunu gösteremez, bu yüzden
/// `.torrent` içeriğini base64 olarak gönderir. Dosya **kalıcı** klasöre yazılır
/// (`<app_data>/torrents/`), çünkü `source` alanı `downloads.json`'a girer ve
/// uygulama yeniden açıldığında torrent bu yoldan yeniden yüklenir.
///
/// Güvenlik: boyut sınırı + bencode doğrulaması + sanitize edilmiş ad.
/// Yol adı **istemciden gelmez**; dahili bir UUID kullanılır.
async fn torrent_upload(
    State(state): State<Arc<AppState>>,
    Json(body): Json<TorrentUploadBody>,
) -> Response {
    if !state.settings().torrent_enabled {
        return error_response(
            StatusCode::BAD_REQUEST,
            "Torrent motoru kapalı. Ayarlardan açabilirsiniz.",
        );
    }
    let encoded = body.data.trim();
    if encoded.is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "data gerekli");
    }
    // base64 ~4/3 şişer; sınırı çözmeden önce uygula (bellek şişmesin).
    let max_encoded = (crate::torrent::MAX_LOCAL_TORRENT as usize) / 3 * 4 + 1024;
    if encoded.len() > max_encoded {
        return error_response(StatusCode::PAYLOAD_TOO_LARGE, "Torrent dosyası çok büyük");
    }
    let bytes = match crate::web::decode_base64(encoded) {
        Ok(bytes) => bytes,
        Err(err) => return error_response(StatusCode::BAD_REQUEST, err),
    };
    if bytes.len() as u64 > crate::torrent::MAX_LOCAL_TORRENT {
        return error_response(StatusCode::PAYLOAD_TOO_LARGE, "Torrent dosyası çok büyük");
    }
    if !crate::torrent::looks_like_torrent(&bytes) {
        // İçerik hakkında ipucu verme: "geçerli bir .torrent değil" yeter.
        return error_response(
            StatusCode::BAD_REQUEST,
            "Bu dosya geçerli bir .torrent değil",
        );
    }
    // Kalıcı yol: istemci dosya adı **kullanılmaz** (yol enjeksiyonu riski).
    let root = state.torrents_root();
    if let Err(err) = std::fs::create_dir_all(&root) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Klasör oluşturulamadı: {err}"),
        );
    }
    let path = root.join(format!("{}.torrent", uuid::Uuid::new_v4()));
    if let Err(err) = std::fs::write(&path, &bytes) {
        return error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("Dosya yazılamadı: {err}"),
        );
    }
    // Görünen ad: istemciden gelen ad sanitize edilir (yalnız etiket).
    let label = body
        .filename
        .as_deref()
        .map(crate::util::sanitize_filename)
        .filter(|name| !name.trim().is_empty())
        .map(|name| {
            name.trim_end_matches(".torrent")
                .trim_end_matches(".TORRENT")
                .to_string()
        });
    let options = AddOptions {
        dir: None,
        filename: label,
        referer: None,
        cookie: None,
        media: None,
        format: None,
        files: body.files,
        speed_limit_kbps: None,
        connections: None,
        start_paused: false,
        not_before: None,
        headers: None,
        proxy_url: None,
    };
    match manager::add(&state, &path.to_string_lossy(), options).await {
        Ok(item) => (
            StatusCode::OK,
            Json(serde_json::json!({
                "ok": true,
                "id": item.id,
                "filename": item.filename,
                "torrent": true,
            })),
        )
            .into_response(),
        Err(err) => {
            // Başarısızsa yüklenen dosya diskte kalmasın.
            let _ = std::fs::remove_file(&path);
            error_response(StatusCode::BAD_REQUEST, err)
        }
    }
}

/// base64 çözümü (`data:` öneki de kabul edilir).
pub fn decode_base64(value: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let payload = value
        .split_once(",")
        .map(|(prefix, rest)| {
            if prefix.contains("base64") {
                rest
            } else {
                value
            }
        })
        .unwrap_or(value)
        .trim();
    base64::engine::general_purpose::STANDARD
        .decode(payload)
        .map_err(|_| "data geçerli base64 değil".to_string())
}

/// `POST /torrent/files`
/// - `{ "source": "magnet:..." }` → torrent dosya listesi (indirme baslamaz).
/// - `{ "id": "...", "files": [0,2] }` → eklenmis torrent'in secimini degistirir.
async fn torrent_files(
    State(state): State<Arc<AppState>>,
    Json(body): Json<TorrentFilesBody>,
) -> Response {
    if let Some(source) = body.source.filter(|s| !s.trim().is_empty()) {
        let settings = state.settings();
        if !settings.torrent_enabled {
            return error_response(
                StatusCode::BAD_REQUEST,
                "Torrent motoru kapalı. Ayarlardan açabilirsiniz.",
            );
        }
        let dir = settings.download_dir.clone();
        match state.torrent.list(&state.http(), &source, &dir).await {
            Ok(listing) => (StatusCode::OK, Json(listing)).into_response(),
            Err(err) => error_response(StatusCode::UNPROCESSABLE_ENTITY, err),
        }
    } else if let Some(id) = body.id {
        match body.files {
            Some(files) => match state.torrent.set_files(&state, &id, files).await {
                Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "ok": true }))).into_response(),
                Err(err) => error_response(StatusCode::BAD_REQUEST, err),
            },
            None => error_response(StatusCode::BAD_REQUEST, "files gerekli"),
        }
    } else {
        error_response(StatusCode::BAD_REQUEST, "source veya id gerekli")
    }
}

/// yt-dlp'yi indirip kurar. Uzun sürebilir; istemci makul bir zaman aşımı kullanmalı.
async fn install_ytdlp(State(state): State<Arc<AppState>>) -> Response {
    let app = state.app.clone();
    let client = state.http().clone();
    match crate::ytdlp::install(&app, &client, |_| {}).await {
        Ok(path) => {
            // Sonraki sürüm kontrolü taze sonucu görsün.
            crate::ytdlp::invalidate_version_cache();
            crate::ytdlp::invalidate_latest_cache();
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "ok": true,
                    "path": path.to_string_lossy().to_string(),
                })),
            )
                .into_response()
        }
        Err(err) => error_response(StatusCode::BAD_GATEWAY, err),
    }
}

async fn ytdlp_status(State(state): State<Arc<AppState>>) -> Response {
    let settings = state.settings();
    let status = crate::ytdlp::status(&state.app, &settings.ytdlp_path).await;
    (StatusCode::OK, Json(status)).into_response()
}

/// yt-dlp güncelleme kontrolü: kurulu sürüm + GitHub'daki son sürüm.
///
/// Ağ hatası 200 ile döner (yanıtın `error` alanında): istemci "kontrol
/// edilemedi" gösterebilsin, istek başarısız sayılıp tüm ayarlar bozulmasın.
async fn ytdlp_latest(State(state): State<Arc<AppState>>) -> Response {
    let settings = state.settings();
    let client = state.http().clone();
    let check = crate::ytdlp::check_update(&state.app, &client, &settings.ytdlp_path).await;
    (StatusCode::OK, Json(check)).into_response()
}

async fn index(State(state): State<Arc<AppState>>) -> Response {
    serve_static(&state, "index.html")
}

/// Statik dosyalar calisma aninda diskten okunur: `webapp/` gelistirme
/// dizininde ya da paket kaynaklarinda (`<kaynak>/webapp`) bulunur.
/// Aday köklerden `index.html` içeren ilk `webapp/` klasörünü seçer.
/// Saf fonksiyon: paket yolları değişince testle yakalanabilsin.
pub fn pick_webapp_dir(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates
        .iter()
        .find(|base| base.join("index.html").is_file())
        .cloned()
}

/// Statik dosyalar çalışma anında diskten okunur. Aranan yerler, sırayla:
/// 1. Paket kaynakları: `resource/webapp` (tauri `resources` hedefi)
/// 2. Paket kaynakları: `resource/_up_/webapp` (kaynak `src-tauri` dışındaysa
///    Tauri dosyaları `_up_` altına koyar — eski paketlerle uyumluluk)
/// 3. Geliştirme: çalışma dizini ve bir üstü (repo kökü)
fn webapp_dir(state: &AppState) -> PathBuf {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(resource) = state.app.path().resource_dir() {
        candidates.push(resource.join("webapp"));
        candidates.push(resource.join("_up_").join("webapp"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("webapp"));
            candidates.push(dir.join("_up_").join("webapp"));
        }
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    candidates.push(cwd.join("webapp"));
    candidates.push(cwd.join("..").join("webapp"));

    pick_webapp_dir(&candidates).unwrap_or_else(|| cwd.join("webapp"))
}

/// Statik web arayüzü için CSP. `webapp/index.html`/`app.js` inline betik
/// kullanmaz (yalnız `./app.js` modülü + `./styles.css`); bu yüzden script'e
/// `'unsafe-inline'` **verilmez**. `style-src`'e `unsafe-inline` bırakıldı:
/// `app.js` ilerleme çubuğu/`overflow` için `element.style` yazar.
pub const STATIC_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; font-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'";

/// Statik yanıtlara güvenlik başlıkları (H6): MIME koklamayı kapat, çerçevele,
/// CSP uygula.
pub fn add_static_security_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("DENY"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(STATIC_CSP),
    );
}

fn content_type_for(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "webmanifest" => "application/manifest+json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    }
}

/// İstenen yolu kök klasöre göre çözer. Kök dışına çıkabilecek isteklerde `None`.
///
/// `Path::join` Windows'ta mutlak yolu **ezer**: `root.join("C:/Windows/win.ini")`
/// kökü atlayıp o dosyayı verir. Bu yüzden '..' / '\' reddedilir **ve** her
/// bileşenin `Normal`/`CurDir` olduğu doğrulanır (sürücü öneki, UNC, kök dizin
/// bileşeni kabul edilmez).
fn resolve_static_path(root: &FsPath, requested: &str) -> Option<PathBuf> {
    let trimmed = requested.trim_start_matches('/');
    if trimmed.contains("..") || trimmed.contains('\\') {
        return None;
    }
    for component in FsPath::new(trimmed).components() {
        if !matches!(component, Component::Normal(_) | Component::CurDir) {
            return None;
        }
    }
    let candidate = if trimmed.is_empty() {
        root.join("index.html")
    } else {
        root.join(trimmed)
    };
    // Son savunma: gerçek yol (symlink'ler çözülmüş) kökün altında olmalı.
    if let (Ok(real_root), Ok(real)) = (
        std::fs::canonicalize(root),
        std::fs::canonicalize(&candidate),
    ) {
        if !real.starts_with(&real_root) {
            return None;
        }
    }
    Some(candidate)
}

fn serve_static(state: &AppState, requested: &str) -> Response {
    let root = webapp_dir(state);
    let Some(mut candidate) = resolve_static_path(&root, requested) else {
        return error_response(StatusCode::BAD_REQUEST, "geçersiz yol");
    };
    let trimmed = requested.trim_start_matches('/');
    if !candidate.is_file() {
        if trimmed.contains('.') {
            return error_response(StatusCode::NOT_FOUND, "bulunamadı");
        }
        candidate = root.join("index.html");
        if !candidate.is_file() {
            return error_response(
                StatusCode::NOT_FOUND,
                "web arayüzü bulunamadı (webapp/index.html)",
            );
        }
    }
    match std::fs::read(&candidate) {
        Ok(bytes) => {
            let mut response = Response::builder()
                .status(StatusCode::OK)
                .header(
                    header::CONTENT_TYPE,
                    content_type_for(candidate.to_string_lossy().as_ref()),
                )
                .header(header::CACHE_CONTROL, "no-cache")
                .body(Body::from(bytes))
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
            add_static_security_headers(response.headers_mut());
            response
        }
        Err(err) => error_response(StatusCode::NOT_FOUND, format!("okunamadı: {err}")),
    }
}

async fn static_file(State(state): State<Arc<AppState>>, Path(path): Path<String>) -> Response {
    serve_static(&state, &path)
}

// ---------------------------------------------------------------------------
// Yönlendirici
// ---------------------------------------------------------------------------

pub fn api_router(state: Arc<AppState>) -> Router {
    build_router(state)
}

/// Yakalama sunucusu (token'sız, `127.0.0.1`) için **dar** yönlendirici (G4).
///
/// Envanter (eklenti kodu, `extension/shared.js` tek `hydraFetch` kapısı):
/// - `GET /health` — `shared.js:165` (`hydraHealth`), çağıranlar
///   `background.js:176`, `options.js:54`.
/// - `POST /probe` — `shared.js:173` (`hydraProbe`), çağıranlar
///   `background.js:186`, `panel.js:555`.
/// - `POST /add` + eski `GET /add` — `shared.js:209` ve `shared.js:228`
///   (`hydraAdd`/`hydraAddLegacy`), çağıranlar `background.js:76,196`,
///   `panel.js:625`.
/// - `GET /settings` — `shared.js:232` (`hydraSettings`), çağıran
///   `panel.js:507` (paneldeki indirilecek klasör satırı).
///
/// Bu dört yol **dışındaki her şey** capture'da yoktur: indirme yönetimi
/// (pause/resume/cancel/sil, liste, SSE), ayar yazma/dışa-içe aktarma,
/// torrent yolları, bildirim/yt-dlp yolları ve webapp statikleri.
/// Eklenti bunlardan hiçbirine çağrı yapmaz (extension genelinde
/// `hydraFetch` dışından doğrudan `fetch(` yoktur). Tam yüzey yalnız
/// `api_router`da (web sunucusu) kalır; capture'da olmayan yola istek
/// 404/405 alır.
pub fn capture_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/probe", post(probe))
        .route("/add", get(add_get).post(add))
        .route("/settings", get(get_capture_settings))
        .with_state(state)
}

fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/health", get(health))
        .route("/downloads", get(list_downloads))
        .route("/events", get(events))
        .route("/probe", get(probe_get).post(probe))
        .route("/add", get(add_get).post(add))
        .route("/downloads/{id}/pause", post(pause))
        .route("/downloads/{id}/resume", post(resume))
        .route("/downloads/{id}/cancel", post(cancel))
        .route("/downloads/{id}", delete(remove))
        .route("/settings", get(get_settings).put(put_settings))
        .route("/settings/export", get(export_settings))
        .route("/settings/import", post(import_settings))
        .route("/torrents", post(add_torrent).get(list_torrents))
        .route("/torrent/files", post(torrent_files))
        .route("/torrent/upload", post(torrent_upload))
        .route("/notify/test", post(notify_test))
        .route("/ytdlp", get(ytdlp_status))
        .route("/ytdlp/latest", get(ytdlp_latest))
        .route("/ytdlp/install", post(install_ytdlp))
        .route("/assets/{*path}", get(static_file))
        .route("/{*path}", get(static_file))
        .with_state(state)
}
// ---------------------------------------------------------------------------
// Sunucu yasam dongusu
// ---------------------------------------------------------------------------

/// Yol token istiyor mu? **Varsayılan: evet.**
///
/// Yalnızca sağlık kontrolü ve gerçekten var olan statik dosyalar serbesttir.
/// Böylece yeni eklenen her API yolu otomatik olarak korunur; "prefix listesine
/// eklemeyi unuttum" sınıfı hatalar (ör. `/torrent/files`) oluşamaz.
fn needs_token(path: &str, webapp_root: &FsPath) -> bool {
    if path == "/health" {
        return false;
    }
    match resolve_static_path(webapp_root, path) {
        Some(file) => !file.is_file(),
        None => true,
    }
}

/// Authority'den host kısmını ayırır (portu atar). IPv6 köşeli ayraçlı
/// biçimde (`[::1]:6790`) ayraç içindeki adres host'tur; köşesiz IPv6 veya
/// tek noktalıda ilk `:` port ayırır. Geçersiz biçimde `None`.
fn host_part(authority: &str) -> Option<&str> {
    let authority = authority.trim();
    if authority.is_empty() {
        return None;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let end = rest.find(']')?;
        let after = &rest[end + 1..];
        // Ayraçtan sonra ya hiç port yok ya da yalnız `:port` gelmeli.
        if !after.is_empty()
            && !(after.starts_with(':')
                && after[1..].chars().all(|c| c.is_ascii_digit())
                && !after[1..].is_empty())
        {
            return None;
        }
        return Some(&rest[..end]);
    }
    // Köşesiz tek IPv6 bütün olarak IP olabilir; önce onu dene.
    if authority.parse::<IpAddr>().is_ok() {
        return Some(authority);
    }
    let name = authority.split(':').next()?;
    // Port kısmı (`:` sonrası) yalnız rakam içerebilir; aksi geçersizdir.
    if let Some((_, port)) = authority.split_once(':') {
        if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
    }
    Some(name)
}

fn ipv4_is_local(ip: std::net::Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 127 // 127.0.0.0/8 loopback
        || o[0] == 10 // 10.0.0.0/8 private
        || (o[0] == 172 && (16..=31).contains(&o[1])) // 172.16.0.0/12 private
        || (o[0] == 192 && o[1] == 168) // 192.168.0.0/16 private
        || (o[0] == 169 && o[1] == 254) // 169.254.0.0/16 link-local
}

fn ipv6_is_local(ip: std::net::Ipv6Addr) -> bool {
    if ip.is_loopback() {
        return true;
    }
    let seg = ip.segments();
    // fe80::/10 link-local, fc00::/7 unique-local.
    (seg[0] & 0xffc0) == 0xfe80 || (seg[0] & 0xfe00) == 0xfc00 || {
        // IPv4-mapped (::ffff:a.b.c.d): gömülü adres yerel mi?
        seg[0] == 0
            && seg[1] == 0
            && seg[2] == 0
            && seg[3] == 0
            && seg[4] == 0
            && seg[5] == 0xffff
            && ipv4_is_local(std::net::Ipv4Addr::new(
                (seg[6] >> 8) as u8,
                seg[6] as u8,
                (seg[7] >> 8) as u8,
                seg[7] as u8,
            ))
    }
}

/// Host kısmı (port atılmış, köşeli ayraçsız) yerel/LAN adlarından biri mi?
/// `lan`: `lan_addresses()` çıktısı gibi makinenin gerçek adresleri; birebir
/// eşleşme de kabul edilir (ör. genel IP'ye bağlı makine).
pub fn host_part_trusted(host_part: &str, lan: &[String]) -> bool {
    let name = host_part.trim().trim_end_matches('.').to_ascii_lowercase();
    if name.is_empty() {
        return false;
    }
    if let Ok(ip) = name.parse::<IpAddr>() {
        let local = match ip {
            IpAddr::V4(v4) => ipv4_is_local(v4),
            IpAddr::V6(v6) => ipv6_is_local(v6),
        };
        if local {
            return true;
        }
        return lan.iter().any(|a| {
            a.trim()
                .trim_matches(|c| c == '[' || c == ']')
                .eq_ignore_ascii_case(&name)
        });
    }
    if name == "localhost" || name.ends_with(".local") {
        return true;
    }
    lan.iter().any(|a| a.trim().eq_ignore_ascii_case(&name))
}

/// Host allowlist'i (H2): yalnız yerel/LAN host kabul edilir. Bilinmeyen
/// genel ad (DNS rebinding'de saldırganın `evil.com`'u) reddedilir.
pub fn host_allowed(host: &str, lan: &[String]) -> bool {
    match host_part(host) {
        Some(part) => host_part_trusted(part, lan),
        None => false,
    }
}

/// `Origin` başlığı bu sunucu için kabul edilebilir mi?
///
/// Tarayıcı `Origin`'i sayfa tarafından değiştirilemez; bu yüzden rastgele bir
/// web sitesinin `fetch("http://127.0.0.1:6712/add", ...)` çağrısı (localhost
/// CSRF) burada durur. Eklenti (`chrome-extension://`, `moz-extension://`) ve
/// tarayıcı dışı istemciler (Origin yok) serbesttir.
///
/// H2 (DNS rebinding): aynı-authority tek başına yetmez — saldırgan kendi
/// alan adını `127.0.0.1`'e çözerse `Origin == Host` olabilir. Bu yüzden
/// Host ayrıca allowlist'ten geçmeli (`host_allowed`); genel ad reddedilir.
pub fn origin_allowed(origin: Option<&str>, host: Option<&str>) -> bool {
    let Some(origin) = origin.map(str::trim).filter(|o| !o.is_empty()) else {
        // Origin yok: curl, eklenti arka planı, Tauri arayüzü.
        return true;
    };
    let lower = origin.to_ascii_lowercase();
    if lower == "null" {
        // Sandbox iframe / data: URL — kaynağı belli değil, güvenme.
        return false;
    }
    for scheme in [
        "chrome-extension://",
        "moz-extension://",
        "safari-web-extension://",
        "safari-extension://",
    ] {
        if lower.starts_with(scheme) {
            return true;
        }
    }
    // http(s): yalnız aynı köken (Host ile aynı authority) kabul edilir.
    let Some(rest) = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
    else {
        return false;
    };
    let origin_authority = rest.split('/').next().unwrap_or("");
    let Some(host) = host.map(str::trim).filter(|h| !h.is_empty()) else {
        return false;
    };
    if !origin_authority.eq_ignore_ascii_case(host) {
        return false;
    }
    // H2: aynı-authority yetmez; Host yerel/LAN olmalı (rebinding koruması).
    // Önce LAN listesi olmadan dene (127.0.0.1/localhost/private yaygın yol);
    // tutmazsa makinenin gerçek adresleriyle birebir eşleşmeye bak.
    host_allowed(host, &[]) || host_allowed(host, &lan_addresses())
}

fn origin_guard(
    req: Request<Body>,
    next: Next,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Response> + Send>> {
    Box::pin(async move {
        let origin = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok());
        let host = req
            .headers()
            .get(header::HOST)
            .and_then(|v| v.to_str().ok());
        if !origin_allowed(origin, host) {
            return error_response(
                StatusCode::FORBIDDEN,
                "bu kaynaktan gelen istek kabul edilmiyor",
            );
        }
        next.run(req).await
    })
}

/// Yonlendiriciye Origin korumasini uygular (yakalama + web sunucusu ortak).
///
/// Yakalama sunucusu `127.0.0.1`'de ve **token'siz** calisir; korunmazsa
/// kullanicinin ziyaret ettigi herhangi bir web sayfasi `fetch` ile indirme
/// ekleyebilir/ayarlari degistirebilir (localhost CSRF). Bu yuzden iki sunucu da
/// ayni korumayi kullanir.
pub fn with_origin_guard(router: Router) -> Router {
    router.layer(middleware::from_fn(origin_guard))
}

/// Token karşılaştırması: **sabit zamanlı**.
///
/// `==` erken çıkış yapar; yanıt süresinden doğru token'ın öneki öğrenilebilir
/// (timing side-channel). Burada uzunluk ve tüm baytlar her durumda işlenir.
pub fn token_matches(expected: &str, candidate: &str) -> bool {
    let a = expected.as_bytes();
    let b = candidate.as_bytes();
    // Uzunluk farkı erken döner (token uzunluğu gizli değil, /settings'te görünür).
    if a.len() != b.len() {
        // Yine de sabit iş yapalım: farklı uzunlukta da tüm baytları gez.
        let mut diff = 1u8;
        for i in 0..a.len().max(b.len()) {
            let x = a.get(i).copied().unwrap_or(0);
            let y = b.get(i).copied().unwrap_or(0);
            diff |= x ^ y;
        }
        return diff == 0;
    }
    let mut diff = 0u8;
    for i in 0..a.len() {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// Başarısız token denemeleri için kayan pencere hız sınırı.
///
/// Token kaba kuvvetini yavaşlatır. Yalnız **başarısız** denemeler sayılır;
/// doğru token'la çalışan istemci hiç etkilenmez.
#[derive(Debug)]
pub struct AuthLimiter {
    /// (zaman, adres) kayıtları; pencere dışına çıkanlar temizlenir.
    failures: std::sync::Mutex<std::collections::VecDeque<std::time::Instant>>,
    max_failures: usize,
    window: std::time::Duration,
}

impl AuthLimiter {
    pub fn new(max_failures: usize, window: std::time::Duration) -> Self {
        Self {
            failures: std::sync::Mutex::new(std::collections::VecDeque::new()),
            max_failures,
            window,
        }
    }

    /// Varsayılan: 10 dakikada 20 başarısız deneme.
    pub fn default_policy() -> Self {
        Self::new(20, std::time::Duration::from_secs(600))
    }

    /// Şu an istek kabul edilebilir mi?
    pub fn allowed(&self) -> bool {
        let now = std::time::Instant::now();
        let mut guard = self.failures.lock().unwrap();
        while guard
            .front()
            .is_some_and(|t| now.duration_since(*t) > self.window)
        {
            guard.pop_front();
        }
        guard.len() < self.max_failures
    }

    /// Başarısız deneme kaydet.
    pub fn record_failure(&self) {
        let mut guard = self.failures.lock().unwrap();
        guard.push_back(std::time::Instant::now());
        // Sınırsız büyümesin.
        while guard.len() > self.max_failures * 4 {
            guard.pop_front();
        }
    }

    /// Başarılı giriş: sayaç sıfırlanır (meşru istemci engellenmesin).
    pub fn record_success(&self) {
        self.failures.lock().unwrap().clear();
    }
}

fn auth_middleware(
    token: String,
    webapp_root: PathBuf,
    limiter: Arc<AuthLimiter>,
) -> impl Fn(
    Request<Body>,
    Next,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Response> + Send>>
       + Clone {
    move |request: Request<Body>, next: Next| {
        let token = token.clone();
        let root = webapp_root.clone();
        let limiter = limiter.clone();
        Box::pin(async move {
            if token.is_empty() {
                // Token yok: kurulum kolaylığı için açık, ama arayüz uyarı gösterir.
                return next.run(request).await;
            }
            let path = request.uri().path().to_string();
            if !needs_token(&path, &root) {
                return next.run(request).await;
            }
            if !limiter.allowed() {
                return error_response(
                    StatusCode::TOO_MANY_REQUESTS,
                    "çok fazla başarısız deneme; birkaç dakika sonra tekrar dene",
                );
            }
            let header_candidate = request
                .headers()
                .get("x-hydra-token")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let query_candidate = request
                .uri()
                .query()
                .and_then(|q| {
                    q.split('&').find_map(|pair| {
                        let mut parts = pair.splitn(2, '=');
                        (parts.next() == Some("token")).then(|| parts.next().unwrap_or(""))
                    })
                })
                .unwrap_or("");
            let ok = (!header_candidate.is_empty() && token_matches(&token, header_candidate))
                || (!query_candidate.is_empty() && token_matches(&token, query_candidate));
            if ok {
                limiter.record_success();
                next.run(request).await
            } else {
                limiter.record_failure();
                error_response(StatusCode::UNAUTHORIZED, "geçersiz token")
            }
        })
    }
}

fn cors(
    req: Request<Body>,
    next: Next,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Response> + Send>> {
    Box::pin(async move {
        if req.method() == axum::http::Method::OPTIONS {
            let mut preflight = StatusCode::NO_CONTENT.into_response();
            add_cors_headers(preflight.headers_mut());
            return preflight;
        }
        let mut response = next.run(req).await;
        add_cors_headers(response.headers_mut());
        response
    })
}

fn add_cors_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("content-type, x-hydra-token"),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("600"),
    );
}

/// Adrese bağlanır; port yeni bırakılmışsa kısa süre yeniden dener.
///
/// Neden: ayarlar değişince (`HTTP → HTTPS`, port değişimi) eski dinleyici
/// kapanırken Windows portu birkaç yüz ms daha "kullanımda" gösterebiliyor.
/// Tek denemede başarısız olmak, kullanıcıya "başlatılamadı" hatası olarak
/// yansıyordu; 3 saniyelik pencere bunu pratikte ortadan kaldırıyor.
///
/// `SO_REUSEADDR` **kullanılmıyor**: Windows'ta aynı portu başka bir sürecin
/// ele geçirmesine izin verir.
async fn bind_with_retry(addr: SocketAddr) -> Result<std::net::TcpListener, String> {
    const ATTEMPTS: u32 = 30;
    let mut last = String::new();
    for attempt in 0..ATTEMPTS {
        match std::net::TcpListener::bind(addr) {
            Ok(listener) => {
                listener
                    .set_nonblocking(true)
                    .map_err(|e| format!("Dinleyici ayarlanamadı: {e}"))?;
                return Ok(listener);
            }
            Err(err) => {
                last = err.to_string();
                if attempt + 1 < ATTEMPTS {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        }
    }
    Err(format!(
        "Sunucu {addr} üzerinde başlatılamadı ({ATTEMPTS} deneme): {last}"
    ))
}

async fn serve(
    state: Arc<AppState>,
    bind: String,
    port: u16,
    token: Option<String>,
    tls: bool,
) -> Result<WebHandle, String> {
    let ip: IpAddr = bind
        .parse()
        .map_err(|_| format!("Geçersiz dinleme adresi: {bind}"))?;
    let addr = SocketAddr::new(ip, port);

    // Statik kok: token korumasinin "hangi yol serbest" karari icin gerekli.
    let webapp_root = webapp_dir(&state);
    // Token kaba kuvvetini yavaslat (10 dk / 20 basarisiz deneme).
    let auth_limiter = Arc::new(AuthLimiter::default_policy());
    // Katman sirasi (dis -> ic): origin_guard, cors, auth, router.
    let mut router = api_router(state.clone()).layer(middleware::from_fn(auth_middleware(
        token.clone().unwrap_or_default(),
        webapp_root,
        auth_limiter,
    )));
    router = router.layer(middleware::from_fn(cors));
    router = with_origin_guard(router);

    let (tx, rx) = oneshot::channel::<()>();

    if tls {
        // Sertifika: `<app_data>/tls/`. LAN adresleri degisirse yenilenir.
        let store = crate::tls::StoredTls::in_dir(&state.tls_dir());
        let names = crate::tls::CertNames::local(&crate::web::lan_addresses());
        let (cert_pem, key_pem, regenerated) = store.ensure(&names)?;
        if regenerated {
            eprintln!(
                "[hydra] TLS sertifikası üretildi: {}",
                store.cert_path.display()
            );
        }
        let config = crate::tls::rustls_config(&cert_pem, &key_pem).await?;
        // Bind **burada**: hata olursa çağırana döner. Daha önce `axum_server::bind_rustls`
        // kullanılıyordu; bind hatası spawn edilen task içinde kalıp yutuluyordu ve
        // HTTPS sessizce hiç açılmıyordu.
        let listener = bind_with_retry(addr).await?;
        let actual_port = listener
            .local_addr()
            .map_err(|e| format!("Adres okunamadı: {e}"))?
            .port();
        let task = tokio::spawn(async move {
            let handle = axum_server::Handle::new();
            let shutdown = handle.clone();
            tokio::spawn(async move {
                let _ = rx.await;
                shutdown.graceful_shutdown(Some(std::time::Duration::from_secs(2)));
            });
            let server = axum_server::from_tcp_rustls(listener, config)
                .handle(handle)
                .serve(router.into_make_service());
            if let Err(err) = server.await {
                eprintln!("[hydra] HTTPS sunucusu durdu: {err}");
            }
        });
        return Ok(WebHandle {
            port: actual_port,
            tls: true,
            shutdown: Some(tx),
            task,
        });
    }

    let listener = bind_with_retry(addr).await?;
    let listener = tokio::net::TcpListener::from_std(listener)
        .map_err(|e| format!("Dinleyici hazırlanamadı: {e}"))?;
    let actual_port = listener
        .local_addr()
        .map_err(|e| format!("Adres okunamadı: {e}"))?
        .port();

    let task = tokio::spawn(async move {
        let server = axum::serve(listener, router).with_graceful_shutdown(async {
            let _ = rx.await;
        });
        if let Err(err) = server.await {
            eprintln!("[hydra] web sunucusu durdu: {err}");
        }
    });
    Ok(WebHandle {
        port: actual_port,
        tls: false,
        shutdown: Some(tx),
        task,
    })
}

/// Web sunucusunu (gerekirse) yeniden baslatir.
pub async fn restart_web(state: &Arc<AppState>, settings: &Settings) -> Result<(), String> {
    let previous = state.web.lock().unwrap().take();
    drop(previous);
    if !settings.web_enabled {
        return Ok(());
    }
    let handle = serve(
        state.clone(),
        settings.web_bind.clone(),
        settings.web_port,
        Some(settings.web_token.clone()),
        settings.web_tls,
    )
    .await?;
    *state.web.lock().unwrap() = Some(handle);
    Ok(())
}

pub async fn restart_from_settings(state: &Arc<AppState>) -> Result<(), String> {
    let settings = state.settings();
    restart_web(state, &settings).await
}

pub fn lan_addresses() -> Vec<String> {
    // UDP soketi ile varsayilan arayuz IP'sini ogren (paket gondermez).
    let mut out = Vec::new();
    if let Ok(socket) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if socket.connect("8.8.8.8:80").is_ok() {
            if let Ok(local) = socket.local_addr() {
                out.push(local.ip().to_string());
            }
        }
    }
    out
}

pub fn status(state: &AppState) -> WebStatus {
    let guard = state.web.lock().unwrap();
    let settings = state.settings();
    let running = guard.is_some();
    let tls = guard.as_ref().map(|h| h.tls).unwrap_or(settings.web_tls);
    let port = guard.as_ref().map(|h| h.port).unwrap_or(settings.web_port);
    let scheme = if tls { "https" } else { "http" };
    let host = if settings.web_bind == "0.0.0.0" || settings.web_bind.is_empty() {
        lan_addresses()
            .into_iter()
            .next()
            .unwrap_or_else(|| "127.0.0.1".into())
    } else {
        settings.web_bind.clone()
    };
    let url = running.then(|| format!("{scheme}://{host}:{port}"));
    let lan_urls = if running {
        lan_addresses()
            .into_iter()
            .map(|ip| format!("{scheme}://{ip}:{port}"))
            .collect()
    } else {
        Vec::new()
    };
    WebStatus {
        enabled: settings.web_enabled,
        running,
        port,
        bind: settings.web_bind,
        url,
        lan_urls,
        token_required: !settings.web_token.is_empty(),
        tls,
    }
}

/// Web adresi icin QR kod (SVG data URI). Telefonla eslesme icin.
pub fn qr_svg_data_uri(text: &str) -> Result<String, String> {
    use base64::Engine;
    let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M)
        .map_err(|e| format!("QR üretilemedi: {e}"))?;
    let svg = code
        .render::<qrcode::render::svg::Color>()
        .min_dimensions(220, 220)
        .dark_color(qrcode::render::svg::Color("#0b1320"))
        .light_color(qrcode::render::svg::Color("#ffffff"))
        .build();
    let encoded = base64::engine::general_purpose::STANDARD.encode(svg.as_bytes());
    Ok(format!("data:image/svg+xml;base64,{encoded}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ornek_sorgu() -> AddQuery {
        AddQuery {
            url: "https://ornek.test/dosya.bin".into(),
            filename: None,
            dir: None,
            referer: None,
            cookie: None,
            format: None,
            media: None,
            speed_limit_kbps: None,
            connections: None,
            start_paused: None,
            not_before: None,
            proxy_url: None,
        }
    }

    #[test]
    fn get_add_sorgu_alanlari_cozulur() {
        let mut q = ornek_sorgu();
        q.speed_limit_kbps = Some("512".into());
        q.connections = Some("4".into());
        q.start_paused = Some("true".into());
        assert_eq!(add_query_scalars(&q), Ok((Some(512), Some(4), true)));

        let mut q = ornek_sorgu();
        q.speed_limit_kbps = Some("hizli".into());
        assert!(
            add_query_scalars(&q).is_err(),
            "çözülemez sayı reddedilmeli"
        );

        let mut q = ornek_sorgu();
        q.connections = Some("4.5".into());
        assert!(add_query_scalars(&q).is_err());

        let mut q = ornek_sorgu();
        q.start_paused = Some("belki".into());
        assert!(add_query_scalars(&q).is_err());

        // Alan yoksa varsayılanlar (küresel ayar / false).
        assert_eq!(add_query_scalars(&ornek_sorgu()), Ok((None, None, false)));
    }

    #[test]
    fn sorgu_bayragi_okunur() {
        for truthy in ["1", "true", "TRUE", " yes ", "on"] {
            assert!(flag_truthy(truthy), "'{truthy}' doğru olmalı");
        }
        for falsy in ["", "0", "false", "hayir", "off", "2"] {
            assert!(!flag_truthy(falsy), "'{falsy}' yanlış olmalı");
        }
    }

    /// Regresyon riski: dışa aktarma bayrağı `token` adını taşısaydı
    /// **kimlik doğrulama** token'ıyla çakışır ve istek 400 dönerdi.
    #[test]
    fn disa_aktarma_bayragi_auth_tokeniyla_cakismaz() {
        // ?token=<auth>&includeToken=1 → auth token ayrı, bayrak ayrı.
        let with_flag = ExportQuery {
            include_token: Some("1".into()),
        };
        assert!(flag_truthy(
            with_flag.include_token.as_deref().unwrap_or("")
        ));

        // Yalnız auth token'ı varsa bayrak yok → token dosyaya yazılmaz.
        let only_auth = ExportQuery {
            include_token: None,
        };
        assert!(!only_auth
            .include_token
            .as_deref()
            .map(flag_truthy)
            .unwrap_or(false));
    }

    #[test]
    fn qr_uretilir() {
        let uri = qr_svg_data_uri("http://192.168.1.20:6790?token=abc").unwrap();
        assert!(uri.starts_with("data:image/svg+xml;base64,"));
        assert!(uri.len() > 500);
    }

    /// Regresyon: `web_tls` bir kez yeniden başlatma koşulunda eksikti; HTTPS
    /// açılıyor, ayar kaydediliyor ama sunucu düz HTTP servis etmeye devam ediyordu.
    #[test]
    fn web_ayarlarindan_herhangi_biri_degisince_yeniden_baslatilir() {
        let base = Settings::default();
        assert!(
            !web_restart_needed(&base, &base),
            "degisiklik yoksa yeniden baslatma yok"
        );

        let mut tls = base.clone();
        tls.web_tls = true;
        assert!(
            web_restart_needed(&base, &tls),
            "web_tls degisimi yeniden baslatir"
        );

        let mut port = base.clone();
        port.web_port = 6791;
        assert!(web_restart_needed(&base, &port));

        let mut bind = base.clone();
        bind.web_bind = "127.0.0.1".into();
        assert!(web_restart_needed(&base, &bind));

        let mut token = base.clone();
        token.web_token = "abc".into();
        assert!(web_restart_needed(&base, &token));

        let mut enabled = base.clone();
        enabled.web_enabled = !base.web_enabled;
        assert!(web_restart_needed(&base, &enabled));

        // Alakasiz ayar yeniden baslatma tetiklememeli (gereksiz kesinti olmasin).
        let mut downloads = base.clone();
        downloads.max_concurrent += 1;
        assert!(!web_restart_needed(&base, &downloads));
    }

    #[test]
    fn webapp_dizini_adaylardan_seciliir() {
        let temp = tempfile::tempdir().unwrap();
        let bos = temp.path().join("bos");
        std::fs::create_dir_all(&bos).unwrap();
        // Hicbir adayda index.html yoksa None.
        assert!(pick_webapp_dir(std::slice::from_ref(&bos)).is_none());

        let dolu = temp.path().join("webapp");
        std::fs::create_dir_all(&dolu).unwrap();
        std::fs::write(dolu.join("index.html"), b"<html></html>").unwrap();
        // Ikinci aday dolu; ilk bos oldugu icin ikincisi secilmeli.
        assert_eq!(pick_webapp_dir(&[bos, dolu.clone()]), Some(dolu));
    }

    /// Token sabit zamanli karsilastirilir (timing side-channel).
    #[test]
    fn token_sabit_zamanli_karsilastirilir() {
        assert!(token_matches("abc123", "abc123"));
        assert!(!token_matches("abc123", "abc124"));
        assert!(!token_matches("abc123", "abc12"));
        assert!(!token_matches("abc123", ""));
        // Bos token hicbir seyle eslesmemeli.
        assert!(!token_matches("", "x"));
        // Uzun token: farkli uzunluk da reddedilir, panik yok.
        let long = "a".repeat(64);
        assert!(token_matches(&long, &long));
        assert!(!token_matches(&long, &format!("{}b", "a".repeat(63))));
    }

    #[test]
    fn auth_hiz_siniri_basarisiz_denemeleri_sayar() {
        let limiter = AuthLimiter::new(3, std::time::Duration::from_secs(60));
        assert!(limiter.allowed());
        limiter.record_failure();
        limiter.record_failure();
        assert!(limiter.allowed(), "2/3 denemede hala izinli");
        limiter.record_failure();
        assert!(!limiter.allowed(), "3. basarisiz denemeden sonra engelli");
        // Dogru token gelince sayac sifirlanir.
        limiter.record_success();
        assert!(limiter.allowed());
    }

    #[test]
    fn auth_hiz_siniri_pencere_disarini_temizler() {
        // Cok kisa pencere: eski kayitlar dusmeli.
        let limiter = AuthLimiter::new(2, std::time::Duration::from_millis(30));
        limiter.record_failure();
        limiter.record_failure();
        assert!(!limiter.allowed());
        std::thread::sleep(std::time::Duration::from_millis(60));
        assert!(
            limiter.allowed(),
            "pencere disina cikan kayitlar sayilmamali"
        );
    }

    /// Guvenlik: token korumasi **varsayilan olarak her yolu** kapsar.
    /// Yalniz `/health` ve gercekten var olan statik dosyalar serbesttir; eski
    /// "prefix listesi" yaklasiminda `/torrent/files` ve `/notify/test`
    /// korumasiz kaliyordu (gercek acik, kapatildi).
    #[test]
    fn token_varsayilan_olarak_her_yolu_korur() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("webapp");
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(root.join("index.html"), b"<html></html>").unwrap();
        std::fs::write(root.join("app.js"), b"x").unwrap();
        std::fs::write(root.join("styles.css"), b"x").unwrap();
        std::fs::write(root.join("assets/i.js"), b"x").unwrap();

        // Serbest: saglik + gercek statik dosyalar.
        for serbest in [
            "/health",
            "/",
            "/index.html",
            "/app.js",
            "/assets/i.js",
            "/styles.css",
        ] {
            assert!(!needs_token(serbest, &root), "serbest olmali: {serbest}");
        }

        // Korumali: tum API yollari (eskiden korumasiz kalanlar dahil).
        for korumali in [
            "/downloads",
            "/settings",
            "/settings/export",
            "/settings/import",
            "/probe",
            "/add",
            "/torrents",
            "/torrent/files",
            "/torrent/upload",
            "/notify/test",
            "/ytdlp",
            "/ytdlp/install",
            "/ytdlp/latest",
            "/events",
            "/yeni/gelecek/uc",
            "/olmayan-dosya.txt",
        ] {
            assert!(needs_token(korumali, &root), "token istemeli: {korumali}");
        }
    }

    #[test]
    fn origin_kontrolu_web_sayfasini_engeller() {
        // Tarayici disi istemciler ve eklentiler serbest.
        assert!(origin_allowed(None, Some("127.0.0.1:6712")));
        assert!(origin_allowed(
            Some("chrome-extension://abcdefghijklmnop"),
            Some("127.0.0.1:6712")
        ));
        assert!(origin_allowed(
            Some("moz-extension://1111-2222"),
            Some("127.0.0.1:6712")
        ));
        // Ayni kokun (web arayuzu kendisi).
        assert!(origin_allowed(
            Some("http://192.168.1.10:6790"),
            Some("192.168.1.10:6790")
        ));
        // Rastgele web sitesi -> localhost CSRF denemesi engellenir.
        for kotu in [
            "https://evil.example",
            "http://localhost:3000",
            "http://127.0.0.1:6790", // farkli port = farkli kokun
            "http://192.168.1.10:6791",
            "null",
            "file://",
            "data:text/html,x",
        ] {
            assert!(
                !origin_allowed(Some(kotu), Some("127.0.0.1:6712")),
                "engellenmeli: {kotu}"
            );
        }
        // Kendi kokunu (Host ile ayni) kabul edilir: web arayuzu kendi API'sini cagirir.
        assert!(origin_allowed(
            Some("http://127.0.0.1:6712"),
            Some("127.0.0.1:6712")
        ));
        // Host yoksa http(s) kaynagi guvenilmez.
        assert!(!origin_allowed(Some("http://127.0.0.1:6712"), None));
    }

    /// H2: DNS rebinding — saldırgan alan adı `Origin == Host` olsa bile
    /// Host allowlist'ten geçemez (genel ad reddedilir).
    #[test]
    fn origin_dns_rebinding_ve_genel_host_reddedilir() {
        // Rebinding: evil.com 127.0.0.1'e çözülür; Origin ve Host aynı ama genel ad.
        assert!(!origin_allowed(
            Some("http://evil.com:6712"),
            Some("evil.com:6712")
        ));
        assert!(!origin_allowed(Some("https://evil.com"), Some("evil.com")));
        assert!(!origin_allowed(
            Some("http://8.8.8.8:6790"),
            Some("8.8.8.8:6790")
        ));
        assert!(!origin_allowed(
            Some("http://sub.evil.com:6790"),
            Some("sub.evil.com:6790")
        ));
        // Sahte ".local" öneki değil gerçek son ek gerekir.
        assert!(!origin_allowed(
            Some("http://evil.local.evil.com:6790"),
            Some("evil.local.evil.com:6790")
        ));
    }

    #[test]
    fn host_allowlist_yerel_ve_lan_kabul_eder() {
        for iyi in [
            "localhost",
            "localhost:6790",
            "LOCALHOST:6790",
            "127.0.0.1:6712",
            "127.5.0.1:6712",
            "[::1]:6790",
            "::1",
            "10.0.0.5:6790",
            "172.16.0.9:6790",
            "172.31.255.255:6790",
            "192.168.1.10:6790",
            "169.254.1.2:6790",
            "fe80::1",
            "[fe80::1]:6790",
            "fd00::1",
            "[::ffff:192.168.1.10]:6790",
            "nas.local:6790",
            "mask.localin.local",
        ] {
            assert!(host_allowed(iyi, &[]), "kabul etmeli: {iyi}");
        }
        for kotu in [
            "evil.com",
            "evil.com:6790",
            "8.8.8.8",
            "8.8.8.8:6790",
            "172.32.0.1:6790", // 172.16/12 disi
            "192.169.1.1:6790",
            "11.0.0.1:6790",
            "[2001:4860:4860::8888]:6790",
            "localhost.evil.com:6790",
            "evillocal",
            "evil.local.evil.com",
            "",
            "[::1",
            "[::1]293",
            "host:abc",
            "host:",
        ] {
            assert!(!host_allowed(kotu, &[]), "reddetmeli: {kotu}");
        }
        // LAN adresiyle birebir eşleşme (genel IP'deki makine) kabul edilir.
        let lan = vec!["203.0.113.5".to_string()];
        assert!(host_allowed("203.0.113.5:6790", &lan));
        assert!(!host_allowed("203.0.113.6:6790", &lan));
        // origin_allowed üzerinden de LAN/private/localhost akışı aynen çalışır.
        assert!(origin_allowed(
            Some("http://localhost:6790"),
            Some("localhost:6790")
        ));
        assert!(origin_allowed(
            Some("http://[::1]:6790"),
            Some("[::1]:6790")
        ));
        assert!(origin_allowed(
            Some("http://nas.local:6790"),
            Some("nas.local:6790")
        ));
        // Eklenti şeması yolu değişmedi: Host'a bakmadan kabul.
        assert!(origin_allowed(
            Some("chrome-extension://abcdefghijklmnop"),
            Some("evil.com:6712")
        ));
    }

    /// H6: statik yanıt güvenlik başlıkları.
    #[test]
    fn statik_yanit_guvenlik_basliklari_tasir() {
        let mut headers = HeaderMap::new();
        add_static_security_headers(&mut headers);
        assert_eq!(
            headers
                .get("x-content-type-options")
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            headers.get("x-frame-options").and_then(|v| v.to_str().ok()),
            Some("DENY")
        );
        let csp = headers
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok())
            .expect("CSP olmali");
        assert!(csp.contains("default-src 'self'"), "CSP: {csp}");
        assert!(csp.contains("frame-ancestors 'none'"), "CSP: {csp}");
        assert!(csp.contains("script-src 'self'"), "script self: {csp}");
        assert!(
            !csp.contains("script-src 'self' 'unsafe-inline'"),
            "inline script CSP'de olmamali: {csp}"
        );
    }

    #[test]
    fn yakalama_sunucusu_da_origin_korumali() {
        // Yakalama sunucusu 127.0.0.1'de ve token'siz; korunmazsa ziyaret edilen
        // herhangi bir sayfa fetch ile indirme ekleyebilirdi. capture.rs
        // `with_origin_guard` kullanmali.
        let src = include_str!("capture.rs");
        assert!(
            src.contains("with_origin_guard"),
            "capture.rs Origin korumasini uygulamali"
        );
    }

    /// Güvenlik (H3): yakalama sunucusu token'sız çalışır; ayar **yazamamalı**.
    /// `AppState` birim testte kurulamadığı için (Tauri `AppHandle` ister)
    /// rota envanteri kaynak üzerinden denetlenir: capture tam yönlendiriciyi
    /// kullanmaz; `capture_router` gövdesi yalnız eklentinin kullandığı
    /// dört yolu sunar (G4). Kayıtlı olmayan yola istek axum'da 404/405
    /// alır. Web sunucusu tam yönlendiriciyi kullanmaya devam eder.
    #[test]
    fn yakalama_yonlendiricisi_ayar_yazma_yollarini_icermez() {
        let capture_src = include_str!("capture.rs");
        assert!(
            capture_src.contains("web::capture_router"),
            "capture.rs kisitli yakalama yonlendiricisini kullanmali"
        );
        assert!(
            !capture_src.contains("web::api_router("),
            "capture tam API yonlendiricisini kullanmamali"
        );

        let src = include_str!("web.rs");
        assert!(
            src.contains("pub fn capture_router"),
            "web.rs capture_router sunmali"
        );
        assert!(
            src.contains("pub fn api_router"),
            "api_router tam kurulumu korumali (web sunucusu ayar yazabilmeli)"
        );
        // İğne parçalı yazılır: testin kendi metni de dosyada geçtiği için
        // düz metin araması kendini yakalar.
        let eski_cagri = concat!("build_router(state, ", "true)");
        assert!(
            !src.contains(eski_cagri),
            "capture tam kurulumu kullanmamali (G4 dar yonetici)"
        );
        // PUT yalniz tam yonlendiricide; capture'da yalniz GET /settings.
        assert!(
            src.contains("get(get_settings).put(put_settings)"),
            "PUT /settings tam yonlendiricide kalmali"
        );
        assert!(
            src.contains(".route(\"/settings/import\", post(import_settings))"),
            "POST /settings/import tam yonlendiricide kalmali"
        );
    }

    /// G4: capture köprüsü eklentinin gerçek kullanımına daraltıldı.
    ///
    /// Eklenti envanteri (`extension/shared.js`): `GET /health`,
    /// `POST /probe`, `POST /add` (+ eski `GET /add`), `GET /settings`.
    /// Aşağıdaki yolların hiçbiri eklenti kodunda çağrılmaz; capture
    /// gövdesinde yer almamalı, tam yönlendiricide ise aynen kalmalıdır.
    #[test]
    fn yakalama_yonlendiricisi_eklenti_disi_yollari_icermez() {
        let src = include_str!("web.rs");
        let start = src
            .find("pub fn capture_router")
            .expect("capture_router bulunmali");
        let end = src[start..]
            .find("\nfn build_router")
            .map(|i| start + i)
            .expect("capture_router govdesi build_router oncesinde bitmeli");
        let capture_body = &src[start..end];

        // Izinli dort yol capture'da olmali.
        for allowed in [
            ".route(\"/health\", get(health))",
            ".route(\"/probe\", post(probe))",
            ".route(\"/add\", get(add_get).post(add))",
            ".route(\"/settings\", get(get_capture_settings))",
        ] {
            assert!(
                capture_body.contains(allowed),
                "capture izinli yolu icermeli: {allowed}"
            );
        }

        // Eklentinin kullanmadigi her yol capture govdesinde yasak;
        // ayni yol tam yonlendiricide (dosyanin geri kalaninda) olmali.
        for forbidden in [
            ".route(\"/\", get(index))",
            ".route(\"/downloads\", get(list_downloads))",
            ".route(\"/events\", get(events))",
            "probe_get",
            ".route(\"/downloads/{id}/pause\", post(pause))",
            ".route(\"/downloads/{id}/resume\", post(resume))",
            ".route(\"/downloads/{id}/cancel\", post(cancel))",
            ".route(\"/downloads/{id}\", delete(remove))",
            "put_settings",
            ".route(\"/settings/export\", get(export_settings))",
            "import_settings",
            ".route(\"/torrents\"",
            ".route(\"/torrent/files\", post(torrent_files))",
            ".route(\"/torrent/upload\", post(torrent_upload))",
            ".route(\"/notify/test\", post(notify_test))",
            ".route(\"/ytdlp\", get(ytdlp_status))",
            ".route(\"/ytdlp/latest\", get(ytdlp_latest))",
            ".route(\"/ytdlp/install\", post(install_ytdlp))",
            ".route(\"/assets/{*path}\", get(static_file))",
            ".route(\"/{*path}\", get(static_file))",
        ] {
            assert!(
                !capture_body.contains(forbidden),
                "capture kullanilmayan yolu icermemeli: {forbidden}"
            );
            assert!(
                src.contains(forbidden),
                "yol tam yonlendiricide kalmali: {forbidden}"
            );
        }
    }

    /// R4: capture DTO yalnız panelin okuduğu `downloadDir`'i taşır;
    /// `webToken`/`proxyUrl` gibi sırlar capture gövdesine girmez.
    #[test]
    fn capture_ayar_dto_sadece_download_dir_tasir() {
        let settings = Settings {
            download_dir: PathBuf::from("C:/ornek/Indirilenler"),
            web_token: "gizli-token".into(),
            proxy_url: "http://127.0.0.1:8080".into(),
            ..Settings::default()
        };
        let value = serde_json::to_value(capture_settings_dto(&settings)).unwrap();
        let object = value.as_object().unwrap();
        assert_eq!(object.len(), 1, "DTO tek alan taşımalı: {object:?}");
        let indirilen = value
            .get("downloadDir")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .replace('\\', "/");
        assert_eq!(
            indirilen, "C:/ornek/Indirilenler",
            "downloadDir aynen gelmeli (ayraç normalize)"
        );
        for yasak in ["webToken", "proxyUrl", "webPort", "ytdlpPath"] {
            assert!(!object.contains_key(yasak), "DTO'da {yasak} olmamalı");
        }
        let metin = value.to_string();
        assert!(!metin.contains("gizli-token"), "token gövdeye sızmamalı");
    }

    #[test]
    fn lan_adresi_bos_olmaz() {
        // Ag yoksa bos olabilir; sadece paniklemedigini dogrula.
        let _ = lan_addresses();
    }

    /// Guvenlik: web sunucusu LAN'a acik; kok klasor disina cikan her istek
    /// reddedilmeli. `Path::join` Windows'ta "C:/..." ile koku eziyordu ve
    /// `GET /C:/Windows/win.ini` 200 donuyordu (gercek acik, kapatildi).
    #[test]
    fn statik_yol_kok_disina_cikamaz() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("webapp");
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(root.join("index.html"), b"<html></html>").unwrap();
        std::fs::write(root.join("assets/app.js"), b"x").unwrap();
        // Kok disinda bir dosya: sizarsa test yakalar.
        std::fs::write(temp.path().join("gizli.txt"), b"gizli").unwrap();

        assert_eq!(
            resolve_static_path(&root, "index.html"),
            Some(root.join("index.html"))
        );
        assert_eq!(
            resolve_static_path(&root, ""),
            Some(root.join("index.html"))
        );
        assert_eq!(
            resolve_static_path(&root, "/assets/app.js"),
            Some(root.join("assets/app.js"))
        );
        assert_eq!(
            resolve_static_path(&root, "assets/./app.js"),
            Some(root.join("assets/app.js"))
        );

        for saldiri in [
            "C:/Windows/win.ini",
            "c:/windows/win.ini",
            "C:\\Windows\\win.ini",
            "\\\\sunucu\\paylasim\\x.txt",
            "../gizli.txt",
            "assets/../../gizli.txt",
            "..%2fgizli.txt",
            "/../gizli.txt",
        ] {
            assert_eq!(
                resolve_static_path(&root, saldiri),
                None,
                "saldiri engellenmeli: {saldiri}"
            );
        }

        // Bas yegane slash'ler kirpilir; sonuc kokun ALTINDA kalir (kacis yok).
        let mutlak_gorunum = resolve_static_path(&root, "//etc/passwd").unwrap();
        assert!(
            mutlak_gorunum.starts_with(&root),
            "kok altinda kalmali: {}",
            mutlak_gorunum.display()
        );
        assert!(!mutlak_gorunum.exists());
    }

    /// Symlink kokun disini gosteriyorsa da reddedilmeli (canonicalize kontrolu).
    #[cfg(windows)]
    #[test]
    fn statik_yol_symlink_ile_de_kacilamaz() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("webapp");
        let disari = temp.path().join("disari");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&disari).unwrap();
        std::fs::write(disari.join("gizli.txt"), b"gizli").unwrap();
        // Windows'ta symlink olusturmak icin ayricalik gerekebilir; olmazsa atla.
        if std::os::windows::fs::symlink_file(disari.join("gizli.txt"), root.join("link.txt"))
            .is_err()
        {
            return;
        }
        assert_eq!(resolve_static_path(&root, "link.txt"), None);
    }
}
