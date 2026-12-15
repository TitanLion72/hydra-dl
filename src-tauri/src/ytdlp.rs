//! yt-dlp entegrasyonu: medya sitelerinden indirme, ilerleme ve iptal.

use crate::engine::CancelToken;
use crate::manager::AppState;
use crate::model::Status;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tauri::{AppHandle, Manager};
use tokio::io::{AsyncBufReadExt, BufReader};

const PROGRESS_PREFIX: &str = "__HYDRA__|";
const WINDOWS_NO_WINDOW: u32 = 0x0800_0000;

/// `yt-dlp --version` her çağrıda yeni süreç başlatıyor ve Windows'ta ~2 saniye
/// sürüyor (PyInstaller tek dosya). Bu yüzden sürüm sonucu yol başına saklanır.
/// TTL kısa tutuldu: yt-dlp kendini güncellerse sürüm en geç 5 dakikada tazelenir.
const VERSION_TTL: Duration = Duration::from_secs(300);

/// (yol, sürüm, zaman). `None` sürüm = yol var ama `--version` başarısız.
static VERSION_CACHE: Mutex<Option<(String, Option<String>, SystemTime)>> = Mutex::new(None);

fn cached_version(path: &Path) -> Option<Option<String>> {
    let guard = VERSION_CACHE.lock().ok()?;
    let (cached_path, version, at) = guard.as_ref()?;
    if cached_path != &path.to_string_lossy().to_string() {
        return None;
    }
    if at.elapsed().map(|age| age > VERSION_TTL).unwrap_or(true) {
        return None;
    }
    Some(version.clone())
}

fn store_version(path: &Path, version: Option<String>) {
    if let Ok(mut guard) = VERSION_CACHE.lock() {
        *guard = Some((
            path.to_string_lossy().to_string(),
            version,
            SystemTime::now(),
        ));
    }
}

/// Kurulumdan sonra çağrılır: eski sürüm önbellekte kalmasın.
pub fn invalidate_version_cache() {
    if let Ok(mut guard) = VERSION_CACHE.lock() {
        *guard = None;
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct YtdlpStatus {
    pub available: bool,
    pub path: Option<String>,
    pub version: Option<String>,
}

fn binary_names() -> [&'static str; 2] {
    if cfg!(windows) {
        ["yt-dlp.exe", "yt-dlp"]
    } else {
        ["yt-dlp", "yt-dlp.exe"]
    }
}

fn candidate_paths(app: &AppHandle, setting: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let setting = setting.trim();
    if !setting.is_empty() {
        out.push(PathBuf::from(setting));
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            for name in binary_names() {
                out.push(dir.join(name));
            }
        }
    }
    if let Ok(resource) = app.path().resource_dir() {
        for name in binary_names() {
            out.push(resource.join("bin").join(name));
            out.push(resource.join(name));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in binary_names() {
                out.push(dir.join("bin").join(name));
                out.push(dir.join(name));
            }
        }
    }
    if let Ok(data) = app.path().app_data_dir() {
        for name in binary_names() {
            out.push(data.join("bin").join(name));
        }
    }
    out
}

/// yt-dlp'nin resmi son sürüm ikilisi (Windows).
pub const YTDLP_DOWNLOAD_URL: &str =
    "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";

/// Son sürümü öğrenmek için GitHub releases API'si.
///
/// Neden API: sürüm numarası indirilen ikilinin içinde. `latest/download` yolundan
/// sürüm öğrenilemiyor; API tek küçük JSON döndürür (ikili indirmeye göre ucuz).
pub const YTDLP_LATEST_API: &str = "https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest";

/// Sürüm sorgusunun önbellek ömrü. GitHub token'sız 60 istek/saat veriyor;
/// ayarlar her açıldığında istek atmak bu bütçeyi bitirirdi.
const LATEST_TTL: Duration = Duration::from_secs(30 * 60);

/// Son sürüm önbelleği: (sürüm, zaman). Hata **önbelleğe yazılmaz**
/// (internet sonradan gelirse hemen çalışsın).
static LATEST_CACHE: Mutex<Option<(String, SystemTime)>> = Mutex::new(None);

/// Sürümü sayı bileşenlerine ayırır: `2026.10.26` → `[2026, 10, 26]`.
///
/// yt-dlp zaman zaman `2026.10.26.1` (yeniden yayın) ya da nightly
/// `2026.10.26.123456` biçiminde sürüm çıkarır; eksik bileşen `0` sayılır ki
/// `2026.10` ile `2026.10.0` aynı kabul edilsin. Sayı olmayan parçalar atılır.
pub fn version_parts(version: &str) -> Vec<u64> {
    version
        .trim()
        .split('.')
        .filter_map(|part| {
            let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
            if digits.is_empty() {
                None
            } else {
                digits.parse::<u64>().ok()
            }
        })
        .collect()
}

/// `latest`, `current`'dan yeni mi?
///
/// Bileşen bileşen karşılaştırır; eksik bileşen `0`. Bu yüzden
/// `2026.10.26.1 > 2026.10.26` ve `2026.11 > 2026.10.26`.
/// `current` okunamıyorsa (boş/çöp) **yeni sayılır**: kullanıcı güncelleyebilsin.
pub fn is_newer(latest: &str, current: &str) -> bool {
    let new = version_parts(latest);
    if new.is_empty() {
        return false;
    }
    let old = version_parts(current);
    if old.is_empty() {
        return true;
    }
    let len = new.len().max(old.len());
    for index in 0..len {
        let a = new.get(index).copied().unwrap_or(0);
        let b = old.get(index).copied().unwrap_or(0);
        if a != b {
            return a > b;
        }
    }
    false
}

/// GitHub releases JSON'undan `tag_name` alır (saf; ağ yok).
///
/// Tam JSON ayrıştırıcısı yerine `serde_json` ile tek alan okuyoruz: yanıt
/// şeması değişse bile testle yakalanır.
pub fn parse_latest_tag(json: &str) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("Sürüm yanıtı okunamadı: {e}"))?;
    let tag = value
        .get("tag_name")
        .and_then(|tag| tag.as_str())
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .ok_or_else(|| "Sürüm yanıtında tag_name yok".to_string())?;
    if version_parts(tag).is_empty() {
        return Err(format!("Sürüm biçimi tanınmadı: {tag}"));
    }
    Ok(tag.to_string())
}

/// Önbelleği atlayarak son sürümü sorar (ağ).
pub async fn fetch_latest_version(client: &reqwest::Client) -> Result<String, String> {
    let response = client
        .get(YTDLP_LATEST_API)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        // GitHub UA'sız istekleri reddedebiliyor.
        .header(reqwest::header::USER_AGENT, "hydra-dl")
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .map_err(|e| format!("Sürüm kontrolü başarısız: {e}"))?;
    let status = response.status();
    if status == reqwest::StatusCode::FORBIDDEN || status == reqwest::StatusCode::TOO_MANY_REQUESTS
    {
        return Err("GitHub istek sınırı doldu; biraz sonra tekrar dene.".into());
    }
    if !status.is_success() {
        return Err(format!("Sürüm kontrolü başarısız (HTTP {status})"));
    }
    let text = response
        .text()
        .await
        .map_err(|e| format!("Sürüm yanıtı okunamadı: {e}"))?;
    let tag = parse_latest_tag(&text)?;
    if let Ok(mut guard) = LATEST_CACHE.lock() {
        *guard = Some((tag.clone(), SystemTime::now()));
    }
    Ok(tag)
}

/// Son sürüm: taze önbellek varsa ağa çıkmaz.
pub async fn latest_version(client: &reqwest::Client) -> Result<String, String> {
    if let Ok(guard) = LATEST_CACHE.lock() {
        if let Some((version, at)) = guard.as_ref() {
            if at.elapsed().map(|age| age < LATEST_TTL).unwrap_or(false) {
                return Ok(version.clone());
            }
        }
    }
    fetch_latest_version(client).await
}

/// Son sürüm önbelleğini temizler (güncelleme sonrası doğrulama için).
pub fn invalidate_latest_cache() {
    if let Ok(mut guard) = LATEST_CACHE.lock() {
        *guard = None;
    }
}

