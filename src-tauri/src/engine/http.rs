//! Segmentli HTTP indirme: Range, devam ettirme, iptal ve hiz limiti.

use super::{CancelToken, RateLimiter};
use crate::model::Segment;
use crate::util;
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use reqwest::header::{
    ACCEPT_ENCODING, ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE,
    CONTENT_TYPE, COOKIE, ETAG, IF_RANGE, RANGE, REFERER, RETRY_AFTER,
};
use reqwest::{Client, StatusCode};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::fs::{self, OpenOptions};
use tokio::io::AsyncWriteExt;

pub const DEFAULT_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0 Safari/537.36 HydraDL/0.1";

/// Gecici hatada ust uste kac kez denenecegi (ilk deneme dahil).
pub const MAX_ATTEMPTS: u32 = 5;
/// Sunucu askida kaldiysa (30 sn boyunca tek bayt yok) kac kez denenir.
///
/// Neden 1: gercek askida kalma anlik bir blip degildir (o "connection reset"
/// olarak gelir, `Network` sayilir). Ayni sunucuya tekrar sormak kullaniciyi
/// 30 sn daha bekletmekten baska ise yaramaz; kullanici isterse elle dener.
const STALL_ATTEMPTS: u32 = 1;
/// Ilk tekrar denemeden onceki bekleme; her denemede ikiye katlanir.
const BASE_BACKOFF: Duration = Duration::from_millis(500);
/// Tek bir beklemenin ust siniri (`Retry-After` dahil).
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Yanit basliklarinin gelmesini beklerken ust sinir. Baglanti kuruldu ama
/// sunucu konusmuyorsa indirme sonsuza kadar asili kalmasin.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Govde akarken iki parca arasindaki en uzun sessizlik. Sunucu baglantiyi
/// acik tutup veri gondermezse bu sinirda vazgeceriz (gecici hata → yeniden dene).
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Gecici sunucu hatasi mi? 408/425/429 ve 5xx (501 haric) tekrar denenir.
pub fn is_retryable_status(status: StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 425 | 429)
        || (status.is_server_error() && status != StatusCode::NOT_IMPLEMENTED)
}

/// `Retry-After` basligini cozer: saniye (`120`) veya HTTP tarihi
/// (`Sun, 06 Nov 1994 08:49:37 GMT`) olabilir. Gecmis tarih → 0.
pub fn parse_retry_after(value: &str, now: DateTime<Utc>) -> Option<Duration> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(secs) = value.parse::<u64>() {
        // Sunucu sacmalamasin: en fazla 1 saat.
        return Some(Duration::from_secs(secs.min(3600)));
    }
    let when = DateTime::parse_from_rfc2822(value)
        .ok()?
        .with_timezone(&Utc);
    let delta = when.signed_duration_since(now);
    Some(delta.to_std().unwrap_or(Duration::ZERO))
}

/// `attempt` (0 tabanli) tekrar denemesinden once beklenecek sure.
/// `Retry-After` varsa ona uyulur; yoksa ustel geri cekilme + jitter.
pub fn backoff_delay(attempt: u32, retry_after: Option<Duration>, jitter_ms: u64) -> Duration {
    if let Some(after) = retry_after {
        return after.min(MAX_BACKOFF);
    }
    let factor = 1u64 << attempt.min(6);
    let base = BASE_BACKOFF.saturating_mul(factor.min(u32::MAX as u64) as u32);
    (base + Duration::from_millis(jitter_ms)).min(MAX_BACKOFF)
}

/// Segmentlerin ayni anda uyanmamasi icin kucuk, tekrarlanabilir jitter.
fn jitter_for(seg_index: usize, attempt: u32) -> u64 {
    ((seg_index as u64 * 97 + attempt as u64 * 41) % 4) * 60
}

/// Tekrar deneme bilgisini arayuze tasiyan geri cagri: (deneme, toplam, bekleme).
pub type RetryHook<'a> = &'a (dyn Fn(u32, u32, Duration) + Send + Sync);

#[derive(Debug, Clone, Default)]
pub struct Probe {
    pub total: Option<u64>,
    pub resumable: bool,
    pub filename: Option<String>,
    pub mime: Option<String>,
    /// Sunucudan gelen **güçlü** ETag (tırnaklı biçimiyle, örn. `"abc123"`).
    /// Zayıf (`W/`) ETag buraya **girmez** — `If-Range` için kullanılamaz.
    pub etag: Option<String>,
}

#[derive(Debug)]
pub enum HttpError {
    Cancelled,
    /// Sunucu Range'i yok saydi (200 dondu); tek baglantiya dusulmeli.
    RangeIgnored,
    /// Kaynak indirme sırasında değişti ya da dönen aralık istenenle
    /// uyumsuz: gövde yazılmaz, **tekrar denenmez** (sessiz birleştirme
    /// yerine açık kalıcı hata; kullanıcı kaydı görüp baştan başlatabilir).
    SourceChanged(String),
    /// Sunucu hata durumu dondurdu; `Retry-After` varsa saniye cinsinden.
    Status(u16, Option<Duration>),
    Network(String),
    Io(String),
    Incomplete(String),
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HttpError::Cancelled => write!(f, "iptal edildi"),
            HttpError::RangeIgnored => write!(f, "sunucu Range istegini yok saydi"),
            HttpError::SourceChanged(m) => write!(f, "kaynak değişti: {m}"),
            HttpError::Status(code, _) => write!(f, "sunucu {code} dondurdu"),
            HttpError::Network(m) => write!(f, "ag hatasi: {m}"),
            HttpError::Io(m) => write!(f, "disk hatasi: {m}"),
            HttpError::Incomplete(m) => write!(f, "eksik indirme: {m}"),
        }
    }
}

impl HttpError {
    /// Tekrar denemeye deger mi? (iptal, disk hatasi ve Range yok sayma hayir.)
    pub fn retry_after(&self) -> Option<Option<Duration>> {
        match self {
            HttpError::Status(code, after) => {
                let status = StatusCode::from_u16(*code).ok()?;
                is_retryable_status(status).then_some(*after)
            }
            HttpError::Network(_) | HttpError::Incomplete(_) => Some(None),
            _ => None,
        }
    }

    /// Sunucu askida mi kaldi (veri/yanit gelmedi)?
    ///
    /// Neden ayri: bu durumda tekrar denemek genelde sonuc vermez, bu yuzden
    /// daha az denenir (bkz. `attempt_budget`).
    pub fn is_stall(&self) -> bool {
        match self {
            HttpError::Network(message) => {
                message.contains("veri gondermedi") || message.contains("yanit vermedi")
            }
            _ => false,
        }
    }

    /// Bu hata icin en fazla kac deneme yapilir (ilk deneme dahil).
    pub fn attempt_budget(&self) -> u32 {
        if self.is_stall() {
            STALL_ATTEMPTS
        } else {
            MAX_ATTEMPTS
        }
    }
}

impl std::error::Error for HttpError {}

/// Testlerde ve varsayılan kurulumda kullanılan proxysiz istemci.
#[cfg(test)]
pub fn build_client() -> Client {
    build_client_with_proxy("")
}

fn base_client_builder() -> reqwest::ClientBuilder {
    Client::builder()
        .user_agent(DEFAULT_UA)
        .connect_timeout(std::time::Duration::from_secs(20))
        .pool_max_idle_per_host(20)
        .redirect(reqwest::redirect::Policy::limited(10))
}

/// Proxy destekli HTTP istemcisi.
///
/// `proxy` boşsa sistem varsayılanı (env değişkenleri) kullanılır. Kabul edilen
/// biçimler: `http://host:port`, `https://host:port`, `socks5://host:port`,
/// `socks5h://host:port`. Geçersiz değer **sessizce yok sayılmaz**: istemci
/// proxysiz kurulur ve `proxy_problem` ile neden bildirilir.
pub fn build_client_with_proxy(proxy: &str) -> Client {
    let mut builder = base_client_builder();
    if !proxy.trim().is_empty() {
        let url = proxy.trim();
        if let Ok(parsed) = reqwest::Proxy::all(url) {
            builder = builder.proxy(parsed);
        } else {
            eprintln!("[hydra] geçersiz proxy adresi yok sayıldı: {url}");
        }
    }
    builder.build().expect("reqwest client olusturulamadi")
}

/// İndirme başına proxy override istemcisi (Faz 2b).
///
/// Boş değer = bu indirmede proxy **yok** (env proxy'leri de kapatılır);
/// dolu değer tek proxy olarak uygulanır. Geçersiz adres `Err` döner:
/// override sessizce proxiesiz istemciye **düşürülmez**.
pub(crate) fn build_client_with_proxy_override(proxy: &str) -> Result<Client, String> {
    let mut builder = base_client_builder();
    let trimmed = proxy.trim();
    if trimmed.is_empty() {
        builder = builder.no_proxy();
    } else {
        let parsed = reqwest::Proxy::all(trimmed)
            .map_err(|e| format!("İndirme proxy adresi kurulamadı ({e}); adresi kontrol et"))?;
        builder = builder.proxy(parsed);
    }
    builder
        .build()
        .map_err(|e| format!("HTTP istemcisi kurulamadı: {e}"))
}

/// Proxy adresi geçerli mi? (ayar kaydında kullanıcıya geri bildirim için)
pub fn proxy_problem(proxy: &str) -> Option<String> {
    let trimmed = proxy.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let ok_scheme = ["http://", "https://", "socks5://", "socks5h://"]
        .iter()
        .any(|scheme| lower.starts_with(scheme));
    if !ok_scheme {
        return Some(
            "Proxy adresi http://, https://, socks5:// veya socks5h:// ile başlamalı".into(),
        );
    }
    if reqwest::Proxy::all(trimmed).is_err() {
        return Some("Proxy adresi çözümlenemedi (host:port biçimini kontrol et)".into());
    }
    None
}

fn parse_content_range(value: &str) -> Option<u64> {
    // "bytes 0-0/12345" veya "bytes 0-0/*"
    let total = value.rsplit('/').next()?.trim();
    if total == "*" {
        None
    } else {
        total.parse::<u64>().ok()
    }
}

/// `Content-Range: bytes <start>-<end>/<total>` ayrıştırır (`total` `*`
/// olabilir). Biçim bozuksa `None`.
fn parse_content_range_full(value: &str) -> Option<(u64, u64, Option<u64>)> {
    let rest = value.trim().strip_prefix("bytes ")?.trim();
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let start: u64 = start.trim().parse().ok()?;
    let end: u64 = end.trim().parse().ok()?;
    let total = total.trim();
    let total = if total == "*" {
        None
    } else {
        Some(total.parse::<u64>().ok()?)
    };
    (end >= start).then_some((start, end, total))
}

/// Güçlü ETag mi? Tırnaklı (`"..."`) ve `W/` öneksiz olmalı; zayıf ETag
/// `If-Range` doğrulamasında kaynak sürümünü kanıtlayamaz, saklanmaz da
/// gönderilmez de. Geçerliyse kırpılmış hâliyle döner.
pub fn strong_etag(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.len() > 8 * 1024
        || trimmed.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
    {
        return None;
    }
    // Zayıf gösterge: W/ (büyük/küçük fark etmez).
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("w/") {
        return None;
    }
    // Güçlü ETag tırnaklıdır; tırnaksız değer RFC'de ETag sayılmaz.
    let inner_ok = trimmed.len() >= 2
        && trimmed.starts_with('"')
        && trimmed.ends_with('"')
        && !trimmed[1..trimmed.len() - 1].contains('"');
    inner_ok.then(|| trimmed.to_string())
}

