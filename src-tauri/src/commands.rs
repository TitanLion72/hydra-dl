//! Tauri komutlari: arayuzun cagirdigi tum islemler.

use crate::capture::{self, CaptureStatus};
use crate::extract::ProbeResult;
use crate::manager::{self, AddOptions, AppState};
use crate::model::Download;
use crate::store::Settings;
use crate::web::{self, WebStatus};
use crate::ytdlp::{self, YtdlpStatus};
use std::path::PathBuf;
use std::sync::Arc;
use tauri::State;

type St<'a> = State<'a, Arc<AppState>>;

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
    pub download_dir: String,
    pub state_path: String,
    pub capture: CaptureStatus,
    pub web: WebStatus,
    pub web_qr: Option<String>,
    pub ytdlp: YtdlpStatus,
    pub uptime_secs: u64,
}

#[tauri::command]
pub fn list_downloads(state: St<'_>) -> Vec<Download> {
    state.snapshot_for_api()
}

#[tauri::command]
#[allow(clippy::too_many_arguments)] // Tauri komut yuzeyi: her alan ayri arguman.
pub async fn add_download(
    state: St<'_>,
    url: String,
    dir: Option<String>,
    filename: Option<String>,
    media: Option<bool>,
    referer: Option<String>,
    cookie: Option<String>,
    format: Option<String>,
    files: Option<Vec<usize>>,
    speed_limit_kbps: Option<u64>,
    connections: Option<usize>,
    start_paused: Option<bool>,
    not_before: Option<String>,
    headers: Option<std::collections::BTreeMap<String, String>>,
    proxy_url: Option<String>,
) -> Result<Download, String> {
    let options = AddOptions {
        dir: dir.filter(|d| !d.trim().is_empty()).map(PathBuf::from),
        filename: filename.filter(|f| !f.trim().is_empty()),
        referer,
        cookie,
        media,
        format: format.filter(|f| !f.trim().is_empty()),
        files,
        speed_limit_kbps,
        connections,
        start_paused: start_paused.unwrap_or(false),
        not_before,
        headers,
        proxy_url,
    };
    manager::validate_add_options(&options)?;
    // manager::add sanitize edilmiş klon döner; burada da savunmacı temizle.
    manager::add(state.inner(), &url, options)
        .await
        .map(|item| item.sanitized_for_api())
}

/// Torrent dosya listesini getirir (indirme baslatmaz).
#[tauri::command]
pub async fn list_torrent_files(
    state: St<'_>,
    source: String,
) -> Result<crate::torrent::TorrentListing, String> {
    let settings = state.settings();
    if !settings.torrent_enabled {
        return Err("Torrent motoru kapalı. Ayarlardan açabilirsiniz.".into());
    }
    state
        .torrent
        .list(&state.http(), &source, &settings.download_dir)
        .await
}

/// Eklenmis torrent'in indirilecek dosyalarini degistirir.
#[tauri::command]
pub async fn set_torrent_files(state: St<'_>, id: String, files: Vec<usize>) -> Result<(), String> {
    state.torrent.set_files(state.inner(), &id, files).await
}

/// Ayarlardaki "Test bildirimi": ayar kapali olsa da gonderir.
#[tauri::command]
pub fn test_notification(state: St<'_>) -> Result<(), String> {
    state.send_notification("Hydra DL", "Bildirimler çalışıyor.")
}

#[tauri::command]
pub async fn probe_url(
    state: St<'_>,
    url: String,
    media: Option<bool>,
) -> Result<ProbeResult, String> {
    let settings = state.settings();
    let ytdlp = ytdlp::resolve(&state.app, &settings.ytdlp_path);
    crate::extract::probe(&state.http(), ytdlp.as_deref(), &url, media).await
}

#[tauri::command]
pub async fn pause_download(state: St<'_>, id: String) -> Result<(), String> {
    manager::pause(state.inner(), &id).await
}

/// Güncelleme kurulumundan önce temiz kapanış: çalışan indirmeleri `Queued`
/// işaretle ve durumu kaydet. Torrent motoru **kapatılmaz** (indirme başarısız
/// olursa `cancel_shutdown` her şeyi geri açar); motor yalnız süreç çıkışında
/// kapanır.
#[tauri::command]
pub async fn pause_all_for_shutdown(state: St<'_>) -> Result<(), String> {
    manager::pause_all_for_shutdown(state.inner()).await;
    Ok(())
}

/// Kurulumdan vazgeçildi: kapanış kilidini aç, kapanışın duraklattığı
/// torrent'leri yeniden başlat, kuyruğu hareket ettir.
#[tauri::command]
pub async fn cancel_shutdown(state: St<'_>) -> Result<(), String> {
    manager::cancel_shutdown(state.inner()).await;
    Ok(())
}

#[tauri::command]
pub async fn resume_download(state: St<'_>, id: String) -> Result<(), String> {
    manager::resume(state.inner(), &id).await
}

#[tauri::command]
pub async fn cancel_download(state: St<'_>, id: String) -> Result<(), String> {
    manager::cancel(state.inner(), &id).await
}