/// Sürüm kontrolünün sonucu (arayüz için).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheck {
    /// Kurulu sürüm; yt-dlp yoksa `None`.
    pub current: Option<String>,
    /// GitHub'daki son sürüm; ağ hatasında `None`.
    pub latest: Option<String>,
    /// Güncelleme var mı? (Karşılaştırma yapılabildiyse.)
    pub update_available: bool,
    /// Hata varsa kullanıcıya gösterilecek metin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallProgress {
    /// "downloading" | "verifying" | "done" | "failed"
    pub stage: String,
    pub downloaded: u64,
    pub total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Kurulumun yazacagi yol: `<app_data>/bin/yt-dlp.exe`.
pub fn install_target(app: &AppHandle) -> Result<PathBuf, String> {
    let data = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Uygulama klasörü bulunamadı: {e}"))?;
    Ok(data.join("bin").join(binary_names()[0]))
}

// ---------------------------------------------------------------------------
// Yayıncı bütünlüğü (Faz C1/G6): resmi yt-dlp release'leri `SHA2-256SUMS`
// yayınlar (2026.12.12 sürümünde doğrulandı: her varlığın sha256 digest'i
// GitHub API yanıtında da var). İndirilen ikili, hedefe **taşınmadan önce**
// bu dosyadaki değerle karşılaştırılır; uyumsuzluk kurulumu reddeder ve
// eski sürüm aynen korunur.
//
// SHA-256 burada saf Rust ile uygulanır: `Cargo.toml`'da doğrudan `sha2`
// bağımlılığı yoktur (yalnız geçişli var) ve yeni bağımlılık eklenmez.
// ---------------------------------------------------------------------------

/// Sürümü sabitlenmiş indirme adresleri: ikili ve checksum aynı etiketten
/// gelir (yarış koşulu yok). Etiket yoksa `latest/download` desenine düşer;
/// uyumsuzluk yine reddedilir (fail-closed).
pub fn release_asset_urls(tag: Option<&str>) -> (String, String) {
    const BASE: &str = "https://github.com/yt-dlp/yt-dlp/releases";
    match tag.map(str::trim).filter(|t| !t.is_empty()) {
        Some(tag) => (
            format!("{BASE}/download/{tag}/yt-dlp.exe"),
            format!("{BASE}/download/{tag}/SHA2-256SUMS"),
        ),
        None => (
            YTDLP_DOWNLOAD_URL.to_string(),
            format!("{BASE}/latest/download/SHA2-256SUMS"),
        ),
    }
}

/// `SHA2-256SUMS` metninden dosya adına ait beklenen SHA-256'yı okur (saf).
/// Biçim: `<64 hex>  <ad>` (ikili işaretli satırda ad `*` ile başlar).
pub fn parse_sha256_sums(sums: &str, filename: &str) -> Option<String> {
    for line in sums.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hex) = parts.next() else { continue };
        if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let Some(name) = parts.next() else { continue };
        let name = name.trim_start_matches('*');
        let base = name.rsplit('/').next().unwrap_or(name);
        if base == filename {
            return Some(hex.to_ascii_lowercase());
        }
    }
    None
}

/// Gerçek özet beklenenle eşleşiyor mu? (saf; büyük/küçük harf duyarsız,
/// ikisi de 64 hex karakter değilse eşleşme sayılmaz.)
pub fn checksum_matches(actual_hex: &str, expected_hex: &str) -> bool {
    let (a, e) = (actual_hex.trim(), expected_hex.trim());
    a.len() == 64 && e.len() == 64 && a.eq_ignore_ascii_case(e)
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Artımlı (streaming) SHA-256 — bağımlılıksız, standart FIPS 180-4.
struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total: 0,
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for t in 16..64 {
            let s0 = w[t - 15].rotate_right(7) ^ w[t - 15].rotate_right(18) ^ (w[t - 15] >> 3);
            let s1 = w[t - 2].rotate_right(17) ^ w[t - 2].rotate_right(19) ^ (w[t - 2] >> 10);
            w[t] = w[t - 16]
                .wrapping_add(s0)
                .wrapping_add(w[t - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = self.h;
        for t in 0..64 {
            let big_s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(big_s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[t])
                .wrapping_add(w[t]);
            let big_s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = big_s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (i, v) in [a, b, c, d, e, f, g, hh].into_iter().enumerate() {
            self.h[i] = self.h[i].wrapping_add(v);
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total = self.total.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buf_len != 56 {
            self.update(&[0]);
        }
        self.update(&bit_len.to_be_bytes());
        let mut out = String::with_capacity(64);
        for v in self.h {
            out.push_str(&format!("{v:08x}"));
        }
        out
    }
}

/// Testlerde kullanılan tek-seferlik özet yardımcısı (üretim yolu
/// akışkan hasher kullanır).
#[cfg(test)]
fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize_hex()
}

/// Dosyanın SHA-256 özetini akış hâlinde hesaplar (küçük hex metin).
fn sha256_file_hex(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

/// Kurulum yedeği: `<hedef>.bak` (eski sürüm, geri yükleme için).
fn install_backup_path(target: &Path) -> PathBuf {
    let mut name = target.as_os_str().to_owned();
    name.push(".bak");
    PathBuf::from(name)
}

/// yt-dlp'yi indirip `<app_data>/bin` altina kurar, sonra `--version` ile dogrular.
/// `on_progress` her asamada cagrilir (ag katmani olmadan test edilebilir).
pub async fn install(
    app: &AppHandle,
    client: &reqwest::Client,
    on_progress: impl Fn(InstallProgress) + Send + Sync,
) -> Result<PathBuf, String> {
    use futures_util::StreamExt;
    use std::io::Write;

    let target = install_target(app)?;
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("Klasör oluşturulamadı: {e}"))?;
    }
    let tmp = target.with_extension("exe.part");
    let backup = install_backup_path(&target);

    // Sürümü sabitle (G6): ikili ile SHA2-256SUMS aynı etiketten gelsin.
    // Etiket öğrenilemezse `latest/download` ikilisi + aynı desenli sums
    // kullanılır; arada sürüm değişirse uyumsuzluk reddedilir (fail-closed).
    let tag = latest_version(client).await.ok();
    let (binary_url, sums_url) = release_asset_urls(tag.as_deref());
    let binary_name = binary_url
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("yt-dlp.exe")
        .to_string();

    let response = client
        .get(&binary_url)
        .header(reqwest::header::ACCEPT, "application/octet-stream")
        .send()
        .await
        .map_err(|e| format!("İndirme başlatılamadı: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "yt-dlp indirilemedi (HTTP {}). İnternet bağlantısını kontrol edin.",
            response.status()
        ));
    }
    let total = response.content_length();
    let mut downloaded: u64 = 0;
    on_progress(InstallProgress {
        stage: "downloading".into(),
        downloaded: 0,
        total,
        error: None,
    });

    let mut file = std::fs::File::create(&tmp).map_err(|e| format!("Dosya açılamadı: {e}"))?;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("İndirme kesildi: {e}")
        })?;
        file.write_all(&chunk)
            .map_err(|e| format!("Diske yazılamadı: {e}"))?;
        downloaded += chunk.len() as u64;
        on_progress(InstallProgress {
            stage: "downloading".into(),
            downloaded,
            total,
            error: None,
        });
    }
    file.flush().map_err(|e| format!("Diske yazılamadı: {e}"))?;
    drop(file);

    // Küçük dosya = hata sayfası indirilmiş olabilir (GitHub bazen HTML döner).
    if downloaded < 1024 * 1024 {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "İndirilen dosya çok küçük ({downloaded} bayt); kurulum iptal edildi."
        ));
    }

    on_progress(InstallProgress {
        stage: "verifying".into(),
        downloaded,
        total,
        error: None,
    });

    // Yayıncı bütünlüğü (G6): beklenen özet önce indirilir, sonra tmp
    // dosyası onunla karşılaştırılır. Hata/uyumsuzlukta hedefe dokunulmaz:
    // kurulu eski sürüm aynen kalır.
    let reject = |tmp: &Path, msg: String| -> String {
        let _ = std::fs::remove_file(tmp);
        msg
    };
    let sums_text = match async {
        let resp = client
            .get(&sums_url)
            .header(reqwest::header::USER_AGENT, "hydra-dl")
            .timeout(Duration::from_secs(15))
            .send()
            .await;
        match resp {
            Ok(resp) if resp.status().is_success() => resp.text().await.map_err(|e| e.to_string()),
            Ok(resp) => Err(format!("HTTP {}", resp.status())),
            Err(e) => Err(e.to_string()),
        }
    }
    .await
    {
        Ok(text) => text,
        Err(e) => {
            return Err(reject(
                &tmp,
                format!("yt-dlp bütünlük dosyası (SHA2-256SUMS) indirilemedi: {e}; kurulum iptal edildi, eski sürüm korundu."),
            ));
        }
    };
    let expected = match parse_sha256_sums(&sums_text, &binary_name) {
        Some(hex) => hex,
        None => {
            return Err(reject(
                &tmp,
                format!("{binary_name} için SHA-256 kaydı bulunamadı; kurulum iptal edildi, eski sürüm korundu."),
            ));
        }
    };
    let actual = match sha256_file_hex(&tmp) {
        Ok(hex) => hex,
        Err(e) => {
            return Err(reject(
                &tmp,
                format!(
                    "İndirilen dosya okunamadı: {e}; kurulum iptal edildi, eski sürüm korundu."
                ),
            ));
        }
    };
    if !checksum_matches(&actual, &expected) {
        return Err(reject(
            &tmp,
            "yt-dlp SHA-256 doğrulaması başarısız (dosya bozuk ya da değiştirilmiş olabilir); kurulum reddedildi, eski sürüm korundu.".into(),
        ));
    }

    // Atomik taşıma (G6): eski sürüm yedeğe alınır, yeni yerine konur;
    // `--version` denetimi geçemezse eski sürüm geri yüklenir (önceden
    // bozuk kurulum eskiyi de siliyordu).
    let had_old = target.exists();
    if had_old {
        let _ = std::fs::remove_file(&backup);
        if let Err(e) = std::fs::rename(&target, &backup) {
            return Err(reject(
                &tmp,
                format!("Eski sürüm yedeklenemedi: {e}; kurulum iptal edildi, eski sürüm korundu."),
            ));
        }
    }
    if let Err(e) = std::fs::rename(&tmp, &target) {
        if had_old {
            let _ = std::fs::rename(&backup, &target);
        }
        return Err(format!(
            "Yeni sürüm yerine konulamadı: {e}; eski sürüm korundu."
        ));
    }

    // Çalışıyor mu? Bozuksa yedekten eski sürümü geri yükle.
    let mut cmd = tokio::process::Command::new(&target);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        cmd.creation_flags(WINDOWS_NO_WINDOW);
    }
    let check = tokio::time::timeout(Duration::from_secs(20), cmd.output()).await;
    let ok = matches!(&check, Ok(Ok(output)) if output.status.success());
    if !ok {
        let _ = std::fs::remove_file(&target);
        if had_old {
            let _ = std::fs::rename(&backup, &target);
        }
        return Err(
            "yt-dlp indirildi ama çalıştırılamadı (virüs koruması engellemiş olabilir); eski sürüm geri yüklendi.".into(),
        );
    }
    if had_old {
        let _ = std::fs::remove_file(&backup);
    }

    on_progress(InstallProgress {
        stage: "done".into(),
        downloaded,
        total,
        error: None,
    });
    Ok(target)
}