fn header_strong_etag(headers: &reqwest::header::HeaderMap) -> Option<String> {
    headers
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .and_then(strong_etag)
}

/// 206 yanıtının `Content-Range`'i istenen dilimle doğrulanır. Uyumsuzluk
/// kalıcı hatadır: yanlış aralığın gövdesi segment dosyasına **yazılmaz**.
///
/// - `want_start`: istenen ilk bayt (segment başlangıcı + diskten devam ofseti)
/// - `want_end`: segmentin son baytı (`None` = ucu açık akış, her bitiş kabul).
///   Dönen bitiş bundan **küçük** olamaz; büyük olabilir (sunucu isteğinden
///   fazlasını verebilir — yazıcı segment boyuyla keser).
/// - `expected_total`: probe'dan bilinen kaynak toplamı (`Some` ise
///   `Content-Range` totali bununla tutarlı olmalı; `*` total kabul edilir).
///   Segment listesinden türetilmez: tekil/kısmi segment çağrıları kaynak
///   toplamından küçük olabilir.
fn validate_partial_range(
    header_value: Option<&str>,
    want_start: u64,
    want_end: Option<u64>,
    expected_total: Option<u64>,
) -> Result<(), HttpError> {
    let mismatch = |detail: String| {
        let want_end_text = want_end
            .map(|e| e.to_string())
            .unwrap_or_else(|| "*".to_string());
        HttpError::SourceChanged(format!(
            "sunucu aralık uyumsuz (istenen {want_start}-{want_end_text}): {detail}"
        ))
    };
    let Some(value) = header_value else {
        return Err(mismatch("Content-Range başlığı yok".into()));
    };
    let Some((start, end, total)) = parse_content_range_full(value) else {
        return Err(mismatch(format!("Content-Range çözümlenemedi: {value:?}")));
    };
    if start != want_start {
        return Err(mismatch(format!(
            "başlangıç {start} != istenen {want_start}"
        )));
    }
    if let Some(want) = want_end {
        if end < want {
            return Err(mismatch(format!(
                "bitiş {end}, istenenin ({want}) altında — dilim kısa vaat edildi"
            )));
        }
    }
    if let Some(total) = total {
        if end >= total {
            return Err(mismatch(format!(
                "bitiş {end}, toplam {total} ile tutarsız"
            )));
        }
        if let Some(plan) = expected_total {
            if total != plan {
                return Err(mismatch(format!(
                    "toplam {total} != beklenen toplam {plan} (kaynak değişmiş olabilir)"
                )));
            }
        }
    }
    Ok(())
}

/// Indirmeden once boyut / Range destegi / dosya adi kesfet.
///
/// Gecici sunucu hatasinda (429/503/5xx) baglanti kurulurken de yeniden denenir;
/// aksi halde indirme hic baslamadan "sunucu 503 dondurdu" ile biterdi.
/// Basliksiz probe (testler ve basit cagrilar icin sarmalayici).
#[cfg(test)]
pub async fn probe(client: &Client, url: &str) -> Result<Probe, String> {
    probe_with(client, url, RequestHeaders::default()).await
}

/// Baslikli probe: giris isteyen sitelerde cerez/referer gerekir.
pub async fn probe_with(
    client: &Client,
    url: &str,
    headers: RequestHeaders<'_>,
) -> Result<Probe, String> {
    let mut attempt = 0u32;
    loop {
        match probe_once(client, url, headers, Timeouts::default()).await {
            Ok(probe) => return Ok(probe),
            Err(err) => {
                let Some(retry_after) = err.retry_after() else {
                    return Err(err.to_string());
                };
                attempt += 1;
                if attempt >= err.attempt_budget() {
                    // Kullaniciya durumu acik soyle: sessizce bekletmek kotu.
                    return Err(if err.is_stall() {
                        format!("{err} (sunucu yanit vermedi, tekrar denenmedi)")
                    } else {
                        format!("{err} ({attempt} deneme sonrası vazgeçildi)")
                    });
                }
                let delay = backoff_delay(attempt - 1, retry_after, jitter_for(0, attempt));
                tokio::time::sleep(delay).await;
            }
        }
    }
}

/// Tek bir probe denemesi (HEAD, olmazsa 1 baytlik Range). Zaman sinirlari
/// disaridan verilir: asida kalan sunucu probe'u da kilitlememeli.
async fn probe_once(
    client: &Client,
    url: &str,
    headers: RequestHeaders<'_>,
    timeouts: Timeouts,
) -> Result<Probe, HttpError> {
    let head_req = headers.apply_to(client.head(url).header(ACCEPT_ENCODING, "identity"));
    let head = tokio::time::timeout(timeouts.request, head_req.send())
        .await
        .map_err(|_| timed_out(timeouts.request))
        .and_then(|result| result.map_err(|e| HttpError::Network(e.to_string())));

    if let Ok(resp) = head {
        let retry_after = resp
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| parse_retry_after(v, Utc::now()));
        if resp.status().is_success() {
            let headers = resp.headers();
            let total = headers
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|n| *n > 0);
            let resumable = headers
                .get(ACCEPT_RANGES)
                .and_then(|v| v.to_str().ok())
                .map(|v| v.to_ascii_lowercase().contains("bytes"))
                .unwrap_or(false);
            return Ok(Probe {
                total,
                resumable,
                filename: headers
                    .get(CONTENT_DISPOSITION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(util::filename_from_disposition),
                mime: headers
                    .get(CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .map(|v| v.split(';').next().unwrap_or(v).trim().to_string()),
                etag: header_strong_etag(headers),
            });
        }
        // Gecici hata: GET'e dusmek yerine bekle ve tekrar dene.
        if is_retryable_status(resp.status()) {
            return Err(HttpError::Status(resp.status().as_u16(), retry_after));
        }
    }

    // HEAD desteklenmiyor / reddedildi: 1 baytlik Range ile dene.
    // Motor Range'i en son yazılır; `extra`'daki Range apply_to'da elenir.
    let range_req = headers
        .apply_to(client.get(url).header(ACCEPT_ENCODING, "identity"))
        .header(RANGE, "bytes=0-0");
    let resp = tokio::time::timeout(timeouts.request, range_req.send())
        .await
        .map_err(|_| timed_out(timeouts.request))?
        .map_err(|e| HttpError::Network(format!("baglanti kurulamadi: {e}")))?;

    let status = resp.status();
    let retry_after = resp
        .headers()
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| parse_retry_after(v, Utc::now()));
    if !status.is_success() {
        return Err(HttpError::Status(status.as_u16(), retry_after));
    }
    let headers = resp.headers();
    let ranged = status == StatusCode::PARTIAL_CONTENT;
    let total = if ranged {
        headers
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range)
    } else {
        headers
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
    };
    let resumable = ranged
        || headers
            .get(ACCEPT_RANGES)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.to_ascii_lowercase().contains("bytes"))
            .unwrap_or(false);

    Ok(Probe {
        total,
        resumable,
        filename: headers
            .get(CONTENT_DISPOSITION)
            .and_then(|v| v.to_str().ok())
            .and_then(util::filename_from_disposition),
        mime: headers
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.split(';').next().unwrap_or(v).trim().to_string()),
        etag: header_strong_etag(headers),
    })
}

/// Motorun kendi yazdığı başlıklar `extra` ile ezilemez (sözleşme):
/// `Range`'i motor kurar, `Host`'u reqwest hedeften türetir.
pub(crate) fn is_protected_header(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.eq_ignore_ascii_case("range")
        || trimmed.eq_ignore_ascii_case("host")
        || trimmed.eq_ignore_ascii_case("if-range")
}

/// Başlık adı token (RFC 7230) biçimde mi? Boşluk/`:`/kontrol karakteri içeren
/// ad istek hatasına yol açar; savunma derinliği için geçersiz ad atlanır.
pub(crate) fn safe_header_name(name: &str) -> Option<&str> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return None;
    }
    let ok = trimmed.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'.'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'|'
                    | b'~'
            )
    });
    ok.then_some(trimmed)
}

/// İstek başlıkları: sayfa adresi (Referer), oturum çerezi (Cookie) ve
/// indirme başına ek başlıklar (`extra`).
///
/// Çerez kullanıcı tarayıcısından gelir; **başlık enjeksiyonuna** karşı
/// temizlenir. `Cookie`/`Referer` değerlerinde CR/LF bulunursa o başlık
/// gönderilmez (istek kaçırma girişimi).
#[derive(Debug, Clone, Copy, Default)]
pub struct RequestHeaders<'a> {
    pub referer: Option<&'a str>,
    pub cookie: Option<&'a str>,
    /// İndirme başına ek başlıklar. `apply_to` ile uygulanır (Faz 2b);
    /// `Range`/`Host` korunur, ayrı `cookie`/`referer` alanları ezer.
    pub extra: Option<&'a [(String, String)]>,
}

impl<'a> RequestHeaders<'a> {
    pub fn new(referer: Option<&'a str>, cookie: Option<&'a str>) -> Self {
        Self {
            referer,
            cookie,
            extra: None,
        }
    }

    /// Ek başlıklarla birlikte kurar (worker köprüsü).
    pub fn with_extra(
        referer: Option<&'a str>,
        cookie: Option<&'a str>,
        extra: Option<&'a [(String, String)]>,
    ) -> Self {
        Self {
            referer,
            cookie,
            extra,
        }
    }

    /// Başlıkları isteğe uygular. Sıra sözleşmedeki önceliği kurar:
    /// önce `extra`, sonra ayrı `cookie`/`referer` — reqwest `header()`
    /// aynı adı (durum duyarsız) **değiştirir**, yani ayrı alanlar ezer.
    /// Çağıran motor kendi `Range`'ini bundan **sonra** yazmalıdır
    /// (`extra`'daki `Range` zaten elenir). Değerler `safe_value`,
    /// adlar `safe_header_name` ile doğrulanır; geçemeyen atlanır.
    pub fn apply_to(&self, mut request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        // reqwest `header()` değiştirmez, ekler: öncelik, çarpışan extra
        // girdilerini baştan eleyerek kurulur (ayrı alan doluysa yazılmaz).
        let cookie_wins = Self::safe_value(self.cookie.unwrap_or("")).is_some();
        let referer_wins = Self::safe_value(self.referer.unwrap_or("")).is_some();
        if let Some(extra) = self.extra {
            for (name, value) in extra {
                if is_protected_header(name) {
                    continue;
                }
                let lower = name.to_ascii_lowercase();
                if (cookie_wins && lower == "cookie") || (referer_wins && lower == "referer") {
                    continue;
                }
                let Some(name) = safe_header_name(name) else {
                    continue;
                };
                let Some(value) = Self::safe_value(value) else {
                    continue;
                };
                request = request.header(name, value);
            }
        }
        if let Some(referer) = Self::safe_value(self.referer.unwrap_or("")) {
            request = request.header(REFERER, referer);
        }
        if let Some(cookie) = Self::safe_value(self.cookie.unwrap_or("")) {
            request = request.header(COOKIE, cookie);
        }
        request
    }

    /// Başlık değeri güvenli mi? (CR/LF/NUL yok, boş değil, >8 KB değil)
    pub fn safe_value(value: &str) -> Option<&str> {
        let trimmed = value.trim();
        if trimmed.is_empty() || trimmed.len() > 8 * 1024 {
            return None;
        }
        // CR, LF ve NUL: başlık bölme / enjeksiyon.
        if trimmed.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            return None;
        }
        Some(trimmed)
    }
}