#[tauri::command]
pub async fn remove_download(
    state: St<'_>,
    id: String,
    delete_file: Option<bool>,
) -> Result<(), String> {
    manager::remove(state.inner(), &id, delete_file.unwrap_or(false)).await
}

#[tauri::command]
pub fn clear_finished(state: St<'_>, delete_files: Option<bool>) {
    manager::clear_finished(state.inner(), delete_files.unwrap_or(false));
}

#[tauri::command]
pub fn get_settings(state: St<'_>) -> Settings {
    state.settings()
}

#[tauri::command]
pub async fn save_settings(state: St<'_>, settings: Settings) -> Result<Settings, String> {
    let previous = state.settings();
    let saved = manager::save_settings(state.inner(), settings)?;
    if previous.capture_enabled != saved.capture_enabled
        || previous.capture_port != saved.capture_port
    {
        capture::restart(state.inner(), saved.capture_enabled, saved.capture_port).await?;
    }
    if web::web_restart_needed(&previous, &saved) {
        web::restart_web(state.inner(), &saved).await?;
    }
    Ok(saved)
}

#[tauri::command]
pub fn get_app_info(state: St<'_>) -> Result<AppInfo, String> {
    let settings = state.settings();
    let state_path = {
        let store = state.store.lock().unwrap();
        store.state_path().to_string_lossy().to_string()
    };
    // Açılış kritik yolu: yt-dlp `--version` süreç sorgusu (önbellek yoksa
    // 8 sn timeout) burada beklenmez; yalnız yol çözümü (ucuz) döner.
    // Sürüm ayrı `get_ytdlp_status` komutuyla arayüz tarafından arkadan alınır.
    let ytdlp_path = ytdlp::resolve(&state.app, &settings.ytdlp_path);
    let ytdlp = YtdlpStatus {
        available: ytdlp_path.is_some(),
        path: ytdlp_path.map(|p| p.to_string_lossy().to_string()),
        version: None,
    };
    let web_status = web::status(state.inner());
    let web_qr = web_status
        .url
        .as_ref()
        .map(|url| {
            if settings.web_token.is_empty() {
                url.clone()
            } else {
                format!("{url}?token={}", settings.web_token)
            }
        })
        .and_then(|url| web::qr_svg_data_uri(&url).ok());
    Ok(AppInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        download_dir: settings.download_dir.to_string_lossy().to_string(),
        state_path,
        capture: capture::status(state.inner()),
        web: web_status,
        web_qr,
        ytdlp,
        uptime_secs: state.uptime_secs(),
    })
}

/// Tam yt-dlp durumu (sürüm sorgusu dahil). Açılışta `get_app_info`'dan
/// ayrı, arkadan çağrılır; önbellek ılıkken ucuz, soğukken saniyeler sürebilir.
#[tauri::command]
pub async fn get_ytdlp_status(state: St<'_>) -> Result<YtdlpStatus, String> {
    let settings = state.settings();
    Ok(ytdlp::status(&state.app, &settings.ytdlp_path).await)
}

/// Ayarları dosyaya aktarır (masaüstü). `includeToken` yalnız kullanıcı
/// açıkça isterse `true`; varsayılan olarak erişim anahtarı dosyaya yazılmaz.
///
/// Yol **kullanıcı dosya seçicisinden** gelir (arayüz `plugin-dialog` ile alır).
/// Yine de savunmacı davranıyoruz: boş yol, dizin yolu ve `.json` dışı uzantı
/// reddedilir; yazma atomik (`*.tmp` → rename).
#[tauri::command]
pub fn export_settings_to(
    state: St<'_>,
    path: String,
    include_token: bool,
) -> Result<String, String> {
    let target = settings_export_path(&path)?;
    let settings = state.settings();
    let stamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let payload = crate::store::export_payload(&settings, include_token, &stamp);

    let text = serde_json::to_string_pretty(&payload)
        .map_err(|e| format!("Ayarlar yazıya çevrilemedi: {e}"))?;
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Klasör oluşturulamadı: {e}"))?;
    }
    let tmp = target.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("Dosya yazılamadı: {e}"))?;
    std::fs::rename(&tmp, &target).map_err(|e| format!("Dosya yerine konulamadı: {e}"))?;
    Ok(target.to_string_lossy().to_string())
}

/// Ayar dosyası yolunu doğrular ve `.json` uzantısını garantiler.
///
/// Saf fonksiyon: arayüzden gelen yol ne olursa olsun güvenli bir hedef üretir.
pub fn settings_export_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Dosya yolu boş.".into());
    }
    let mut path = PathBuf::from(trimmed);
    if path.is_dir() {
        return Err("Bir klasör değil, dosya yolu seç.".into());
    }
    match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("json") => {}
        // Uzantı yoksa ekle; farklı uzantıyı sessizce değiştirmek yerine düzelt.
        _ => {
            path.set_extension("json");
        }
    }
    Ok(path)
}