/// Ayarlardaki yol, PATH ve uygulama klasorlerinde yt-dlp arar.
pub fn resolve(app: &AppHandle, setting: &str) -> Option<PathBuf> {
    candidate_paths(app, setting)
        .into_iter()
        .find(|path| path.is_file())
}

/// Sürüm kontrolü: kurulu sürüm + GitHub'daki son sürüm.
///
/// Ağ hatası **hata olarak** döner ama `status` bilgisini kaybetmez: arayüz
/// "güncelleme var" diyemese de kurulu sürümü göstermeye devam eder.
pub async fn check_update(app: &AppHandle, client: &reqwest::Client, setting: &str) -> UpdateCheck {
    let current = status(app, setting).await.version;
    match latest_version(client).await {
        Ok(latest) => {
            let update_available = match current.as_deref() {
                Some(installed) => is_newer(&latest, installed),
                // yt-dlp kurulu değilse "güncelleme" değil "kurulum" gerekir;
                // arayüz bunu zaten ayrı gösteriyor.
                None => false,
            };
            UpdateCheck {
                current,
                latest: Some(latest),
                update_available,
                error: None,
            }
        }
        Err(err) => UpdateCheck {
            current,
            latest: None,
            update_available: false,
            error: Some(err),
        },
    }
}

pub async fn status(app: &AppHandle, setting: &str) -> YtdlpStatus {
    let Some(path) = resolve(app, setting) else {
        return YtdlpStatus {
            available: false,
            path: None,
            version: None,
        };
    };
    let path_text = path.to_string_lossy().to_string();
    // Önbellek: ayarlar her açıldığında 2 saniyelik süreç başlatmayı önler.
    if let Some(version) = cached_version(&path) {
        return YtdlpStatus {
            available: true,
            path: Some(path_text),
            version,
        };
    }
    let mut cmd = tokio::process::Command::new(&path);
    cmd.arg("--version");
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::null());
    #[cfg(windows)]
    {
        cmd.creation_flags(WINDOWS_NO_WINDOW);
    }
    let version = match tokio::time::timeout(Duration::from_secs(8), cmd.output()).await {
        Ok(Ok(output)) if output.status.success() => {
            Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
        }
        _ => None,
    };
    store_version(&path, version.clone());
    YtdlpStatus {
        available: true,
        path: Some(path_text),
        version,
    }
}

/// yt-dlp'nin `-J` ciktisindaki tek format.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct YtdlpFormat {
    pub format_id: String,
    #[serde(default)]
    pub ext: Option<String>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub filesize: Option<u64>,
    #[serde(default)]
    pub filesize_approx: Option<u64>,
    #[serde(default)]
    pub vcodec: Option<String>,
    #[serde(default)]
    pub acodec: Option<String>,
    #[serde(default)]
    pub format_note: Option<String>,
    #[serde(default)]
    pub tbr: Option<f64>,
    #[serde(default)]
    pub protocol: Option<String>,
}

impl YtdlpFormat {
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        match self.height {
            Some(h) if h > 0 => parts.push(format!("{h}p")),
            _ => {
                if let Some(note) = &self.format_note {
                    if !note.is_empty() {
                        parts.push(note.clone());
                    }
                }
            }
        }
        if let Some(ext) = &self.ext {
            parts.push(ext.clone());
        }
        if let Some(size) = self.filesize.or(self.filesize_approx) {
            parts.push(format!("{:.1} MB", size as f64 / (1024.0 * 1024.0)));
        }
        let only_audio = self.vcodec.as_deref() == Some("none");
        if only_audio && self.acodec.as_deref() != Some("none") {
            parts.push("ses".into());
        }
        if parts.is_empty() {
            self.format_id.clone()
        } else {
            parts.join(" · ")
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct YtdlpInfo {
    pub title: Option<String>,
    pub formats: Vec<YtdlpFormat>,
    pub is_live: bool,
    pub duration_secs: Option<f64>,
}

pub fn parse_info(json: &str) -> Result<YtdlpInfo, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("yt-dlp JSON çözülemedi: {e}"))?;
    let title = value
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let is_live = value
        .get("is_live")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let duration_secs = value.get("duration").and_then(|v| v.as_f64());
    let mut formats = Vec::new();
    if let Some(list) = value.get("formats").and_then(|v| v.as_array()) {
        for entry in list {
            // `-J` bazi alanlari null dondurur; deserialize bunu Option ile tolere eder.
            match serde_json::from_value::<YtdlpFormat>(entry.clone()) {
                Ok(format) => formats.push(format),
                Err(_) => continue,
            }
        }
    }
    Ok(YtdlpInfo {
        title,
        formats,
        is_live,
        duration_secs,
    })
}