pub struct DownloadRequest<'a> {
    pub client: &'a Client,
    pub url: &'a str,
    /// Sayfa adresi + çerez (giriş isteyen siteler için).
    pub headers: RequestHeaders<'a>,
    pub segments: &'a [Segment],
    pub parts_dir: &'a Path,
    pub cancel: &'a CancelToken,
    pub progress: &'a [AtomicU64],
    pub limiter: &'a RateLimiter,
    /// Tekrar deneme basladiginda cagrilir (arayuzde "yeniden deneniyor" gostermek icin).
    pub on_retry: Option<RetryHook<'a>>,
    /// Probe'dan saklanan güçlü ETag; devam isteklerinde `If-Range` gönderilir.
    /// Zayıf değer geçse bile `strong_etag` ile ikinci kez doğrulanır.
    pub etag: Option<&'a str>,
    /// Probe'dan bilinen kaynak toplam boyutu; Content-Range totali bununla
    /// doğrulanır. `None` = bilinmiyor (yalnız başlangıç/bitiş doğrulanır).
    pub expected_total: Option<u64>,
}

/// Segmentleri paralel indirir. `progress[i]`, i. segmentin mutlak yazilmis
/// bayt sayisini tutar (manager oradan okur). Basarida tum parcalar tamdir.
pub async fn download_segments(request: DownloadRequest<'_>) -> Result<(), HttpError> {
    let DownloadRequest {
        client,
        url,
        headers,
        segments,
        parts_dir,
        cancel,
        progress,
        limiter,
        on_retry,
        etag,
        expected_total,
    } = request;
    fs::create_dir_all(parts_dir)
        .await
        .map_err(|e| HttpError::Io(e.to_string()))?;

    // Content-Range totali yalnız probe'dan bilinen_toplamla doğrulanır;
    // segment listesinden türetilmez (kısmi listeler kaynak toplamından
    // küçük olabilir — başlangıç/bitiş doğrulaması yine devrededir).
    // (expected_total probe'dan taşınır; segment listesinden türetilmez.)
    let strong = etag.and_then(strong_etag);

    let tasks = segments.iter().zip(progress.iter()).map(|(seg, done)| {
        download_one(
            client,
            url,
            headers,
            seg,
            parts_dir,
            cancel,
            done,
            limiter,
            on_retry,
            strong.as_deref(),
            expected_total,
        )
    });
    // Ilk kalici hata digerlerini de durdurur; yarim kalan parcalar sonraki denemede surer.
    futures_util::future::try_join_all(tasks).await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn download_one(
    client: &Client,
    url: &str,
    headers: RequestHeaders<'_>,
    seg: &Segment,
    parts_dir: &Path,
    cancel: &CancelToken,
    progress: &AtomicU64,
    limiter: &RateLimiter,
    on_retry: Option<RetryHook<'_>>,
    etag: Option<&str>,
    expected_total: Option<u64>,
) -> Result<(), HttpError> {
    let mut attempt = 0u32;
    loop {
        match attempt_once(
            client,
            url,
            headers,
            seg,
            parts_dir,
            cancel,
            progress,
            limiter,
            Timeouts::default(),
            etag,
            expected_total,
        )
        .await
        {
            Ok(()) => return Ok(()),
            Err(err) => {
                let Some(retry_after) = err.retry_after() else {
                    return Err(err);
                };
                // Askida kalma 5 kez degil 3 kez denenir (kullaniciyi bekletmemek icin).
                let budget = err.attempt_budget();
                attempt += 1;
                if attempt >= budget {
                    // Kullaniciya kac deneme yapildigini soyle.
                    return Err(HttpError::Network(format!(
                        "{err} ({attempt} deneme sonrası vazgeçildi)"
                    )));
                }
                let delay = backoff_delay(attempt - 1, retry_after, jitter_for(seg.index, attempt));
                if let Some(hook) = on_retry {
                    hook(attempt + 1, budget, delay);
                }
                // Beklerken iptal edilirse uyanmadan cik.
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = cancel.cancelled() => return Err(HttpError::Cancelled),
                }
            }
        }
    }
}

/// Tek bir deneme: kaldigi yerden Range ile indirir.
/// Zaman asimini standart bir ag hatasina cevirir (mesaj kullaniciya net).
fn timed_out(limit: Duration) -> HttpError {
    HttpError::Network(format!(
        "sunucu {} sn icinde yanit vermedi",
        limit.as_secs().max(1)
    ))
}

/// Tek bir denemenin zaman sinirlari. Testler kisa degerlerle calisir.
#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    /// Yanit basliklari gelene kadar.
    pub request: Duration,
    /// Govde akarken iki parca arasindaki en uzun sessizlik.
    pub idle: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            request: REQUEST_TIMEOUT,
            idle: IDLE_TIMEOUT,
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn attempt_once(
    client: &Client,
    url: &str,
    headers: RequestHeaders<'_>,
    seg: &Segment,
    parts_dir: &Path,
    cancel: &CancelToken,
    progress: &AtomicU64,
    limiter: &RateLimiter,
    timeouts: Timeouts,
    etag: Option<&str>,
    expected_total: Option<u64>,
) -> Result<(), HttpError> {
    let part = parts_dir.join(format!("{}.part", seg.index));
    let expected = seg.total_len();

    // Devam ofseti her denemede diskten yeniden okunur (değişmez 2):
    // kayıt (`seg.done`) diskle uyuşmasa da **diskteki gerçek boy** esas —
    // önceki denemenin yazıp kaydın gerisinde kaldığı baytlar kırpılmaz,
    // disk kayıttan küçükse de kayıt hayalî ilerleme sayılmaz. Yalnız
    // disk boyu segment uzunluğunu aşarsa (bozuk/yabancı veri) kırpılır.
    // `seg.done` bilerek kullanılmaz: aynı `seg` nesnesiyle yapılan
    // tekrar denemesi bayat kayıtla başlayıp üzerine yazardı.
    let disk_len = fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
    let mut done = match expected {
        Some(len) => disk_len.min(len),
        None => disk_len,
    };
    if disk_len != done {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&part)
            .await
            .map_err(|e| HttpError::Io(e.to_string()))?;
        file.set_len(done)
            .await
            .map_err(|e| HttpError::Io(e.to_string()))?;
    }
    progress.store(done, Ordering::Relaxed);

    if expected == Some(done) {
        return Ok(());
    }
    if cancel.is_cancelled() {
        return Err(HttpError::Cancelled);
    }

    // Ek başlıklar + çerez/referer (apply_to; CRLF'li değer atlanır).
    let mut request = headers.apply_to(
        client
            .get(url)
            .header(ACCEPT_ENCODING, "identity")
            .header(ACCEPT_RANGES, "bytes"),
    );
    let mut range_seg = seg.clone();
    range_seg.done = done;
    let requested_start = seg.start + done;
    let sent_range = range_seg.range_header();
    if let Some(range) = &sent_range {
        request = request.header(RANGE, range);
    }
    // Kaynak sürüm doğrulayıcısı: güçlü ETag varsa devam isteğine
    // If-Range eklenir. Sunucu sürüm uyumsuzsa Range'i yok sayıp 200
    // döner; bu durumda gövde mevcut parçayla sessizce birleştirilmez.
    let sent_if_range = sent_range.is_some() && etag.is_some();
    if sent_if_range {
        if let Some(etag) = etag {
            request = request.header(IF_RANGE, etag);
        }
    }

    let response = tokio::time::timeout(timeouts.request, request.send())
        .await
        .map_err(|_| {
            HttpError::Network(format!(
                "sunucu {} sn icinde yanit vermedi",
                timeouts.request.as_secs().max(1)
            ))
        })?
        .map_err(|e| HttpError::Network(e.to_string()))?;
    let status = response.status();
    let retry_after = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| parse_retry_after(v, Utc::now()));

    if status == StatusCode::RANGE_NOT_SATISFIABLE {
        if expected == Some(done) {
            return Ok(());
        }
        return Err(HttpError::Network("416 Range Not Satisfiable".into()));
    }
    if !status.is_success() {
        return Err(HttpError::Status(status.as_u16(), retry_after));
    }
    if status == StatusCode::PARTIAL_CONTENT {
        // Dönen aralık istenen dilimle doğrulanmadan hiçbir bayt yazılmaz.
        validate_partial_range(
            response
                .headers()
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
            requested_start,
            seg.end,
            expected_total,
        )?;
        // Sunucu If-Range'i yok sayıp **yeni** içeriğin aralığını 206 ile
        // verdiyse yanıt ETag'i saklananla karşılaştırılır: güçlü ve farklı
        // ETag = kaynak değişti (aralık doğrulaması tek başına yetmez).
        if let (Some(stored), Some(fresh)) = (etag, header_strong_etag(response.headers())) {
            if fresh != stored {
                return Err(HttpError::SourceChanged(format!(
                    "sunucu ETag'i değişti ({stored} -> {fresh}); aralık yeni içeriğe ait olabilir"
                )));
            }
        }
    } else if status == StatusCode::OK {
        // Range istedik ama tam gövde geldi.
        if sent_if_range {
            // If-Range'a rağmen 200: sürüm uyumsuzluğu (ya da Range yok
            // sayma). Yanıt ETag'i saklananla **aynıysa** kaynak aynı,
            // sunucu Range desteklemiyor demektir → RangeIgnored kurtarma
            // yolu (yönetici tek bağlantıyla baştan indirir, ETag'i siler).
            // Farklı/yoksa: kaynak değişmiş sayılır, kalıcı hata — gövde
            // mevcut parçayla sessizce birleştirilmez.
            let fresh = header_strong_etag(response.headers());
            let same_source = matches!((etag, &fresh), (Some(stored), Some(f)) if f == stored);
            if same_source {
                return Err(HttpError::RangeIgnored);
            }
            return Err(HttpError::SourceChanged(
                "If-Range sonrası sunucu 200 döndü (kaynak değişmiş olabilir)".into(),
            ));
        }
        if sent_range.is_some() {
            // If-Range yok: 200 ancak seg0 + tam dosya + sıfırdan başlıyorsa
            // gövdenin bütünü bu segmente aittir; aksi her durumda gövde
            // segment gibi yazılamaz (çok parçalı planda ilk parçayı sessizce
            // bozar, devamda eski baytların üstüne yeni içerik ekler).
            // `expected_total` manager tarafından probe boyutundan taşınır;
            // `None` yalnız tekil attempt_once çağrılarında (testler gibi)
            // olur ve gövde o çağıranın sorumluluğundadır — burada boyut
            // bilinmeden reddetme.
            let whole_file = seg.start == 0
                && done == 0
                && match (seg.end, expected_total) {
                    (Some(end), Some(total)) => end + 1 == total,
                    _ => true,
                };
            if !whole_file {
                return Err(HttpError::RangeIgnored);
            }
        }
        // Range gönderilmediyse (ucu açık akışın ilk isteği) 200 normaldir.
    }

    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(&part)
        .await
        .map_err(|e| HttpError::Io(e.to_string()))?;

    let mut stream = response.bytes_stream();
    loop {
        // Bosda kalma zaman asimi: sunucu baglantiyi acik tutup veri gondermezse
        // indirme sonsuza kadar asili kalmasin (gecici hata → yeniden denenir).
        let next = tokio::time::timeout(timeouts.idle, stream.next()).await;
        let chunk = match next {
            Err(_) => {
                let _ = file.flush().await;
                return Err(HttpError::Network(format!(
                    "sunucu {} sn boyunca veri gondermedi",
                    timeouts.idle.as_secs().max(1)
                )));
            }
            Ok(None) => break,
            Ok(Some(chunk)) => chunk,
        };
        if cancel.is_cancelled() {
            let _ = file.flush().await;
            return Err(HttpError::Cancelled);
        }
        let chunk = chunk.map_err(|e| HttpError::Network(e.to_string()))?;
        if chunk.is_empty() {
            continue;
        }
        let mut slice: &[u8] = &chunk;
        if let Some(len) = expected {
            let room = len.saturating_sub(done);
            if room == 0 {
                break;
            }
            if slice.len() as u64 > room {
                slice = &slice[..room as usize];
            }
        }
        file.write_all(slice)
            .await
            .map_err(|e| HttpError::Io(e.to_string()))?;
        done += slice.len() as u64;
        progress.store(done, Ordering::Relaxed);
        limiter.consume(slice.len() as u64).await;
    }

    file.flush()
        .await
        .map_err(|e| HttpError::Io(e.to_string()))?;
    drop(file);

    if cancel.is_cancelled() {
        return Err(HttpError::Cancelled);
    }
    if let Some(len) = expected {
        if done != len {
            return Err(HttpError::Incomplete(format!(
                "{}. parca: beklenen {len}, yazilan {done}",
                seg.index
            )));
        }
    }
    Ok(())
}