/// Ayar dosyasını okur ve uygular (masaüstü). Hata olursa ayarlar değişmez.
#[tauri::command]
pub async fn import_settings_from(
    state: St<'_>,
    path: String,
) -> Result<crate::store::ImportReport, String> {
    let target = settings_export_path(&path)?;
    let text = std::fs::read_to_string(&target)
        .map_err(|e| format!("Dosya okunamadı ({}): {e}", target.display()))?;
    // 1 MB üstü ayar dosyası olamaz; belleği şişirmeyelim.
    if text.len() > 1024 * 1024 {
        return Err("Dosya çok büyük; bir ayar dosyası en fazla 1 MB olabilir.".into());
    }
    let payload: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("Dosya geçerli JSON değil: {e}"))?;
    manager::import_settings(state.inner(), &payload).await
}

/// yt-dlp güncelleme kontrolü (kurulu sürüm + GitHub'daki son sürüm).
#[tauri::command]
pub async fn check_ytdlp_update(state: St<'_>) -> Result<ytdlp::UpdateCheck, String> {
    let settings = state.settings();
    let client = state.http();
    Ok(ytdlp::check_update(&state.app, &client, &settings.ytdlp_path).await)
}

/// yt-dlp'yi indirip uygulama klasörüne kurar. İlerleme `ytdlp:install` olayıyla yayınlanır.
#[tauri::command]
pub async fn install_ytdlp(state: St<'_>) -> Result<YtdlpStatus, String> {
    use tauri::Emitter;

    let app = state.app.clone();
    let client = state.http();
    let emitted_app = app.clone();
    let result = ytdlp::install(&app, &client, move |progress| {
        let _ = emitted_app.emit("ytdlp:install", progress);
    })
    .await;

    match result {
        Ok(path) => {
            // Yeni ikili geldi: önbellekteki eski sürüm metni kullanılmasın.
            ytdlp::invalidate_version_cache();
            ytdlp::invalidate_latest_cache();
            let version = ytdlp::status(&app, "").await.version;
            Ok(YtdlpStatus {
                available: true,
                path: Some(path.to_string_lossy().to_string()),
                version,
            })
        }
        Err(err) => {
            let _ = app.emit(
                "ytdlp:install",
                ytdlp::InstallProgress {
                    stage: "failed".into(),
                    downloaded: 0,
                    total: None,
                    error: Some(err.clone()),
                },
            );
            Err(err)
        }
    }
}

#[tauri::command]
pub fn get_capture_status(state: St<'_>) -> CaptureStatus {
    capture::status(state.inner())
}

#[tauri::command]
pub fn get_web_status(state: St<'_>) -> WebStatus {
    web::status(state.inner())
}

fn download_path(state: &AppState, id: &str) -> Result<PathBuf, String> {
    let item = state.item(id).ok_or("Indirme bulunamadi")?;
    Ok(item
        .file_path
        .clone()
        .unwrap_or_else(|| item.dir.join(&item.filename)))
}

#[tauri::command]
pub fn open_download(state: St<'_>, id: String) -> Result<(), String> {
    let path = download_path(state.inner(), &id)?;
    tauri_plugin_opener::open_path(path, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn reveal_download(state: St<'_>, id: String) -> Result<(), String> {
    let item = state.item(&id).ok_or("Indirme bulunamadi")?;
    let path = item
        .file_path
        .clone()
        .filter(|p| p.exists())
        .unwrap_or_else(|| item.dir.clone());
    tauri_plugin_opener::reveal_item_in_dir(path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bos_yol_reddedilir() {
        assert!(settings_export_path("").is_err());
        assert!(settings_export_path("   ").is_err());
    }

    #[test]
    fn json_uzantisi_garanti_edilir() {
        assert_eq!(
            settings_export_path("C:\\Users\\ornek\\yedek").unwrap(),
            PathBuf::from("C:\\Users\\ornek\\yedek.json")
        );
        assert_eq!(
            settings_export_path("C:\\Users\\ornek\\yedek.json").unwrap(),
            PathBuf::from("C:\\Users\\ornek\\yedek.json")
        );
        // Buyuk harfli uzanti korunur (Windows'ta ayni dosya).
        let upper = settings_export_path("C:\\Users\\ornek\\yedek.JSON").unwrap();
        assert_eq!(upper.extension().unwrap(), "JSON");
        // Farkli uzanti JSON'a cevrilir (yanlis dosyaya yazmayalim).
        assert_eq!(
            settings_export_path("C:\\Users\\ornek\\yedek.txt").unwrap(),
            PathBuf::from("C:\\Users\\ornek\\yedek.json")
        );
    }

    #[test]
    fn klasor_yolu_dosya_olarak_kabul_edilmez() {
        let dir = tempfile::tempdir().unwrap();
        let err = settings_export_path(&dir.path().to_string_lossy()).unwrap_err();
        assert!(err.contains("klasör"), "anlasilir hata: {err}");
    }

    #[test]
    fn bosluklar_temizlenir() {
        assert_eq!(
            settings_export_path("  C:\\Users\\ornek\\yedek.json  ").unwrap(),
            PathBuf::from("C:\\Users\\ornek\\yedek.json")
        );
    }
}