/// `yt-dlp -J` ile sayfadaki formatlari listeler.
pub async fn list_formats(binary: &std::path::Path, url: &str) -> Result<YtdlpInfo, String> {
    let mut cmd = tokio::process::Command::new(binary);
    cmd.args([
        "-J",
        "--no-warnings",
        "--no-playlist",
        "--skip-download",
        // NOT: TLS dogrulamasi her zaman acik (H7). `--no-check-certificates`
        // gerekcesiz eklenmisti; gecmis yok, hata gorunur olmali.
        // URL pozisyonel: `--` olmadan `-` ile baslayan deger secenek sayilirdi.
        END_OF_OPTIONS,
        url,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        cmd.creation_flags(WINDOWS_NO_WINDOW);
    }
    let output = cmd
        .output()
        .await
        .map_err(|e| format!("yt-dlp çalıştırılamadı: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let last = stderr
            .lines()
            .rfind(|l| !l.trim().is_empty())
            .unwrap_or("bilinmeyen hata");
        return Err(format!("yt-dlp: {last}"));
    }
    parse_info(&String::from_utf8_lossy(&output.stdout))
}

fn parse_u64_loose(raw: &str) -> Option<u64> {
    let raw = raw.trim().replace(',', "");
    if raw.is_empty() || raw.eq_ignore_ascii_case("na") || raw == "None" {
        return None;
    }
    raw.parse::<u64>()
        .ok()
        .or_else(|| raw.parse::<f64>().ok().map(|v| v.max(0.0) as u64))
}

/// yt-dlp ilerleme satirini cozer: `indirilen|tahmini|kesin|yuzde`.
fn parse_progress(payload: &str) -> Option<(u64, Option<u64>, Option<f64>)> {
    let mut parts = payload.split('|');
    let downloaded = parse_u64_loose(parts.next()?)?;
    let estimate = parse_u64_loose(parts.next().unwrap_or(""));
    let exact = parse_u64_loose(parts.next().unwrap_or(""));
    let percent_raw = parts.next().unwrap_or("").trim().trim_end_matches('%');
    let percent = percent_raw.parse::<f64>().ok();
    Some((downloaded, exact.or(estimate), percent))
}

/// yt-dlp'nin kendi dosya adini kurmasini engelliyoruz: basliklar Windows'ta
/// yasak karakter (`:`, `?`, `|`) icerebiliyor ve `--windows-filenames` bile
/// hepsini temizlemiyor (NTFS'te "alternate data stream" olusup errno 22
/// veriyordu). Bu yuzden yt-dlp yalnizca guvenli `%(id)s.%(ext)s` yazar;
/// gorunen adi biz `util::sanitize_filename` ile kurariz.
const SAFE_OUTPUT_TEMPLATE: &str = "%(id)s.%(ext)s";

/// Gorunen dosya adi: temizlenmis baslik + uzanti. Baslik bossa `None`.
pub fn display_filename(title: &str, ext: &str) -> Option<String> {
    let title = title.trim();
    if title.is_empty() {
        return None;
    }
    let base = crate::util::sanitize_filename(title);
    if base == "download" {
        return None;
    }
    let ext = ext.trim().trim_start_matches('.');
    Some(if ext.is_empty() {
        base
    } else {
        format!("{base}.{ext}")
    })
}

/// Ag ayarlari: parca eszamanliligi, (ayarliysa) hiz limiti ve proxy.
///
/// yt-dlp varsayilan olarak HLS/DASH parcalarini **tek tek** ceker; 4 parca ile
/// eszamanli cekmek ayni baglantida 3-4 kat hiz veriyor. Hiz limiti ayarliysa
/// medya indirmesi de uyar (yt-dlp bizim token bucket'imizi paylasamadigi icin
/// tam limiti alir; HTTP indirmeleriyle ayni anda calisirsa toplam limit asilabilir).
/// Proxy adresi kullanici ayarindan gelir ve `--proxy` degeri olarak verilir;
/// `-` ile baslayan deger kabul edilmez (secenek kaydirma).
fn network_args_with_proxy(speed_limit_bps: u64, proxy: &str) -> Vec<String> {
    let mut args: Vec<String> = vec!["--concurrent-fragments".into(), "4".into()];
    if speed_limit_bps > 0 {
        args.push("--limit-rate".into());
        args.push(speed_limit_bps.to_string());
    }
    let proxy = proxy.trim();
    if !proxy.is_empty() && !proxy.starts_with('-') {
        args.push("--proxy".into());
        args.push(proxy.to_string());
    }
    args
}

/// Sayfa adresi, çerez ve indirme başına ek başlıklar (yt-dlp).
///
/// Çerez değeri ayraçla (`--add-header`) verilir; CR/LF içeren değer
/// **reddedilir** (başlık enjeksiyonu). `--add-header` yt-dlp'de bir sonraki
/// argümanı değer sayar, bu yüzden değer ayrı bir argüman olarak eklenir.
///
/// Öncelik motorlarla aynıdır: ayrı `cookie`/`referer` alanları `extra`'daki
/// aynı adı ezer (çarpışan extra girdisi hiç eklenmez); `Range`/`Host`
/// girdileri de korunur. Geçersiz ad/değer savunma derinliği için atlanır.
fn auth_header_args(
    referer: Option<&str>,
    cookie: Option<&str>,
    extra: Option<&std::collections::BTreeMap<String, String>>,
) -> Vec<String> {
    use crate::engine::http::{is_protected_header, safe_header_name, RequestHeaders};
    let mut args = Vec::new();
    let referer_safe = RequestHeaders::safe_value(referer.unwrap_or(""));
    let cookie_safe = RequestHeaders::safe_value(cookie.unwrap_or(""));
    if let Some(map) = extra {
        for (name, value) in map {
            if is_protected_header(name) {
                continue;
            }
            let Some(name) = safe_header_name(name) else {
                continue;
            };
            if name.eq_ignore_ascii_case("cookie") && cookie_safe.is_some() {
                continue;
            }
            if name.eq_ignore_ascii_case("referer") && referer_safe.is_some() {
                continue;
            }
            let Some(value) = RequestHeaders::safe_value(value) else {
                continue;
            };
            args.push("--add-header".into());
            args.push(format!("{name}: {value}"));
        }
    }
    if let Some(value) = referer_safe {
        args.push("--referer".into());
        args.push(value.to_string());
    }
    if let Some(value) = cookie_safe {
        args.push("--add-header".into());
        args.push(format!("Cookie: {value}"));
    }
    args
}

/// Seçenek ayrıştırmasını kapatan ayırıcı.
///
/// Kullanıcı URL'i yt-dlp'ye **pozisyonel** argüman olarak gider. `--` konmazsa
/// `-` ile başlayan bir "URL" seçenek sayılır: `--exec=calc.exe` gibi bir değer
/// yt-dlp'de komut çalıştırır (CodeQL: `rust/command-line-injection`). Bu yüzden
/// URL'den önce her zaman `--` gönderilir.
const END_OF_OPTIONS: &str = "--";

/// yt-dlp `-f` değeri yalnız format seçici karakterleri içerebilir.
///
/// `-f` değeri kullanıcıdan gelir; `-` ile başlarsa veya alışılmadık karakter
/// içerirse reddedilir (seçenek kaçırma girişimi).
pub fn safe_format(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return None;
    }
    let allowed = trimmed.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                '+' | '_' | '.' | '/' | '*' | '<' | '>' | '=' | ':' | ',' | '[' | ']' | '-'
            )
    });
    allowed.then_some(trimmed)
}