/// Parcalari tek dosyada birlestirir. Once kimlige ozgu gecici dosyaya
/// (`<hedef>.<sahip>.hydra-tmp`) yazip yeniden adlandirir; yarim kalan
/// birlestirme hedefi bozmaz. **Her hata yolunda** gecici dosya silinir
/// (yazma, klasor kurma ve yeniden adlandirma hatalari dahil; Faz 0
/// denetiminde rename-hatasi yolunda tmp kaldigi gorulmustu), parcalar
/// ise korunur: kullanici "yeniden dene" ile devam edebilir.
/// Üretim yolu `concat_parts_owned`'dır; bu sürüm yalnız testlerde yaşar.
#[cfg(test)]
pub async fn concat_parts(
    parts_dir: &Path,
    segments: &[Segment],
    target: &Path,
) -> Result<(), HttpError> {
    // Sahip kimligi: parca klasoru `parts/<indirme-kimligi>` desenindedir;
    // uyumsuz adlandirmalarda (testler gibi) klasor adi yeterince ozgudur.
    let owner = parts_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("owner");
    let tmp = util::temp_path_for(target, owner);
    if let Err(err) = write_parts_to(&tmp, parts_dir, segments).await {
        let _ = fs::remove_file(&tmp).await;
        return Err(err);
    }

    if let Some(parent) = target.parent() {
        if let Err(err) = fs::create_dir_all(parent).await {
            let _ = fs::remove_file(&tmp).await;
            return Err(HttpError::Io(err.to_string()));
        }
    }
    if let Err(err) = fs::rename(&tmp, target).await {
        let _ = fs::remove_file(&tmp).await;
        return Err(HttpError::Io(format!("yeniden adlandirma: {err}")));
    }
    Ok(())
}

/// Hedef secimi + yayinlamayi tek adimda yapan birlestirme (Faz A4):
/// gecici dosya **indirme kimligine** ozgudur
/// (`<hedef>.<owner>.hydra-tmp`), hedef adi yazma **sonrasinda**
/// `util::publish_unique_file` ile atomik sahiplenilir. Boylece ayni
/// adli iki indirme ayni anda biterse ikincisi "ad (1).ext" alir;
/// hicbir yayinlama digerinin hedefini ezmez, gecici dosyalar
/// karismaz. Hata yolunda gecici dosya silinir, parcalar korunur;
/// donen yol gercekten yayinlanan hedeftir.
pub async fn concat_parts_owned(
    parts_dir: &Path,
    segments: &[Segment],
    dir: &Path,
    filename: &str,
    owner: &str,
) -> Result<PathBuf, HttpError> {
    fs::create_dir_all(dir)
        .await
        .map_err(|e| HttpError::Io(e.to_string()))?;
    let tmp = util::temp_path_for(&dir.join(filename), owner);
    if let Err(err) = write_parts_to(&tmp, parts_dir, segments).await {
        let _ = fs::remove_file(&tmp).await;
        return Err(err);
    }
    match util::publish_unique_file(dir, filename, &tmp) {
        Ok(published) => Ok(published),
        Err(err) => {
            let _ = fs::remove_file(&tmp).await;
            Err(HttpError::Io(format!("yeniden adlandirma: {err}")))
        }
    }
}

/// Parcalari `tmp` dosyasina sirayla yazar ve diske indirir.
async fn write_parts_to(
    tmp: &Path,
    parts_dir: &Path,
    segments: &[Segment],
) -> Result<(), HttpError> {
    let mut out = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(tmp)
        .await
        .map_err(|e| HttpError::Io(e.to_string()))?;

    for seg in segments {
        let part = parts_dir.join(format!("{}.part", seg.index));
        let mut input = fs::File::open(&part)
            .await
            .map_err(|e| HttpError::Io(format!("{}: {e}", part.display())))?;
        tokio::io::copy(&mut input, &mut out)
            .await
            .map_err(|e| HttpError::Io(e.to_string()))?;
    }
    out.flush()
        .await
        .map_err(|e| HttpError::Io(e.to_string()))?;
    out.sync_all()
        .await
        .map_err(|e| HttpError::Io(e.to_string()))?;
    drop(out);
    Ok(())
}