fn build_args(
    url: &str,
    dir: &Path,
    print_file: &Path,
    title_file: &Path,
    format: Option<&str>,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "--newline".into(),
        "--no-playlist".into(),
        "--no-mtime".into(),
        "--continue".into(),
        // Basliktaki yasak karakterler dosya adina sizmasin.
        "--windows-filenames".into(),
        "--progress".into(),
        "--progress-template".into(),
        format!(
            "download:{PROGRESS_PREFIX}%(progress.downloaded_bytes)s|%(progress.total_bytes_estimate)s|%(progress.total_bytes)s|%(progress._percent_str)s"
        ),
        "--print-to-file".into(),
        "after_move:filepath".into(),
        print_file.to_string_lossy().to_string(),
        "--print-to-file".into(),
        "before_dl:%(title)s".into(),
        title_file.to_string_lossy().to_string(),
    ];
    // Format URL ise (HLS varyanti) dogrudan onu indir.
    if let Some(format) = format.filter(|f| !f.is_empty()) {
        if format.starts_with("http://") || format.starts_with("https://") {
            // NOT (H7): TLS dogrulamasi acik kalir; sertifika hatasi sessizce
            // yutulmaz.
            args.push(END_OF_OPTIONS.into());
            args.push(format.to_string());
            args.push("-P".into());
            args.push(dir.to_string_lossy().to_string());
            args.push("-o".into());
            args.push(SAFE_OUTPUT_TEMPLATE.into());
            return args;
        }
        // Guvenli olmayan format kimligi sessizce yok sayilir (en iyi kalite).
        if let Some(format) = safe_format(format) {
            args.push("-f".into());
            args.push(format.to_string());
            // Ses+video ayriysa tek dosyada birlestir.
            args.push("--merge-output-format".into());
            args.push("mp4".into());
        }
    }
    args.push("-P".into());
    args.push(dir.to_string_lossy().to_string());
    args.push("-o".into());
    args.push(SAFE_OUTPUT_TEMPLATE.into());
    // `--` olmadan `-` ile baslayan URL secenek sayilir (arguman enjeksiyonu).
    args.push(END_OF_OPTIONS.into());
    args.push(url.into());
    args
}

/// Media işçisi (Faz B5, A6 artığı): tüm kayıt yazımları nesil
/// denetimlidir — duraklat→hızlı devam sonrası eski işçi yeni işçinin
/// durumunu `update_item_if_current` ile ezemez.
pub async fn run(state: Arc<AppState>, id: String, cancel: Arc<CancelToken>, generation: u64) {
    let Some(item) = state.item(&id) else { return };
    if item.status != Status::Downloading {
        return;
    }
    let settings = state.settings();
    let Some(binary) = resolve(&state.app, &settings.ytdlp_path) else {
        state.update_item_if_current(&id, generation, |d| {
            d.status = Status::Failed;
            d.error = Some("yt-dlp bulunamadi".into());
        });
        state.persist();
        state.emit_downloads();
        return;
    };

    let parts = state.parts_dir(&id);
    let _ = tokio::fs::create_dir_all(&parts).await;
    let print_file = parts.join("filepath.txt");
    let _ = tokio::fs::remove_file(&print_file).await;
    let title_file = parts.join("title.txt");
    let _ = tokio::fs::remove_file(&title_file).await;

    // İndirme başına proxy override: kayıt doluysa küresel ayar bastırılır
    // (`Some("")` → `--proxy`'siz, `Some(v)` → o proxy). Kayıt yoksa küresel.
    let effective_proxy = item.proxy_url.as_deref().unwrap_or(&settings.proxy_url);
    let mut cmd = tokio::process::Command::new(binary);
    cmd.args(network_args_with_proxy(
        settings.speed_limit_bytes(),
        effective_proxy,
    ))
    .args(auth_header_args(
        item.referer.as_deref(),
        item.cookie.as_deref(),
        item.extra_headers.as_ref(),
    ))
    .args(build_args(
        &item.url,
        &item.dir,
        &print_file,
        &title_file,
        item.format.as_deref(),
    ))
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        cmd.creation_flags(WINDOWS_NO_WINDOW);
    }

    let started_at = std::time::SystemTime::now();
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            state.update_item_if_current(&id, generation, |d| {
                d.status = Status::Failed;
                d.error = Some(format!("yt-dlp baslatilamadi: {err}"));
            });
            state.persist();
            state.emit_downloads();
            return;
        }
    };

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let reader_state = state.clone();
    let reader_id = id.clone();
    let reader_generation = generation;
    let reader = stdout.map(|stdout| {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Some(payload) = line.strip_prefix(PROGRESS_PREFIX) else {
                    continue;
                };
                if let Some((downloaded, total, percent)) = parse_progress(payload) {
                    reader_state.update_item_if_current(&reader_id, reader_generation, |d| {
                        d.downloaded_bytes = downloaded;
                        if total.is_some() {
                            d.total_bytes = total;
                        }
                        d.progress = percent
                            .map(|p| (p / 100.0).clamp(0.0, 1.0))
                            .or_else(|| {
                                total.map(|t| (downloaded as f64 / t as f64).clamp(0.0, 1.0))
                            })
                            .or(d.progress);
                    });
                }
            }
        })
    });

    let stderr_task = stderr.map(|stderr| {
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            let mut tail: Vec<String> = Vec::new();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    tail.push(line);
                    if tail.len() > 40 {
                        tail.remove(0);
                    }
                }
            }
            tail.join("\n")
        })
    });

    let status = tokio::select! {
        _ = cancel.cancelled() => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            None
        }
        result = child.wait() => Some(result),
    };

    if let Some(reader) = reader {
        let _ = tokio::time::timeout(Duration::from_secs(2), reader).await;
    }
    let stderr_tail = match stderr_task {
        Some(task) => tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default(),
        None => String::new(),
    };

    if cancel.is_cancelled() {
        // Durumu komut (duraklat/iptal) belirledi; burada yalnizca hizi sifirla.
        state.update_item_if_current(&id, generation, |d| d.speed_bps = 0);
        state.persist();
        state.emit_downloads();
        return;
    }

    let success = matches!(&status, Some(Ok(s)) if s.success());
    if !success {
        let detail = if stderr_tail.trim().is_empty() {
            status
                .and_then(|r| r.ok())
                .map(|s| format!("yt-dlp {s} ile cikti"))
                .unwrap_or_else(|| "yt-dlp calistirilamadi".into())
        } else {
            stderr_tail
                .lines()
                .last()
                .unwrap_or("yt-dlp hatasi")
                .to_string()
        };
        state.update_item_if_current(&id, generation, |d| {
            d.status = Status::Failed;
            d.speed_bps = 0;
            d.error = Some(detail);
            d.finished_at = Some(chrono::Utc::now().timestamp());
        });
        state.persist();
        state.emit_downloads();
        return;
    }

    let printed = tokio::fs::read_to_string(&print_file)
        .await
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let path = printed
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| newest_file_in(&item.dir, started_at));

    let Some(path) = path else {
        state.update_item_if_current(&id, generation, |d| {
            d.status = Status::Failed;
            d.error = Some("yt-dlp bitti ama olusan dosya bulunamadi".into());
        });
        state.persist();
        state.emit_downloads();
        return;
    };

    // yt-dlp guvenli `%(id)s.%(ext)s` ile indirdi; gorunen adi burada kuruyoruz.
    let title = tokio::fs::read_to_string(&title_file)
        .await
        .ok()
        .and_then(|raw| {
            raw.lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(str::to_string)
        });
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_string();
    let path = rename_to_display_name(&path, title.as_deref(), &ext);

    let size = tokio::fs::metadata(&path)
        .await
        .map(|m| m.len())
        .unwrap_or(0);
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&item.filename)
        .to_string();
    let _ = tokio::fs::remove_dir_all(&parts).await;

    state.update_item_if_current(&id, generation, |d| {
        d.status = Status::Completed;
        d.filename = filename.clone();
        d.total_bytes = Some(size);
        d.downloaded_bytes = size;
        d.progress = Some(1.0);
        d.speed_bps = 0;
        d.error = None;
        d.finished_at = Some(chrono::Utc::now().timestamp());
        d.file_path = Some(path.clone());
        // Faz C1/G2: tamamlanmış kayıt aynı kayıttan sürdürülmez; sırlar
        // (çerez/ek başlık/proxy) kalıcı kayıtta artık tutulmaz.
        d.clear_secrets_when_finished();
    });
    state.persist();
    state.emit_downloads();
    state.notice(format!("Tamamlandi: {filename}"), "success");
}