pub async fn remove_dir(dir: &Path) {
    let _ = fs::remove_dir_all(dir).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::plan_segments;
    use axum::{
        body::Body,
        extract::State,
        http::{header, HeaderMap},
        response::Response,
        routing::get,
        Router,
    };
    use std::sync::Arc;

    /// Test sunucusu: `honor_range` false ise Range'i yok sayar.
    async fn spawn_file_server(data: Vec<u8>, honor_range: bool) -> String {
        async fn handler(
            State((data, honor)): State<(Arc<Vec<u8>>, bool)>,
            headers: HeaderMap,
        ) -> Response {
            let total = data.len() as u64;
            let range = headers
                .get(header::RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("bytes="));

            if honor {
                if let Some(range) = range {
                    let mut split = range.split('-');
                    let start: u64 = split.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                    let end: u64 = split
                        .next()
                        .filter(|s| !s.is_empty())
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(total.saturating_sub(1));
                    let start = start.min(total.saturating_sub(1));
                    let end = end.min(total.saturating_sub(1));
                    if start > end {
                        return Response::builder().status(416).body(Body::empty()).unwrap();
                    }
                    let slice = data[start as usize..=end as usize].to_vec();
                    return Response::builder()
                        .status(206)
                        .header(header::CONTENT_LENGTH, slice.len().to_string())
                        .header(
                            header::CONTENT_RANGE,
                            format!("bytes {start}-{end}/{total}"),
                        )
                        .header(header::ACCEPT_RANGES, "bytes")
                        .body(Body::from(slice))
                        .unwrap();
                }
            }

            let mut builder = Response::builder()
                .status(200)
                .header(header::CONTENT_LENGTH, total.to_string());
            if honor {
                builder = builder.header(header::ACCEPT_RANGES, "bytes");
            }
            builder.body(Body::from(data.as_ref().clone())).unwrap()
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/file", get(handler))
            .with_state((Arc::new(data), honor_range));
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}/file")
    }

    fn test_data(size: usize) -> Vec<u8> {
        (0..size).map(|i| (i % 251) as u8).collect()
    }

    /// Başlık yakalayan dosya sunucusu: her isteğin ilgili başlıklarını
    /// `(ad, değer)` listesine yazar ve Range'i onarır.
    type CaptureState = (Arc<Vec<u8>>, Arc<std::sync::Mutex<Vec<(String, String)>>>);

    async fn spawn_capture_server(
        data: Vec<u8>,
    ) -> (String, Arc<std::sync::Mutex<Vec<(String, String)>>>) {
        async fn handler(State((data, seen)): State<CaptureState>, headers: HeaderMap) -> Response {
            {
                let mut seen = seen.lock().unwrap();
                for name in ["x-ozel", "cookie", "referer", "range", "host", "if-range"] {
                    if let Some(value) = headers.get(name).and_then(|v| v.to_str().ok()) {
                        seen.push((name.to_string(), value.to_string()));
                    }
                }
            }
            let total = data.len() as u64;
            let range = headers
                .get(header::RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("bytes="));
            if let Some(range) = range {
                let mut split = range.split('-');
                let start: u64 = split.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                let end: u64 = split
                    .next()
                    .filter(|s| !s.is_empty())
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(total.saturating_sub(1));
                let start = start.min(total.saturating_sub(1));
                let end = end.min(total.saturating_sub(1));
                let slice = data[start as usize..=end as usize].to_vec();
                return Response::builder()
                    .status(206)
                    .header(header::CONTENT_LENGTH, slice.len().to_string())
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{end}/{total}"),
                    )
                    .header(header::ACCEPT_RANGES, "bytes")
                    .body(Body::from(slice))
                    .unwrap();
            }
            Response::builder()
                .status(200)
                .header(header::CONTENT_LENGTH, total.to_string())
                .header(header::ACCEPT_RANGES, "bytes")
                .body(Body::from(data.as_ref().clone()))
                .unwrap()
        }

        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/file", get(handler))
            .with_state((Arc::new(data), seen.clone()));
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}/file"), seen)
    }

    fn seen_values(seen: &Arc<std::sync::Mutex<Vec<(String, String)>>>, name: &str) -> Vec<String> {
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
            .collect()
    }

    /// Ilk `fail_times` istekte `status` donen, sonra normal servis eden sunucu.
    /// `retry_after` verilirse `Retry-After` basligi eklenir.
    async fn spawn_flaky_server(
        data: Vec<u8>,
        fail_times: usize,
        status: u16,
        retry_after: Option<String>,
    ) -> (String, Arc<AtomicU64>) {
        #[derive(Clone)]
        struct FlakyState {
            data: Arc<Vec<u8>>,
            fail_times: usize,
            status: u16,
            retry_after: Option<String>,
            hits: Arc<AtomicU64>,
        }

        async fn handler(State(st): State<FlakyState>, headers: HeaderMap) -> Response {
            let hit = st.hits.fetch_add(1, Ordering::SeqCst);
            if (hit as usize) < st.fail_times {
                let mut builder = Response::builder().status(st.status);
                if let Some(after) = &st.retry_after {
                    builder = builder.header(header::RETRY_AFTER, after);
                }
                return builder.body(Body::empty()).unwrap();
            }
            let total = st.data.len() as u64;
            let range = headers
                .get(header::RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("bytes="));
            if let Some(range) = range {
                let mut split = range.split('-');
                let start: u64 = split.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                let end: u64 = split
                    .next()
                    .filter(|s| !s.is_empty())
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(total.saturating_sub(1));
                let start = start.min(total.saturating_sub(1));
                let end = end.min(total.saturating_sub(1));
                let slice = st.data[start as usize..=end as usize].to_vec();
                return Response::builder()
                    .status(206)
                    .header(header::CONTENT_LENGTH, slice.len().to_string())
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{end}/{total}"),
                    )
                    .header(header::ACCEPT_RANGES, "bytes")
                    .body(Body::from(slice))
                    .unwrap();
            }
            Response::builder()
                .status(200)
                .header(header::CONTENT_LENGTH, total.to_string())
                .header(header::ACCEPT_RANGES, "bytes")
                .body(Body::from(st.data.as_ref().clone()))
                .unwrap()
        }

        let hits = Arc::new(AtomicU64::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/file", get(handler))
            .with_state(FlakyState {
                data: Arc::new(data),
                fail_times,
                status,
                retry_after,
                hits: hits.clone(),
            });
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}/file"), hits)
    }

    /// Tek segmentli bir istek yapar; (sonuc, deneme sayisi, beklemeler) doner.
    async fn try_single(
        url: &str,
        segments: &[Segment],
    ) -> (Result<(), HttpError>, u32, Vec<(u32, u64)>) {
        let client = build_client();
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        let progress: Vec<AtomicU64> = segments.iter().map(|_| AtomicU64::new(0)).collect();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hook = {
            let seen = seen.clone();
            move |attempt: u32, max: u32, wait: Duration| {
                assert!(attempt <= max);
                seen.lock()
                    .unwrap()
                    .push((attempt, wait.as_millis().min(u64::MAX as u128) as u64));
            }
        };
        let result = download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url,
            headers: RequestHeaders::default(),
            segments,
            parts_dir: &parts,
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: Some(&hook),
            etag: None,
        })
        .await;
        let snapshot = seen.lock().unwrap().clone();
        (result, snapshot.len() as u32, snapshot)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn gecici_503_tekrar_denenir_ve_tamamlanir() {
        let data = test_data(60_000);
        let (url, hits) = spawn_flaky_server(data.clone(), 2, 503, None).await;
        let segments = vec![Segment {
            index: 0,
            start: 0,
            end: Some(data.len() as u64 - 1),
            done: 0,
        }];
        let (result, retries, waits) = try_single(&url, &segments).await;
        assert!(result.is_ok(), "sonuc: {result:?}");
        assert_eq!(retries, 2, "iki kez yeniden denendi: {waits:?}");
        // Ustel geri cekilme: ikinci bekleme ilkinden uzun.
        assert!(waits[1].1 > waits[0].1, "beklemeler: {waits:?}");
        assert_eq!(waits[0].0, 2, "ilk tekrar 2. deneme olarak bildirildi");
        assert!(hits.load(Ordering::SeqCst) >= 3);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retry_after_beklemesi_kullanilir() {
        let data = test_data(20_000);
        let (url, _) = spawn_flaky_server(data.clone(), 1, 429, Some("1".into())).await;
        let segments = vec![Segment {
            index: 0,
            start: 0,
            end: Some(data.len() as u64 - 1),
            done: 0,
        }];
        let (result, retries, waits) = try_single(&url, &segments).await;
        assert!(result.is_ok(), "sonuc: {result:?}");
        assert_eq!(retries, 1);
        // 1 sn = 1000 ms; Retry-After varsa jitter eklenmez.
        assert_eq!(waits[0].1, 1000, "bekleme: {waits:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn kalici_404_hemen_basarisiz_olur() {
        let data = test_data(5_000);
        let (url, _) = spawn_flaky_server(data, usize::MAX, 404, None).await;
        let segments = vec![Segment {
            index: 0,
            start: 0,
            end: Some(4_999),
            done: 0,
        }];
        let (result, retries, _) = try_single(&url, &segments).await;
        assert!(
            matches!(result, Err(HttpError::Status(404, _))),
            "sonuc: {result:?}"
        );
        assert_eq!(retries, 0, "404 tekrar denenmemeli");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ust_uste_hatada_deneme_siniri_asilmaz() {
        let data = test_data(5_000);
        let (url, hits) = spawn_flaky_server(data, usize::MAX, 503, None).await;
        let segments = vec![Segment {
            index: 0,
            start: 0,
            end: Some(4_999),
            done: 0,
        }];
        let (result, retries, _) = try_single(&url, &segments).await;
        assert!(
            matches!(result, Err(HttpError::Network(_))),
            "sonuc: {result:?}"
        );
        assert_eq!(retries, MAX_ATTEMPTS - 1, "deneme siniri");
        assert_eq!(hits.load(Ordering::SeqCst), MAX_ATTEMPTS as u64);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn probe_gecici_hatada_tekrar_dener() {
        let data = test_data(8_000);
        let (url, hits) = spawn_flaky_server(data.clone(), 2, 503, None).await;
        let client = build_client();
        let probe = probe(&client, &url).await.unwrap();
        assert_eq!(probe.total, Some(data.len() as u64));
        assert!(probe.resumable);
        // HEAD + GET 0-0 denemeleri: iki 503'ten sonra basarili.
        assert!(
            hits.load(Ordering::SeqCst) >= 3,
            "istek sayisi: {}",
            hits.load(Ordering::SeqCst)
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn probe_404_tekrar_denenmez() {
        let data = test_data(100);
        let (url, hits) = spawn_flaky_server(data, usize::MAX, 404, None).await;
        let client = build_client();
        let err = probe(&client, &url).await.unwrap_err();
        assert!(err.contains("404"), "hata: {err}");
        // HEAD bir kez + GET 0-0 bir kez (retry yok).
        assert!(
            hits.load(Ordering::SeqCst) <= 2,
            "istek: {}",
            hits.load(Ordering::SeqCst)
        );
    }

    #[test]
    fn retry_after_basligi_cozulur() {
        let now = DateTime::parse_from_rfc2822("Sun, 06 Nov 1994 08:49:37 GMT")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            parse_retry_after("120", now),
            Some(Duration::from_secs(120))
        );
        // Gecmis tarih -> 0 (hemen dene).
        assert_eq!(
            parse_retry_after("Sun, 06 Nov 1994 08:00:00 GMT", now),
            Some(Duration::ZERO)
        );
        // 1 saatten uzun deger kirpilir.
        assert_eq!(
            parse_retry_after("99999", now),
            Some(Duration::from_secs(3600))
        );
        assert_eq!(parse_retry_after("yarin", now), None);
        assert_eq!(parse_retry_after("  ", now), None);
        // HTTP tarihi ileri: 2 dakika.
        assert_eq!(
            parse_retry_after("Sun, 06 Nov 1994 08:51:37 GMT", now),
            Some(Duration::from_secs(120))
        );
    }

    #[test]
    fn geri_cekilme_hesabi() {
        // Retry-After yok: 0.5s, 1s, 2s ... ve jitter.
        assert_eq!(backoff_delay(0, None, 0), Duration::from_millis(500));
        assert_eq!(backoff_delay(1, None, 0), Duration::from_millis(1000));
        assert_eq!(backoff_delay(2, None, 0), Duration::from_millis(2000));
        assert_eq!(backoff_delay(3, None, 120), Duration::from_millis(4120));
        // Retry-After varsa ona uyulur (jitter yok), 30 sn ile kirpilir.
        assert_eq!(
            backoff_delay(0, Some(Duration::from_secs(5)), 999),
            Duration::from_secs(5)
        );
        assert_eq!(
            backoff_delay(0, Some(Duration::from_secs(600)), 0),
            Duration::from_secs(30)
        );
        // Cok yuksek attempt tasmasin.
        assert_eq!(backoff_delay(99, None, 0), Duration::from_secs(30));
    }

    #[test]
    fn hangi_durumlar_tekrar_denenir() {
        for code in [408u16, 425, 429, 500, 502, 503, 504] {
            assert!(
                is_retryable_status(StatusCode::from_u16(code).unwrap()),
                "{code} tekrar denenmeli"
            );
        }
        for code in [400u16, 401, 403, 404, 410, 416, 501] {
            assert!(
                !is_retryable_status(StatusCode::from_u16(code).unwrap()),
                "{code} tekrar denenmemeli"
            );
        }
        assert!(!is_retryable_status(StatusCode::OK));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn parsele_indirme_ve_birlestirme() {
        let data = test_data(2_600_000);
        let url = spawn_file_server(data.clone(), true).await;
        let client = build_client();
        let probe = probe(&client, &url).await.unwrap();
        assert_eq!(probe.total, Some(data.len() as u64));
        assert!(probe.resumable);

        let segments = plan_segments(probe.total, true, 4);
        assert!(segments.len() >= 2, "segment sayisi: {}", segments.len());

        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        let progress: Vec<AtomicU64> = segments.iter().map(|_| AtomicU64::new(0)).collect();

        download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url: &url,
            headers: RequestHeaders::default(),
            segments: &segments,
            parts_dir: &parts,
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: None,
            etag: None,
        })
        .await
        .unwrap();

        let target = dir.path().join("out.bin");
        concat_parts(&parts, &segments, &target).await.unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), data);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn yarim_kalan_parca_devam_eder() {
        let data = test_data(1_200_000);
        let url = spawn_file_server(data.clone(), true).await;
        let client = build_client();
        let mut segments = plan_segments(Some(data.len() as u64), true, 3);
        assert!(segments.len() >= 2);

        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        tokio::fs::create_dir_all(&parts).await.unwrap();
        // Ilk segmentin 100 KB'i onceden indirilmis gibi davran.
        let partial: Vec<u8> = data[..100_000].to_vec();
        tokio::fs::write(parts.join("0.part"), &partial)
            .await
            .unwrap();
        segments[0].done = partial.len() as u64;

        let progress: Vec<AtomicU64> = segments.iter().map(|s| AtomicU64::new(s.done)).collect();
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url: &url,
            headers: RequestHeaders::default(),
            segments: &segments,
            parts_dir: &parts,
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: None,
            etag: None,
        })
        .await
        .unwrap();

        // Devam eden segment bastan yazilmamali: parca boyu tam olmali.
        let part0 = tokio::fs::metadata(parts.join("0.part"))
            .await
            .unwrap()
            .len();
        assert_eq!(part0, segments[0].total_len().unwrap());

        let target = dir.path().join("out.bin");
        concat_parts(&parts, &segments, &target).await.unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), data);
    }

    /// Kopan baglanti: sunucu govdeyi yarida kesip soketi kapatir.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn kopan_baglanti_kaldigi_yerden_devam_eder() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let data = test_data(1_200_000);
        let total = data.len() as u64;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicU64::new(0));
        let hits_server = hits.clone();
        let data_server = Arc::new(data.clone());

        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let hits = hits_server.clone();
                let data = data_server.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                    // `range: bytes=<start>-...`; yoksa bastan.
                    let start = head
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("range: bytes=")
                                .map(|rest| rest.split('-').next().unwrap_or("0").to_string())
                        })
                        .and_then(|text| text.parse::<u64>().ok())
                        .unwrap_or(0)
                        .min(total.saturating_sub(1));
                    let slice = &data[start as usize..];
                    let response_head = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {start}-{}/{total}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                        slice.len(),
                        total - 1
                    );
                    let hit = hits.fetch_add(1, Ordering::SeqCst);
                    let _ = socket.write_all(response_head.as_bytes()).await;
                    // Ilk istekte govde yarida kesilir: istemci bunu kopma olarak
                    // gormeli, tekrar denemeli ve kaldigi yerden surmelidir.
                    let body: &[u8] = if hit == 0 {
                        &slice[..slice.len() / 2]
                    } else {
                        slice
                    };
                    let _ = socket.write_all(body).await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        let url = format!("http://{addr}/file");
        let client = build_client();
        let segments = plan_segments(Some(total), true, 2);
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        let progress: Vec<AtomicU64> = segments.iter().map(|_| AtomicU64::new(0)).collect();

        download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url: &url,
            headers: RequestHeaders::default(),
            segments: &segments,
            parts_dir: &parts,
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: None,
            etag: None,
        })
        .await
        .expect("kopma sonrasi tekrar denemeyle tamamlanmali");

        let target = dir.path().join("out.bin");
        concat_parts(&parts, &segments, &target).await.unwrap();
        assert_eq!(
            std::fs::read(&target).unwrap(),
            data,
            "kopma sonrasi birlestirilen dosya bozulmamali"
        );
        assert!(
            hits.load(Ordering::SeqCst) >= 2,
            "en az bir tekrar deneme olmali"
        );
    }

    #[tokio::test]
    async fn range_yok_sayilirsa_hata_verir() {
        let data = test_data(10_000);
        let url = spawn_file_server(data, false).await;
        let client = build_client();
        let segments = vec![Segment {
            index: 0,
            start: 1000,
            end: Some(1999),
            done: 0,
        }];
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        let progress = vec![AtomicU64::new(0)];
        let err = download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url: &url,
            headers: RequestHeaders::default(),
            segments: &segments,
            parts_dir: dir.path(),
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: None,
            etag: None,
        })
        .await
        .unwrap_err();
        assert!(
            matches!(err, HttpError::RangeIgnored),
            "beklenmeyen hata: {err:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn iptal_edilen_indirme_durur() {
        let data = test_data(4_000_000);
        let url = spawn_file_server(data.clone(), true).await;
        let client = build_client();
        let segments = plan_segments(Some(data.len() as u64), false, 1);
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(200 * 1024); // yavaslat ki iptal yetissin
        let progress = vec![AtomicU64::new(0)];

        let token = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
            token.cancel();
        });

        let result = download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url: &url,
            headers: RequestHeaders::default(),
            segments: &segments,
            parts_dir: &parts,
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: None,
            etag: None,
        })
        .await;
        assert!(
            matches!(result, Err(HttpError::Cancelled)),
            "sonuc: {result:?}"
        );
        let written = tokio::fs::metadata(parts.join("0.part"))
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        assert!(written < data.len() as u64, "yazilan: {written}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ek_baslik_sunucuya_ulasir_ve_probe_da_gider() {
        let data = test_data(20_000);
        let (url, seen) = spawn_capture_server(data.clone()).await;
        let client = build_client();
        let extra = vec![("X-Ozel".to_string(), "hydra-test".to_string())];
        let headers = RequestHeaders::with_extra(None, None, Some(&extra));

        // Probe (HEAD/Range) yolu da ek başlığı taşımalı.
        let probe = probe_with(&client, &url, headers).await.unwrap();
        assert_eq!(probe.total, Some(data.len() as u64));
        assert!(
            seen_values(&seen, "x-ozel")
                .iter()
                .any(|v| v == "hydra-test"),
            "probe isteğinde ek başlık yok: {:?}",
            seen.lock().unwrap().clone()
        );

        // Segment indirmesi de aynı başlığı göndermeli.
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        let segments = vec![Segment {
            index: 0,
            start: 0,
            end: Some(data.len() as u64 - 1),
            done: 0,
        }];
        let progress = vec![AtomicU64::new(0)];
        download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url: &url,
            headers,
            segments: &segments,
            parts_dir: &parts,
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: None,
            etag: None,
        })
        .await
        .unwrap();
        assert_eq!(std::fs::read(parts.join("0.part")).unwrap(), data);
        assert!(
            seen_values(&seen, "x-ozel")
                .iter()
                .any(|v| v == "hydra-test"),
            "indirme isteğinde ek başlık yok"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ek_baslik_rangei_ezemez() {
        let data = test_data(20_000);
        let (url, seen) = spawn_capture_server(data.clone()).await;
        let client = build_client();
        // Kötü niyetli/buggy istemci Range'i ezmeye çalışıyor (iki yazım).
        let extra = vec![
            ("Range".to_string(), "bytes=0-0".to_string()),
            ("RANGE".to_string(), "bytes=0-9".to_string()),
            ("Host".to_string(), "baska-host".to_string()),
        ];
        let headers = RequestHeaders::with_extra(None, None, Some(&extra));
        let segments = vec![Segment {
            index: 0,
            start: 1000,
            end: Some(1999),
            done: 0,
        }];
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        let progress = vec![AtomicU64::new(0)];
        download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url: &url,
            headers,
            segments: &segments,
            parts_dir: &parts,
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: None,
            etag: None,
        })
        .await
        .unwrap();
        // İndirme motorun kendi aralığıyla tamamlandı.
        assert_eq!(
            std::fs::read(parts.join("0.part")).unwrap(),
            data[1000..2000].to_vec(),
            "extra Range indirmeyi bozmuş olmamalı"
        );
        let ranges = seen_values(&seen, "range");
        assert!(!ranges.is_empty(), "Range isteği bekleniyordu");
        assert!(
            ranges.iter().all(|v| v == "bytes=1000-1999"),
            "sunucuya motor Range'i gitmeli, gelenler: {ranges:?}"
        );
        // Host hedeften türetilmeli; extra'daki değer asla gitmemeli.
        assert!(
            seen_values(&seen, "host").iter().all(|v| v != "baska-host"),
            "extra Host sızmış: {:?}",
            seen_values(&seen, "host")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ayri_cookie_referer_ek_basligi_ezer() {
        let data = test_data(5_000);
        let (url, seen) = spawn_capture_server(data).await;
        let client = build_client();
        let extra = vec![
            ("Cookie".to_string(), "extra=1".to_string()),
            ("Referer".to_string(), "https://extra/".to_string()),
            ("X-Ozel".to_string(), "kalir".to_string()),
        ];
        let headers =
            RequestHeaders::with_extra(Some("https://site/izle"), Some("sid=gercek"), Some(&extra));
        let segments = vec![Segment {
            index: 0,
            start: 0,
            end: Some(4_999),
            done: 0,
        }];
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        let progress = vec![AtomicU64::new(0)];
        download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url: &url,
            headers,
            segments: &segments,
            parts_dir: &dir.path().join("parts"),
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: None,
            etag: None,
        })
        .await
        .unwrap();
        let cookies = seen_values(&seen, "cookie");
        assert!(!cookies.is_empty(), "Cookie bekleniyordu");
        assert!(
            cookies.iter().all(|v| v == "sid=gercek"),
            "ayrı cookie alanı ezmeli, gelenler: {cookies:?}"
        );
        let referers = seen_values(&seen, "referer");
        assert!(
            referers.iter().all(|v| v == "https://site/izle"),
            "ayrı referer alanı ezmeli, gelenler: {referers:?}"
        );
        assert!(
            seen_values(&seen, "x-ozel").iter().any(|v| v == "kalir"),
            "çarpışmayan ek başlık kalmalı"
        );
    }

    #[test]
    fn proxy_override_istemcisi_kurulur_ve_hatayi_bildirir() {
        // Boş override = proxiesiz istemci kurulur.
        assert!(build_client_with_proxy_override("").is_ok());
        assert!(build_client_with_proxy_override("   ").is_ok());
        // Geçerli adresler istemci kurar (ağa bağlanma gerekmez).
        for iyi in [
            "http://127.0.0.1:8080",
            "https://proxy.example:3128",
            "socks5://127.0.0.1:1080",
            "socks5h://proxy.local:1080",
        ] {
            assert!(
                build_client_with_proxy_override(iyi).is_ok(),
                "kurulmalı: {iyi}"
            );
        }
        // Geçersiz adres sessizce geçilmez: Err döner.
        for kotu in ["http://[::1", "://bozuk", "http://"] {
            let err = build_client_with_proxy_override(kotu)
                .err()
                .unwrap_or_else(|| panic!("hata vermeli: {kotu}"));
            assert!(!err.is_empty(), "anlamlı hata metni: {kotu}");
        }
    }

    #[test]
    fn proxy_adresi_dogrulanir() {
        // Gecerli bicimler.
        for iyi in [
            "http://127.0.0.1:8080",
            "https://proxy.example:3128",
            "socks5://127.0.0.1:1080",
            "socks5h://proxy.local:1080",
            "http://kullanici:sifre@proxy:8080",
        ] {
            assert!(proxy_problem(iyi).is_none(), "kabul edilmeli: {iyi}");
        }
        // Bos: sorun yok (proxy kullanilmaz).
        assert!(proxy_problem("").is_none());
        assert!(proxy_problem("   ").is_none());

        // Gecersiz semalar reddedilir.
        for kotu in [
            "127.0.0.1:8080",
            "ftp://x:1",
            "socks4://x:1",
            "javascript:alert(1)",
        ] {
            assert!(proxy_problem(kotu).is_some(), "reddedilmeli: {kotu}");
        }
    }

    /// Diske yazilamiyorsa (disk dolu / izin yok) hata doner: panik yok,
    /// sonsuz yeniden deneme yok.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn yazma_hatasi_temiz_hata_verir_ve_tekrar_denemez() {
        let data = test_data(50_000);
        let url = spawn_file_server(data.clone(), true).await;
        let client = build_client();
        let segments = vec![Segment {
            index: 0,
            start: 0,
            end: Some(data.len() as u64 - 1),
            done: 0,
        }];

        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        tokio::fs::create_dir_all(&parts).await.unwrap();
        // `0.part` yerinde bir **klasor**: acma/yazma basarisiz olur
        // (disk dolu veya izin yok durumunun esdegeri).
        tokio::fs::create_dir_all(parts.join("0.part"))
            .await
            .unwrap();

        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        let progress = vec![AtomicU64::new(0)];
        let started = std::time::Instant::now();

        let err = download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url: &url,
            headers: RequestHeaders::default(),
            segments: &segments,
            parts_dir: &parts,
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: None,
            etag: None,
        })
        .await
        .expect_err("yazma hatasi hata olarak donmeli");

        assert!(
            started.elapsed() < std::time::Duration::from_secs(3),
            "G/C hatasi yeniden denenmemeli, gecen: {:?}",
            started.elapsed()
        );
        assert!(
            matches!(err, HttpError::Io(_)),
            "hata G/C hatasi olmali, gelen: {err:?}"
        );
        assert!(
            err.retry_after().is_none(),
            "G/C hatasi yeniden denenmemeli"
        );
    }

    /// Birlestirme atomik olmali: eksik parca varsa hedef dosya **olusmamali**.
    #[tokio::test]
    async fn eksik_parcada_hedef_dosya_olusmaz() {
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        tokio::fs::create_dir_all(&parts).await.unwrap();
        // Ikinci parca hic yazilmamis (kesinti senaryosu).
        tokio::fs::write(parts.join("0.part"), b"birinci parca")
            .await
            .unwrap();

        let segments = vec![
            Segment {
                index: 0,
                start: 0,
                end: Some(12),
                done: 13,
            },
            Segment {
                index: 1,
                start: 13,
                end: Some(25),
                done: 13,
            },
        ];
        let target = dir.path().join("hedef.bin");

        let err = concat_parts(&parts, &segments, &target).await;
        assert!(err.is_err(), "eksik parca hata vermeli");
        assert!(
            !target.exists(),
            "hata durumunda hedef dosya olusmamali (yarim dosya birakilmaz)"
        );
        // Kaynak parcalar korunur: kullanici yeniden deneyebilir.
        assert!(parts.join("0.part").exists());
        // Gecici dosya da temizlenmeli: yoksa her denemede birikir.
        let leftovers: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.ends_with(".hydra-tmp"))
            .collect();
        assert!(leftovers.is_empty(), "gecici dosya kaldi: {leftovers:?}");
    }

    /// Ayni adli iki indirme ayni anda biterse hedefler cakismaz,
    /// gecici dosyalar karismaz, hicbirinin verisi ezilmez (Faz A4).
    #[tokio::test]
    async fn ayni_adli_iki_birlestirme_cakismaz() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("cikti");
        let segments = vec![Segment {
            index: 0,
            start: 0,
            end: Some(2),
            done: 3,
        }];
        let mut published = Vec::new();
        for (id, content) in [("id-a", b"aaa" as &[u8]), ("id-b", b"bbb")] {
            let parts = dir.path().join("parcalar").join(id);
            tokio::fs::create_dir_all(&parts).await.unwrap();
            tokio::fs::write(parts.join("0.part"), content)
                .await
                .unwrap();
            let target = concat_parts_owned(&parts, &segments, &out, "dosya.bin", id)
                .await
                .unwrap();
            published.push((target, content.to_vec()));
        }
        assert_ne!(published[0].0, published[1].0, "farkli hedefler");
        assert_eq!(published[0].0, out.join("dosya.bin"));
        assert_eq!(published[1].0, out.join("dosya (1).bin"));
        for (path, content) in &published {
            assert_eq!(&std::fs::read(path).unwrap(), content, "veri bozulmadi");
        }
        // Kimlige ozgu gecici dosyalarin hicbiri kalmadi.
        let leftovers: Vec<String> = std::fs::read_dir(&out)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|name| name.ends_with(".hydra-tmp"))
            .collect();
        assert!(leftovers.is_empty(), "gecici dosya kaldi: {leftovers:?}");
    }

    /// Sunucu baglanip hic veri gondermezse indirme sonsuza kadar asili kalmamali.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn askida_kalan_sunucu_zaman_asimina_ugrar() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = socket.read(&mut buf).await;
                // Basliklari gonder ama govdeyi ASLA gonderme (askida kal).
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: keep-alive\r\n\r\n",
                    )
                    .await;
                tokio::time::sleep(std::time::Duration::from_secs(120)).await;
            }
        });

        let client = build_client();
        let url = format!("http://{addr}/file");
        let seg = Segment {
            index: 0,
            start: 0,
            end: Some(999),
            done: 0,
        };
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        let progress = AtomicU64::new(0);
        let started = std::time::Instant::now();

        // Testte kisa sinirlar: 1 sn yanit + 1 sn bosta kalma.
        let timeouts = Timeouts {
            request: std::time::Duration::from_secs(1),
            idle: std::time::Duration::from_secs(1),
        };
        let err = attempt_once(
            &client,
            &url,
            RequestHeaders::default(),
            &seg,
            dir.path(),
            &cancel,
            &progress,
            &limiter,
            timeouts,
            None,
            None,
        )
        .await
        .expect_err("askida kalan sunucu hata vermeli");

        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "zaman asimi makul olmali, gecen: {elapsed:?}"
        );
        let text = format!("{err}");
        assert!(
            text.contains("veri gondermedi") || text.contains("yanit vermedi"),
            "hata mesaji zaman asimini anlatmali: {text}"
        );
        // Gecici hata sayilmali: tekrar denenebilir.
        assert!(
            err.retry_after().is_some(),
            "zaman asimi yeniden denenebilir olmali"
        );
    }

    /// Askida kalma (zaman asimi) yeniden denenebilir ama sinirli olmali:
    /// 5 deneme x 30 sn = 2,5 dk bekletmek kullanici icin kabul edilemez.
    #[test]
    fn askida_kalma_kisaltilmis_butceyle_denenir() {
        let stall_idle = HttpError::Network("sunucu 20 sn boyunca veri gondermedi".into());
        let stall_headers = HttpError::Network("sunucu 30 sn icinde yanit vermedi".into());
        assert!(stall_idle.is_stall(), "bosta kalma askida kalma sayilmali");
        assert!(
            stall_headers.is_stall(),
            "yanit gelmemesi askida kalma sayilmali"
        );

        // Diger ag hatalari normal butceyi kullanir (gecici olabilir).
        let reset = HttpError::Network("error sending request: connection reset".into());
        assert!(!reset.is_stall());
        assert!(!HttpError::Status(503, None).is_stall());
        assert!(!HttpError::Io("disk dolu".into()).is_stall());

        // Butce: normal 5, askida kalma tek deneme.
        assert_eq!(stall_idle.attempt_budget(), STALL_ATTEMPTS);
        assert_eq!(reset.attempt_budget(), MAX_ATTEMPTS);
        assert_eq!(STALL_ATTEMPTS, 1, "askida kalan sunucu tekrar denenmemeli");
    }

    /// Asida kalan sunucu probe'u da kilitlememeli (HEAD yaniti gelmezse zaman asimi).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn askida_kalan_sunucuda_probe_zaman_asimina_ugrar() {
        use tokio::io::AsyncReadExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = socket.read(&mut buf).await;
                // Hic yanit verme: HEAD de asili kalir.
                tokio::time::sleep(std::time::Duration::from_secs(120)).await;
            }
        });

        let client = build_client();
        let url = format!("http://{addr}/file");
        let started = std::time::Instant::now();
        let err = probe_once(
            &client,
            &url,
            RequestHeaders::default(),
            Timeouts {
                request: std::time::Duration::from_secs(1),
                idle: std::time::Duration::from_secs(1),
            },
        )
        .await
        .expect_err("asili sunucuda probe hata vermeli");

        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "probe zaman asimi makul olmali: {:?}",
            started.elapsed()
        );
        assert!(err.is_stall(), "zaman asimi askida kalma sayilmali: {err}");
    }

    #[test]
    fn proxy_istemcisi_kurulabilir() {
        // Gecerli proxy ile istemci olusur (gercek baglanti yok).
        let _ = build_client_with_proxy("http://127.0.0.1:9");
        // Gecersiz proxy: panik yok, proxysiz istemci.
        let _ = build_client_with_proxy("saçma değer");
        let _ = build_client_with_proxy("");
    }

    #[test]
    fn baslik_degerleri_temizlenir() {
        // Gecerli degerler.
        assert_eq!(
            RequestHeaders::safe_value("sid=abc; tema=koyu"),
            Some("sid=abc; tema=koyu")
        );
        assert_eq!(
            RequestHeaders::safe_value("  https://x/y  "),
            Some("https://x/y")
        );

        // Baslik enjeksiyonu: CR/LF/NUL reddedilir.
        for kotu in [
            "sid=abc\r\nX-Kotu: 1",
            "sid=abc\nX-Kotu: 1",
            "sid=abc\rX",
            "sid=abc\0",
        ] {
            assert_eq!(
                RequestHeaders::safe_value(kotu),
                None,
                "reddedilmeli: {kotu:?}"
            );
        }
        // Bos / asiri uzun.
        assert_eq!(RequestHeaders::safe_value(""), None);
        assert_eq!(RequestHeaders::safe_value("   "), None);
        let uzun = "a".repeat(8 * 1024 + 1);
        assert_eq!(RequestHeaders::safe_value(&uzun), None);
        // Tam sinir kabul edilir.
        let sinir = "a".repeat(8 * 1024);
        assert!(RequestHeaders::safe_value(&sinir).is_some());
    }

    /// Cerez olmadan 403, cerezle 200 donen sunucu: indirme gercekten
    /// cerezi gonderiyor mu?
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cerez_gonderilir_ve_indirme_basarili_olur() {
        let data = test_data(40_000);
        let url = spawn_cookie_server(data.clone(), "oturum=dogru").await;

        let segments = vec![Segment {
            index: 0,
            start: 0,
            end: Some(data.len() as u64 - 1),
            done: 0,
        }];
        let client = build_client();
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        let progress: Vec<AtomicU64> = segments.iter().map(|_| AtomicU64::new(0)).collect();

        // 1) Cerez yok -> 403.
        let without = download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url: &url,
            headers: RequestHeaders::default(),
            segments: &segments,
            parts_dir: &parts,
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: None,
            etag: None,
        })
        .await;
        assert!(without.is_err(), "cerezsiz indirme basarili olmamali");

        // 2) Cerez var -> basarili + icerik dogru.
        let with = download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url: &url,
            headers: RequestHeaders::new(None, Some("oturum=dogru")),
            segments: &segments,
            parts_dir: &parts,
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: None,
            etag: None,
        })
        .await;
        assert!(with.is_ok(), "cerezli indirme basarili olmali: {with:?}");

        let target = dir.path().join("out.bin");
        concat_parts(&parts, &segments, &target).await.unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), data);
    }

    /// Cerez isteyen sunucu (`Cookie: <beklenen>` yoksa 403).
    async fn spawn_cookie_server(data: Vec<u8>, expected_cookie: &'static str) -> String {
        async fn handler(
            State((data, expected)): State<(Arc<Vec<u8>>, &'static str)>,
            headers: HeaderMap,
        ) -> Response {
            let ok = headers
                .get(header::COOKIE)
                .and_then(|v| v.to_str().ok())
                .map(|v| v.contains(expected))
                .unwrap_or(false);
            if !ok {
                return Response::builder().status(403).body(Body::empty()).unwrap();
            }
            let total = data.len() as u64;
            let range = headers
                .get(header::RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.strip_prefix("bytes="));
            if let Some(range) = range {
                let mut split = range.split('-');
                let start: u64 = split.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                let end: u64 = split
                    .next()
                    .filter(|s| !s.is_empty())
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(total.saturating_sub(1));
                let start = start.min(total.saturating_sub(1));
                let end = end.min(total.saturating_sub(1));
                let slice = data[start as usize..=end as usize].to_vec();
                return Response::builder()
                    .status(206)
                    .header(header::CONTENT_LENGTH, slice.len().to_string())
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{end}/{total}"),
                    )
                    .header(header::ACCEPT_RANGES, "bytes")
                    .body(Body::from(slice))
                    .unwrap();
            }
            Response::builder()
                .status(200)
                .header(header::CONTENT_LENGTH, total.to_string())
                .header(header::ACCEPT_RANGES, "bytes")
                .body(Body::from(data.as_ref().clone()))
                .unwrap()
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/file", get(handler))
            .with_state((Arc::new(data), expected_cookie));
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}/file")
    }

    #[test]
    fn content_range_cozulur() {
        assert_eq!(parse_content_range("bytes 0-0/12345"), Some(12345));
        assert_eq!(parse_content_range("bytes 100-199/200"), Some(200));
        assert_eq!(parse_content_range("bytes 0-0/*"), None);
        assert_eq!(parse_content_range("sacma"), None);
    }

    /// ETag'li sunucu: güncel ETag'i her yanıta yazar; `If-Range` uyumsuzsa
    /// Range'i yok sayıp tam gövdeyi (yeni içerik) 200 ile döner.
    type EtagState = (
        Arc<Vec<u8>>,
        &'static str,
        Arc<std::sync::Mutex<Vec<(String, String)>>>,
    );

    async fn spawn_etag_server(
        data: Vec<u8>,
        current_etag: &'static str,
    ) -> (String, Arc<std::sync::Mutex<Vec<(String, String)>>>) {
        async fn handler(
            State((data, etag, seen)): State<EtagState>,
            headers: HeaderMap,
        ) -> Response {
            {
                let mut seen = seen.lock().unwrap();
                for name in ["range", "if-range"] {
                    if let Some(value) = headers.get(name).and_then(|v| v.to_str().ok()) {
                        seen.push((name.to_string(), value.to_string()));
                    }
                }
            }
            let total = data.len() as u64;
            let if_range_ok = headers
                .get(header::IF_RANGE)
                .and_then(|v| v.to_str().ok())
                .map(|v| v == etag)
                .unwrap_or(true);
            let range = if if_range_ok {
                headers
                    .get(header::RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.strip_prefix("bytes="))
            } else {
                None
            };
            if let Some(range) = range {
                let mut split = range.split('-');
                let start: u64 = split.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                let end: u64 = split
                    .next()
                    .filter(|s| !s.is_empty())
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(total.saturating_sub(1));
                let start = start.min(total.saturating_sub(1));
                let end = end.min(total.saturating_sub(1));
                let slice = data[start as usize..=end as usize].to_vec();
                return Response::builder()
                    .status(206)
                    .header(header::CONTENT_LENGTH, slice.len().to_string())
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{end}/{total}"),
                    )
                    .header(header::ETAG, etag)
                    .header(header::ACCEPT_RANGES, "bytes")
                    .body(Body::from(slice))
                    .unwrap();
            }
            Response::builder()
                .status(200)
                .header(header::CONTENT_LENGTH, total.to_string())
                .header(header::ETAG, etag)
                .header(header::ACCEPT_RANGES, "bytes")
                .body(Body::from(data.as_ref().clone()))
                .unwrap()
        }

        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route("/file", get(handler)).with_state((
            Arc::new(data),
            current_etag,
            seen.clone(),
        ));
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}/file"), seen)
    }

    /// Her Range isteğine **yanlış** Content-Range (0-999) dönen sunucu.
    async fn spawn_wrong_range_server(data: Vec<u8>) -> (String, Arc<AtomicU64>) {
        async fn handler(
            State((data, hits)): State<(Arc<Vec<u8>>, Arc<AtomicU64>)>,
            headers: HeaderMap,
        ) -> Response {
            hits.fetch_add(1, Ordering::SeqCst);
            let total = data.len() as u64;
            if headers.contains_key(header::RANGE) {
                let slice = data[..1000.min(data.len())].to_vec();
                return Response::builder()
                    .status(206)
                    .header(header::CONTENT_LENGTH, slice.len().to_string())
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes 0-{}/{total}", slice.len() - 1),
                    )
                    .header(header::ACCEPT_RANGES, "bytes")
                    .body(Body::from(slice))
                    .unwrap();
            }
            Response::builder()
                .status(200)
                .header(header::CONTENT_LENGTH, total.to_string())
                .body(Body::from(data.as_ref().clone()))
                .unwrap()
        }

        let hits = Arc::new(AtomicU64::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/file", get(handler))
            .with_state((Arc::new(data), hits.clone()));
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}/file"), hits)
    }

    #[test]
    fn guclu_etag_ve_icerik_araligi_dogrulanir() {
        // Güçlü ETag kabul, zayıf/bozuk reddedilir.
        assert_eq!(strong_etag("\"abc123\"").as_deref(), Some("\"abc123\""));
        assert_eq!(strong_etag("  \"x\"  ").as_deref(), Some("\"x\""));
        for kotu in ["W/\"abc\"", "w/\"abc\"", "", "abc", "\"acik", "\"a\"b\""] {
            assert_eq!(strong_etag(kotu), None, "reddedilmeli: {kotu:?}");
        }
        // Content-Range ayrıştırma.
        assert_eq!(
            parse_content_range_full("bytes 100-199/200"),
            Some((100, 199, Some(200)))
        );
        assert_eq!(
            parse_content_range_full("bytes 100-199/*"),
            Some((100, 199, None))
        );
        for kotu in ["bytes 199-100/200", "sacma", "bytes 100/200", "items 0-1/2"] {
            assert_eq!(parse_content_range_full(kotu), None, "bozuk: {kotu:?}");
        }
        // Doğrulama: doğru aralık geçer; başlangıç/bitiş/total uyumsuzluğu,
        // eksik ve bozuk başlık kalıcı hatadır.
        assert!(
            validate_partial_range(Some("bytes 100-199/200"), 100, Some(199), Some(200)).is_ok()
        );
        assert!(validate_partial_range(Some("bytes 100-199/*"), 100, Some(199), Some(200)).is_ok());
        assert!(validate_partial_range(Some("bytes 100-999/*"), 100, None, None).is_ok());
        for (hdr, start, end, total) in [
            (Some("bytes 0-99/200"), 100, Some(199), Some(200)),
            (Some("bytes 100-150/200"), 100, Some(199), Some(200)),
            (Some("bytes 100-199/300"), 100, Some(199), Some(200)),
            (Some("bytes 100-200/200"), 100, Some(200), Some(200)),
            (None, 100, Some(199), Some(200)),
            (Some("bozuk"), 100, Some(199), Some(200)),
        ] {
            let err = validate_partial_range(hdr, start, end, total).unwrap_err();
            assert!(
                matches!(err, HttpError::SourceChanged(_)),
                "kalıcı hata olmalı: {hdr:?} -> {err:?}"
            );
            assert!(err.retry_after().is_none(), "yeniden denenmemeli");
            assert!(err.to_string().contains("kaynak değişti"), "{err}");
        }
    }

    /// (a) A4: disk kayıttan büyükse devam, kaydın değil **diskin** ofsetinden.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn disk_kayittan_buyukse_devam_disk_ofsetinden() {
        let data = test_data(20_000);
        let (url, seen) = spawn_capture_server(data.clone()).await;
        let client = build_client();
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        tokio::fs::create_dir_all(&parts).await.unwrap();
        // Kayıt 100 bayt diyor ama diskte önceki denemeden 5000 bayt var:
        // kırpılmamalı, Range oradan başlamalı.
        tokio::fs::write(parts.join("0.part"), &data[..5000])
            .await
            .unwrap();
        let segments = vec![Segment {
            index: 0,
            start: 0,
            end: Some(19_999),
            done: 100,
        }];
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        let progress = vec![AtomicU64::new(0)];
        download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url: &url,
            headers: RequestHeaders::default(),
            segments: &segments,
            parts_dir: &parts,
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: None,
            etag: None,
        })
        .await
        .unwrap();
        assert_eq!(
            seen_values(&seen, "range"),
            vec!["bytes=5000-19999".to_string()],
            "devam isteği disk ofsetinden başlamalı: {:?}",
            seen.lock().unwrap().clone()
        );
        assert_eq!(std::fs::read(parts.join("0.part")).unwrap(), data);
    }

    /// (b) A5: yanlış Content-Range ile indirme kalıcı hatayla biter,
    /// yanlış gövde parça dosyasına yazılmaz, tekrar denenmez.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn yanlis_content_range_kalici_hata_ve_yazilmaz() {
        let data = test_data(20_000);
        let (url, hits) = spawn_wrong_range_server(data).await;
        let client = build_client();
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        let segments = vec![Segment {
            index: 0,
            start: 1000,
            end: Some(1999),
            done: 0,
        }];
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        let progress = vec![AtomicU64::new(0)];
        let err = download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url: &url,
            headers: RequestHeaders::default(),
            segments: &segments,
            parts_dir: &parts,
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: None,
            etag: None,
        })
        .await
        .unwrap_err();
        assert!(
            matches!(err, HttpError::SourceChanged(_)),
            "kalıcı kaynak-değişti hatası olmalı: {err:?}"
        );
        assert!(err.to_string().contains("kaynak değişti"), "{err}");
        assert!(err.retry_after().is_none(), "tekrar denenmemeli");
        assert_eq!(hits.load(Ordering::SeqCst), 1, "yalnız bir istek");
        let part = std::fs::read(parts.join("0.part")).unwrap_or_default();
        assert!(
            part.is_empty(),
            "yanlış aralık yazılmamalı: {} bayt",
            part.len()
        );
    }

    /// (c1) Probe güçlü ETag'i saklar; segment isteği If-Range gönderir.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn etag_probe_saklanir_ve_if_range_gonderilir() {
        let data = test_data(20_000);
        let (url, seen) = spawn_etag_server(data.clone(), "\"v1\"").await;
        let client = build_client();
        let probe = probe(&client, &url).await.unwrap();
        assert_eq!(probe.etag.as_deref(), Some("\"v1\""));

        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        let segments = vec![Segment {
            index: 0,
            start: 0,
            end: Some(19_999),
            done: 0,
        }];
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        let progress = vec![AtomicU64::new(0)];
        download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url: &url,
            headers: RequestHeaders::default(),
            segments: &segments,
            parts_dir: &parts,
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: None,
            etag: probe.etag.as_deref(),
        })
        .await
        .unwrap();
        assert_eq!(std::fs::read(parts.join("0.part")).unwrap(), data);
        assert!(
            seen_values(&seen, "if-range").iter().any(|v| v == "\"v1\""),
            "If-Range gönderilmeli: {:?}",
            seen.lock().unwrap().clone()
        );
    }

    /// (c2) ETag değişmişse sunucu 200 döner: gövde birleştirilmez,
    /// kalıcı "kaynak değişti" hatası.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn etag_degismisse_200_kaynak_degisti_hatasi() {
        let eski = test_data(20_000);
        let yeni = vec![9u8; 20_000];
        let (url, _) = spawn_etag_server(yeni, "\"v2\"").await;
        let client = build_client();
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        tokio::fs::create_dir_all(&parts).await.unwrap();
        // Önceki sürümden 5000 bayt diskte; kayıt da saklanan ETag "v1".
        tokio::fs::write(parts.join("0.part"), &eski[..5000])
            .await
            .unwrap();
        let segments = vec![Segment {
            index: 0,
            start: 0,
            end: Some(19_999),
            done: 5000,
        }];
        let cancel = CancelToken::new();
        let limiter = RateLimiter::new(0);
        let progress = vec![AtomicU64::new(5000)];
        let err = download_segments(DownloadRequest {
            expected_total: None,
            client: &client,
            url: &url,
            headers: RequestHeaders::default(),
            segments: &segments,
            parts_dir: &parts,
            cancel: &cancel,
            progress: &progress,
            limiter: &limiter,
            on_retry: None,
            etag: Some("\"v1\""),
        })
        .await
        .unwrap_err();
        assert!(
            matches!(err, HttpError::SourceChanged(_)),
            "kalıcı hata olmalı: {err:?}"
        );
        assert!(err.to_string().contains("kaynak değişti"), "{err}");
        assert!(err.retry_after().is_none());
        // Yeni gövde eski parçanın üstüne/arkasına eklenmemeli.
        assert_eq!(
            std::fs::read(parts.join("0.part")).unwrap(),
            eski[..5000].to_vec(),
            "parça olduğu gibi kalmalı (sessiz birleştirme yok)"
        );
    }

    /// Zayıf ETag probe'da saklanmaz (If-Range ile kullanılamaz).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn zayif_etag_probe_da_saklanmaz() {
        let data = test_data(5_000);
        let (url, _) = spawn_etag_server(data, "W/\"zayif\"").await;
        let client = build_client();
        let probe = probe(&client, &url).await.unwrap();
        assert_eq!(probe.etag, None, "zayıf ETag saklanmamalı");
    }

    #[tokio::test]
    async fn parcalar_birlesir() {
        let dir = tempfile::tempdir().unwrap();
        let parts = dir.path().join("parts");
        fs::create_dir_all(&parts).await.unwrap();
        let segs = vec![
            Segment {
                index: 0,
                start: 0,
                end: Some(3),
                done: 4,
            },
            Segment {
                index: 1,
                start: 4,
                end: Some(7),
                done: 4,
            },
        ];
        fs::write(parts.join("0.part"), b"abcd").await.unwrap();
        fs::write(parts.join("1.part"), b"efgh").await.unwrap();
        let target = dir.path().join("out.bin");
        concat_parts(&parts, &segs, &target).await.unwrap();
        assert_eq!(fs::read(&target).await.unwrap(), b"abcdefgh");
    }
}