/// Indirilen dosyayi baslik tabanli, Windows-guvenli bir ada tasir.
/// Yeniden adlandirma basarisiz olursa eski yol korunur (indirme bozulmaz).
fn rename_to_display_name(path: &Path, title: Option<&str>, ext: &str) -> PathBuf {
    let Some(title) = title else {
        return path.to_path_buf();
    };
    let Some(name) = display_filename(title, ext) else {
        return path.to_path_buf();
    };
    let dir = match path.parent() {
        Some(dir) => dir,
        None => return path.to_path_buf(),
    };
    let target = crate::util::unique_path(dir, &name);
    if target == path {
        return path.to_path_buf();
    }
    match std::fs::rename(path, &target) {
        Ok(()) => target,
        Err(err) => {
            eprintln!("[hydra] yeniden adlandirma basarisiz: {err}");
            path.to_path_buf()
        }
    }
}

fn newest_file_in(dir: &Path, since: std::time::SystemTime) -> Option<PathBuf> {
    let threshold = since.checked_sub(Duration::from_secs(5)).unwrap_or(since);
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if let Ok(modified) = entry.metadata().and_then(|m| m.modified()) {
            if modified < threshold {
                continue;
            }
            if best.as_ref().map(|(t, _)| modified > *t).unwrap_or(true) {
                best = Some((modified, path));
            }
        }
    }
    best.map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Faz B5 (A6 artığı): işçi yazımları nesil denetimli olmalı —
    /// dosyada çıplak `update_item(&` kalırsa eski işçi yeni işçiyi ezebilir.
    #[test]
    fn isci_yazimlari_nesil_denetimli() {
        let src = include_str!("ytdlp.rs");
        assert!(
            src.contains("update_item_if_current(&id, generation"),
            "run() nesil denetimli yazim kullanmali"
        );
        assert!(
            src.contains("update_item_if_current(&reader_id, reader_generation"),
            "ilerleme okuyucusu da nesil denetimli olmali"
        );
        // İğneler bölünerek yazılır: testin kendi metni de dosyada.
        let bare = concat!(".update_item(&", "id,");
        let bare_reader = concat!(".update_item(&", "reader_id,");
        assert!(
            !src.contains(bare) && !src.contains(bare_reader),
            "ciplak update_item kalmamali"
        );
    }

    #[test]
    fn surum_onbellegi_yola_gore_calisir() {
        let bir = Path::new("C:/ornek/yt-dlp.exe");
        let iki = Path::new("C:/ornek/baska.exe");
        invalidate_version_cache();
        assert!(cached_version(bir).is_none(), "bos önbellek None döner");

        store_version(bir, Some("2026.10.21".into()));
        assert_eq!(
            cached_version(bir),
            Some(Some("2026.10.21".to_string())),
            "kaydedilen sürüm geri döner"
        );
        assert!(
            cached_version(iki).is_none(),
            "başka yol için önbellek kullanılmaz"
        );

        // Başarısız `--version` de önbelleğe girer (tekrar tekrar süreç açılmasın).
        store_version(bir, None);
        assert_eq!(cached_version(bir), Some(None));

        invalidate_version_cache();
        assert!(cached_version(bir).is_none(), "temizleme sonrası boş");
    }

    #[test]
    fn ilerleme_satiri_cozulur() {
        assert_eq!(
            parse_progress("1024|2048|4096| 25.0%"),
            Some((1024, Some(4096), Some(25.0)))
        );
        assert_eq!(parse_progress("NA|NA|NA|NA"), None);
        assert_eq!(
            parse_progress("500|1000|NA|50.0%"),
            Some((500, Some(1000), Some(50.0)))
        );
        assert_eq!(parse_progress("1,234|NA|NA|NA"), Some((1234, None, None)));
    }

    #[test]
    fn ag_ayarlari_parca_ve_hiz_limiti() {
        // Parcalar eszamanli cekilir (yt-dlp varsayilani tek tek = yavas).
        let unlimited = network_args_with_proxy(0, "");
        assert!(unlimited
            .windows(2)
            .any(|w| w == ["--concurrent-fragments", "4"]));
        assert!(!unlimited.iter().any(|a| a == "--limit-rate"));

        // Hiz limiti ayarliysa medya indirmesi de uyar (bayt/sn).
        let limited = network_args_with_proxy(1024 * 512, "");
        let index = limited
            .iter()
            .position(|a| a == "--limit-rate")
            .expect("--limit-rate yok");
        assert_eq!(limited[index + 1], (1024 * 512).to_string());
    }

    #[test]
    fn cerez_ve_referer_yt_dlp_argumanlarina_eklenir() {
        let args = auth_header_args(Some("https://site/izle"), Some("sid=abc; x=1"), None);
        let referer = args
            .iter()
            .position(|a| a == "--referer")
            .expect("--referer yok");
        assert_eq!(args[referer + 1], "https://site/izle");
        let header = args
            .iter()
            .position(|a| a == "--add-header")
            .expect("--add-header yok");
        assert_eq!(args[header + 1], "Cookie: sid=abc; x=1");

        // Bos degerler arguman uretmez.
        assert!(auth_header_args(None, None, None).is_empty());
        assert!(auth_header_args(Some("  "), Some(""), None).is_empty());

        // Baslik enjeksiyonu: CRLF iceren cerez eklenmez.
        let injected = auth_header_args(None, Some("sid=1\r\nX-Kotu: 1"), None);
        assert!(
            !injected.iter().any(|a| a == "--add-header"),
            "CRLF reddedilmeli"
        );
        // Referer'da da ayni kural.
        let injected_ref = auth_header_args(Some("https://x/\nX: 1"), None, None);
        assert!(!injected_ref.iter().any(|a| a == "--referer"));
    }

    #[test]
    fn ek_basliklar_yt_dlp_argumanlarina_eklenir() {
        use std::collections::BTreeMap;
        // Extra başlıklar --add-header çifti olur.
        let extra = BTreeMap::from([("X-Ozel".to_string(), "deger".to_string())]);
        let args = auth_header_args(None, None, Some(&extra));
        let header = args
            .iter()
            .position(|a| a == "--add-header")
            .expect("--add-header yok");
        assert_eq!(args[header + 1], "X-Ozel: deger");

        // Ayrı cookie/referer alanları extra'daki aynı adı ezer: extra'daki
        // Cookie/Referer hiç eklenmez, alanlarınki gider.
        let clash = BTreeMap::from([
            ("Cookie".to_string(), "extra=1".to_string()),
            ("Referer".to_string(), "https://extra/".to_string()),
            ("X-Ozel".to_string(), "kalir".to_string()),
        ]);
        let args = auth_header_args(Some("https://site/izle"), Some("sid=gercek"), Some(&clash));
        assert!(!args.iter().any(|a| a == "Cookie: extra=1"), "{args:?}");
        assert!(
            !args.iter().any(|a| a.contains("https://extra/")),
            "{args:?}"
        );
        assert!(args.iter().any(|a| a == "Cookie: sid=gercek"), "{args:?}");
        let referer = args
            .iter()
            .position(|a| a == "--referer")
            .expect("--referer yok");
        assert_eq!(args[referer + 1], "https://site/izle");
        assert!(args.iter().any(|a| a == "X-Ozel: kalir"), "{args:?}");

        // Alan boşsa extra'daki Cookie düşmez (öncelik yalnız dolu alanı ezer).
        let args = auth_header_args(None, None, Some(&clash));
        assert!(args.iter().any(|a| a == "Cookie: extra=1"), "{args:?}");

        // Korunan adlar (Range/Host) ve enjeksiyonlu değerler atlanır.
        let bad = BTreeMap::from([
            ("Range".to_string(), "bytes=0-1".to_string()),
            ("host".to_string(), "baska-host".to_string()),
            ("X-Kotu".to_string(), "1\r\nX: 2".to_string()),
            ("Kotu Ad".to_string(), "1".to_string()),
        ]);
        let args = auth_header_args(None, None, Some(&bad));
        assert!(
            args.is_empty(),
            "korunan/bozuk başlıklar atlanmalı: {args:?}"
        );
    }

    #[test]
    fn proxy_argumani_eklenir_ve_guvenli() {
        // Proxy ayarliysa --proxy <adres> eklenir.
        let with_proxy = network_args_with_proxy(0, "socks5://127.0.0.1:1080");
        let index = with_proxy
            .iter()
            .position(|a| a == "--proxy")
            .expect("--proxy yok");
        assert_eq!(with_proxy[index + 1], "socks5://127.0.0.1:1080");

        // Bos/whitespace: eklenmez.
        assert!(!network_args_with_proxy(0, "")
            .iter()
            .any(|a| a == "--proxy"));
        assert!(!network_args_with_proxy(0, "   ")
            .iter()
            .any(|a| a == "--proxy"));

        // '-' ile baslayan deger secenek kaydirmasi olur; kabul edilmez.
        assert!(!network_args_with_proxy(0, "--exec=calc")
            .iter()
            .any(|a| a == "--proxy"));
    }

    #[test]
    fn argumanlar_guvenli() {
        let args = build_args(
            "https://x/y",
            Path::new("C:/out"),
            Path::new("C:/tmp/p.txt"),
            Path::new("C:/tmp/t.txt"),
            None,
        );
        assert!(args.contains(&"--no-playlist".to_string()));
        assert!(args.contains(&"--continue".to_string()));
        assert!(args.contains(&"C:/out".to_string()));
        assert_eq!(args.last().unwrap(), "https://x/y");
        assert!(args.iter().any(|a| a.contains(PROGRESS_PREFIX)));
        // URL'den hemen once `--` olmali, yoksa `--exec=...` gibi bir "URL"
        // yt-dlp tarafindan secenek sayilir (arguman enjeksiyonu).
        let url_index = args.len() - 1;
        assert_eq!(args[url_index - 1], END_OF_OPTIONS);
    }

    #[test]
    fn secenek_gibi_gorunen_url_enjekte_edilemez() {
        // Saldirgan "URL" olarak yt-dlp secenegi verirse `--` bunu pozisyonel yapar.
        let args = build_args(
            "--exec=calc.exe",
            Path::new("C:/out"),
            Path::new("C:/tmp/p.txt"),
            Path::new("C:/tmp/t.txt"),
            None,
        );
        let pos = args
            .iter()
            .position(|a| a == END_OF_OPTIONS)
            .expect("`--` yok");
        assert_eq!(
            args[pos + 1],
            "--exec=calc.exe",
            "deger `--` sonrasinda pozisyonel olmali"
        );
    }

    #[test]
    fn guvensiz_format_kimligi_reddedilir() {
        // Secenek kaçirma denemeleri.
        for kotu in ["--exec=calc", "-f", "--config-location=x", "", "  "] {
            assert_eq!(safe_format(kotu), None, "reddedilmeli: {kotu}");
        }
        // Gercek format secicileri gecer.
        for iyi in ["137+140", "bestvideo+bestaudio/best", "hls-720", "22"] {
            assert_eq!(safe_format(iyi), Some(iyi), "kabul edilmeli: {iyi}");
        }
    }

    #[test]
    fn guvensiz_format_args_a_girmez() {
        let args = build_args(
            "https://x/y",
            Path::new("C:/out"),
            Path::new("C:/tmp/p.txt"),
            Path::new("C:/tmp/t.txt"),
            Some("--exec=calc"),
        );
        assert!(
            !args.iter().any(|a| a == "--exec=calc"),
            "kotu format args'a girmemeli: {args:?}"
        );
        assert!(!args.contains(&"-f".to_string()), "-f hic eklenmemeli");
    }

    #[test]
    fn format_verilirse_f_eklenir() {
        let args = build_args(
            "https://x/y",
            Path::new("C:/out"),
            Path::new("C:/tmp/p.txt"),
            Path::new("C:/tmp/t.txt"),
            Some("137+140"),
        );
        let index = args.iter().position(|a| a == "-f").expect("-f yok");
        assert_eq!(args[index + 1], "137+140");
        assert_eq!(args.last().unwrap(), "https://x/y");
    }

    #[test]
    fn manifest_formati_url_olarak_indirilir() {
        let args = build_args(
            "https://x/y",
            Path::new("C:/out"),
            Path::new("C:/tmp/p.txt"),
            Path::new("C:/tmp/t.txt"),
            Some("https://cdn/x/1080.m3u8"),
        );
        assert!(args.contains(&"https://cdn/x/1080.m3u8".to_string()));
        assert!(!args.contains(&"-f".to_string()));
        // H7: format URL dalinda da TLS dogrulamasi kapanmaz.
        assert!(
            !args.contains(&"--no-check-certificates".to_string()),
            "TLS dogrulamasi her zaman acik olmali"
        );
        assert_eq!(args.last().unwrap(), "%(id)s.%(ext)s");
    }

    #[test]
    fn format_listesi_cozulur() {
        let json = serde_json::json!({
            "title": "Ornek Video",
            "is_live": false,
            "formats": [
                {"format_id": "137", "ext": "mp4", "height": 1080, "filesize": 50_000_000,
                 "vcodec": "avc1.640028", "acodec": "none", "format_note": "1080p"},
                {"format_id": "140", "ext": "m4a", "height": null, "filesize_approx": 4_000_000,
                 "vcodec": "none", "acodec": "mp4a.40.2", "format_note": "medium"},
                {"format_id": "sb0", "ext": "mhtml", "vcodec": "none", "acodec": "none"}
            ]
        });
        let info = parse_info(&json.to_string()).expect("json cozulemedi");
        assert_eq!(info.title.as_deref(), Some("Ornek Video"));
        assert_eq!(info.formats.len(), 3, "parse_info ham listeyi dondurur");
        assert_eq!(info.formats[0].height, Some(1080));
        assert!(info.formats[0].label().contains("1080p"));
        let audio = info
            .formats
            .iter()
            .find(|f| f.format_id == "140")
            .expect("ses formati yok");
        assert_eq!(audio.filesize.or(audio.filesize_approx), Some(4_000_000));
        assert!(audio.label().contains("ses"));
    }

    #[test]
    fn gorunen_ad_windows_guvenli() {
        // Gercek hata: basliktaki ':' Windows'ta yasak, yt-dlp errno 22 veriyordu.
        let name = display_filename(
            "Kimi K3.1 Pro'yu Canlı Zorluyoruz: Açık Model Nereye Kadar Gider?",
            "mp4",
        )
        .expect("ad uretilmedi");
        assert!(!name.contains(':'), "iki nokta kalmamali: {name}");
        assert!(name.ends_with(".mp4"));
        assert!(name.contains("Kimi K3.1"));

        // Baslik bossa ad uretme, mevcut ad korunur.
        assert_eq!(display_filename("   ", "mp4"), None);
        // Uzanti noktayla da verilse tek nokta kalsin.
        assert_eq!(
            display_filename("rapor", ".pdf").as_deref(),
            Some("rapor.pdf")
        );
        // Uzanti bossa nokta eklenmesin.
        assert_eq!(display_filename("arsiv", "").as_deref(), Some("arsiv"));
    }

    #[test]
    fn yt_dlp_guvenli_sablon_kullanir() {
        let args = build_args(
            "https://x/y",
            Path::new("C:/out"),
            Path::new("C:/tmp/p.txt"),
            Path::new("C:/tmp/t.txt"),
            Some("137"),
        );
        let idx = args.iter().position(|a| a == "-o").expect("-o yok");
        assert_eq!(args[idx + 1], "%(id)s.%(ext)s", "baslik sablonda olmamali");
        assert!(args.contains(&"--windows-filenames".to_string()));
        // Baslik ayri dosyaya yazilmali (gorunen ad icin).
        let pidx = args
            .iter()
            .position(|a| a == "before_dl:%(title)s")
            .expect("baslik yazdirma yok");
        assert_eq!(args[pidx + 1], "C:/tmp/t.txt");
    }

    #[test]
    fn yeniden_adlandirma_guvenli_ada_tasir() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("dQw4w9WgXcQ.mp4");
        std::fs::write(&src, b"x").unwrap();
        let out = rename_to_display_name(
            &src,
            Some("Kimi K3.1 Pro'yu Canlı Zorluyoruz: Açık Model"),
            "mp4",
        );
        assert!(out.is_file(), "hedef dosya yok: {out:?}");
        assert!(!src.exists(), "eski dosya kalmamali");
        let name = out.file_name().unwrap().to_string_lossy().to_string();
        assert!(!name.contains(':'), "yasak karakter: {name}");
        assert!(name.ends_with(".mp4"));

        // Baslik yoksa dosya yerinde kalir.
        let out2 = rename_to_display_name(&out, None, "mp4");
        assert_eq!(out2, out);
    }

    /// Faz C1/G6: saf SHA-256 bilinen vektörlerle (FIPS 180-4 örnekleri).
    #[test]
    fn sha256_bilinen_vektorler() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // 56 baytlık vektör: dolgu sınırı (56→64) senaryosu.
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    /// G6: parçalı besleme tek seferlikle aynı özeti verir (sınır aşımı);
    /// dosya özeti de bellek özetiyle aynıdır.
    #[test]
    fn sha256_parcali_ve_dosya_ozeti_ayni() {
        let data: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        let mut whole = Sha256::new();
        whole.update(&data);
        let whole_hex = whole.finalize_hex();

        let mut chunked = Sha256::new();
        for piece in data.chunks(63) {
            chunked.update(piece);
        }
        assert_eq!(
            chunked.finalize_hex(),
            whole_hex,
            "parcali ozet tek seferle ayni olmali"
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("yt-dlp.exe");
        std::fs::write(&path, &data).unwrap();
        assert_eq!(sha256_file_hex(&path).unwrap(), whole_hex);
    }

    /// G6: SHA2-256SUMS ayrıştırma + eşleşme kararı (saf fonksiyonlar).
    #[test]
    fn sha256sums_ayristirilir_ve_dogrulanir() {
        // 2026.12.12 yayınındaki gerçek satır biçimi.
        let sums = "\
64dc23fcd1838b1c085d20b4e60c63add7d8847f93348f58f28dc91ddf9a07cf  yt-dlp\n\
4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6  yt-dlp.exe\n";
        assert_eq!(
            parse_sha256_sums(sums, "yt-dlp.exe").as_deref(),
            Some("4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6")
        );
        assert_eq!(parse_sha256_sums(sums, "yok.exe"), None);
        // İkili işaretli satır (`*ad`) ve büyük harfli hex kabul edilir.
        let marked =
            "4ECF269CF8D492DF9A1E5C8B52658A2B531BB18CB7739045229707FA3D8C76B6 *yt-dlp.exe\n";
        assert_eq!(
            parse_sha256_sums(marked, "yt-dlp.exe").as_deref(),
            Some("4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6")
        );
        // Eşleşme kararı: bire bir / büyük harf eşleşir, farklı ya da
        // kısa değer eşleşmez.
        let good = "4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6";
        assert!(checksum_matches(good, good));
        assert!(checksum_matches(&good.to_uppercase(), good));
        assert!(!checksum_matches(good, &"0".repeat(64)));
        assert!(!checksum_matches("kisa", good));
        // Bozuk satır beklenen kaydı gizlemez.
        let bozuk = format!("bozuk-satir\n{good}  yt-dlp.exe\n");
        assert_eq!(
            parse_sha256_sums(&bozuk, "yt-dlp.exe").as_deref(),
            Some(good)
        );
    }

    /// G6: sürüm sabitlenirse ikili ve sums aynı etiketten; yoksa
    /// `latest/download` desenine düşülür.
    #[test]
    fn sums_adresleri_etikete_sabitlenir() {
        let (bin, sums) = release_asset_urls(Some("2026.12.12"));
        assert_eq!(
            bin,
            "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/yt-dlp.exe"
        );
        assert_eq!(
            sums,
            "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/SHA2-256SUMS"
        );
        let (bin2, sums2) = release_asset_urls(None);
        assert_eq!(bin2, YTDLP_DOWNLOAD_URL);
        assert!(sums2.ends_with("/latest/download/SHA2-256SUMS"));
        let (_, sums3) = release_asset_urls(Some("  "));
        assert!(
            sums3.ends_with("/latest/download/SHA2-256SUMS"),
            "bos etiket latest sayilir"
        );
    }

    #[test]
    fn kurulum_sabitleri_tutarli() {
        assert!(YTDLP_DOWNLOAD_URL.starts_with("https://github.com/yt-dlp/yt-dlp/releases/"));
        assert!(YTDLP_DOWNLOAD_URL.ends_with("yt-dlp.exe"));
        assert!(binary_names()[0].starts_with("yt-dlp"));
        assert!(YTDLP_LATEST_API.starts_with("https://api.github.com/repos/yt-dlp/"));
    }

    // --- sürüm karşılaştırma (otomatik güncelleme) -------------------------

    #[test]
    fn surum_bilesenleri_ayrilir() {
        assert_eq!(version_parts("2026.10.26"), vec![2026, 10, 26]);
        assert_eq!(version_parts("  2026.10.26  "), vec![2026, 10, 26]);
        // Yeniden yayın / nightly ek bileşenleri korunur.
        assert_eq!(version_parts("2026.10.26.1"), vec![2026, 10, 26, 1]);
        assert_eq!(
            version_parts("2026.10.26.123456"),
            vec![2026, 10, 26, 123456]
        );
        // Çöp girdi boş döner (panik yok).
        assert!(version_parts("").is_empty());
        assert!(version_parts("bilinmiyor").is_empty());
    }

    #[test]
    fn yeni_surum_dogru_anlasilir() {
        assert!(is_newer("2026.11.01", "2026.10.26"));
        assert!(!is_newer("2026.10.26", "2026.11.01"));
        assert!(
            !is_newer("2026.10.26", "2026.10.26"),
            "aynı sürüm güncelleme değil"
        );
        // Ek bileşen: 2026.10.26.1 > 2026.10.26
        assert!(is_newer("2026.10.26.1", "2026.10.26"));
        assert!(!is_newer("2026.10.26", "2026.10.26.1"));
        // Eksik bileşen 0 sayılır: 2026.10 == 2026.10.0
        assert!(!is_newer("2026.10", "2026.10.0"));
        assert!(!is_newer("2026.10.0", "2026.10"));
        // Yıl sınırı: 2027.01 eskidir, 2026.12'den yeni.
        assert!(is_newer("2027.01.01", "2026.12.31"));
    }

    #[test]
    fn bilinmeyen_kurulu_surum_guncellenebilir_sayilir() {
        // Kurulu sürüm okunamıyorsa kullanıcı güncelleyebilmeli.
        assert!(is_newer("2026.10.26", ""));
        assert!(is_newer("2026.10.26", "bozuk"));
        // Ama son sürüm okunamıyorsa "güncelleme var" demeyiz (yanlış yönlendirme).
        assert!(!is_newer("", "2026.10.26"));
        assert!(!is_newer("bozuk", "2026.10.26"));
    }

    #[test]
    fn github_yanitindan_surum_okunur() {
        let json = r#"{"tag_name":"2026.11.01","name":"yt-dlp 2026.11.01"}"#;
        assert_eq!(parse_latest_tag(json).unwrap(), "2026.11.01");

        // Boşluklu tag temizlenir.
        assert_eq!(
            parse_latest_tag(r#"{"tag_name":"  2026.11.01  "}"#).unwrap(),
            "2026.11.01"
        );

        // Alan yoksa / boşsa / biçim tanınmıyorsa hata (sessizce 0 kabul etme).
        assert!(parse_latest_tag(r#"{"name":"x"}"#).is_err());
        assert!(parse_latest_tag(r#"{"tag_name":""}"#).is_err());
        assert!(parse_latest_tag(r#"{"tag_name":"gece"}"#).is_err());
        assert!(parse_latest_tag("HTML sayfası").is_err());
    }
}
