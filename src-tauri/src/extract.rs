//! Akilli kaynak bulucu: bir baglanti verildiginde gercek indirme kaynagini
//! cikarir (dogrudan dosya, HLS/DASH manifesti, sayfa icindeki medya).
//!
//! Yontem sirasi:
//! 1. magnet / .torrent  -> `torrent`
//! 2. HEAD / 1 baytlik Range -> dosya mi, sayfa mi?
//! 3. Sayfa ise HTML'i indir, medya adaylarini cikar (meta, video, json-ld, script)
//! 4. Aday yok ya da bilinen medya sitesi ise yt-dlp'den format listesi al
//! 5. HLS master playlist ise varyantlari coz

use crate::engine::http;
use crate::model::Kind;
use crate::ytdlp::{self, YtdlpFormat};
use librqbit_bencode::{dyn_from_bytes, BencodeValue, ByteBufOwned};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use url::Url;

/// Sayfadan okunacak en fazla HTML boyutu.
const MAX_HTML: usize = 4 * 1024 * 1024;
/// yt-dlp cagrisi icin ust sinir.
const YTDLP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);
/// Bu hostlarda dogrudan HTML cekmek yerine yt-dlp daha iyi sonuc verir.
const MEDIA_HOSTS: [&str; 26] = [
    "youtube.com",
    "youtu.be",
    "music.youtube.com",
    "instagram.com",
    "tiktok.com",
    "twitter.com",
    "x.com",
    "facebook.com",
    "fb.watch",
    "vimeo.com",
    "twitch.tv",
    "dailymotion.com",
    "soundcloud.com",
    "bilibili.com",
    "reddit.com",
    "redd.it",
    "pinterest.com",
    "snapchat.com",
    "linkedin.com",
    "rumble.com",
    "odysee.com",
    "kick.com",
    "streamable.com",
    "vk.com",
    "ok.ru",
    "beyazperde.com",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Format {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filesize: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vcodec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acodec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub url: String,
    pub kind: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeResult {
    pub ok: bool,
    pub url: String,
    pub final_url: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    /// Medya süresi (saniye), yt-dlp'den gelirse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<f64>,
    pub resumable: bool,
    pub needs_ytdlp: bool,
    pub formats: Vec<Format>,
    pub candidates: Vec<Candidate>,
    pub warnings: Vec<String>,
}

impl ProbeResult {
    fn base(url: &str, kind: &str) -> Self {
        Self {
            ok: true,
            url: url.to_string(),
            final_url: url.to_string(),
            kind: kind.to_string(),
            title: None,
            filename: None,
            size: None,
            mime: None,
            duration_secs: None,
            resumable: false,
            needs_ytdlp: false,
            formats: Vec::new(),
            candidates: Vec::new(),
            warnings: Vec::new(),
        }
    }
}

pub fn is_torrent_source(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.starts_with("magnet:")
        || trimmed.to_ascii_lowercase().ends_with(".torrent")
        || trimmed.starts_with("data:application/x-bittorrent")
}

pub fn is_known_media_host(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let host = parsed
        .host_str()
        .unwrap_or("")
        .trim_start_matches("www.")
        .to_ascii_lowercase();
    MEDIA_HOSTS
        .iter()
        .any(|known| host == *known || host.ends_with(&format!(".{known}")))
}

fn is_manifest(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains(".m3u8") || lower.contains(".mpd")
}

/// Dogrudan HLS playlist adresi mi? (`.m3u8`)
pub fn is_hls(url: &str) -> bool {
    Url::parse(url)
        .ok()
        .and_then(|u| {
            u.path()
                .rsplit('/')
                .next()
                .map(|name| name.to_ascii_lowercase().ends_with(".m3u8"))
        })
        .unwrap_or_else(|| url.to_ascii_lowercase().contains(".m3u8"))
}

/// Doğrudan DASH manifest adresi mi? (`.mpd`)
pub fn is_dash(url: &str) -> bool {
    Url::parse(url)
        .ok()
        .and_then(|u| {
            u.path()
                .rsplit('/')
                .next()
                .map(|name| name.to_ascii_lowercase().ends_with(".mpd"))
        })
        .unwrap_or_else(|| url.to_ascii_lowercase().contains(".mpd"))
}

/// Bir URL'nin medya olup olmadigini uzantidan tahmin et.
fn media_kind_from_url(url: &str) -> &'static str {
    let ext = Url::parse(url)
        .ok()
        .and_then(|u| u.path().rsplit('.').next().map(|s| s.to_ascii_lowercase()))
        .unwrap_or_default();
    match ext.as_str() {
        "m3u8" => "hls",
        "mpd" => "dash",
        "mp4" | "webm" | "mkv" | "mov" | "avi" | "flv" | "m4v" => "video",
        "mp3" | "m4a" | "aac" | "flac" | "wav" | "ogg" | "opus" => "audio",
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "avif" | "svg" => "image",
        "pdf" | "epub" | "zip" | "rar" | "7z" | "tar" | "gz" | "iso" | "exe" | "msi" => "file",
        _ => "file",
    }
}

fn looks_like_html(mime: Option<&str>) -> bool {
    mime.map(|m| {
        let m = m.to_ascii_lowercase();
        m.contains("text/html") || m.contains("application/xhtml")
    })
    .unwrap_or(false)
}

/// HTML'den indirme adaylarini cikarir. Saf fonksiyon (test edilebilir).
pub fn extract_candidates(html: &str, base: &str) -> (Vec<Candidate>, Option<String>) {
    // JSON/JS icindeki kacisli slash'lari normalize et (`https:\/\/...`).
    let html = &html.replace("\\/", "/");
    let mut found: Vec<Candidate> = Vec::new();
    let mut title: Option<String> = None;
    let mut seen = std::collections::HashSet::new();

    let mut push = |raw: &str, label: &str| {
        let cleaned = clean_url(raw);
        let Some(resolved) = resolve_url(base, &cleaned) else {
            return;
        };
        if !seen.insert(resolved.clone()) {
            return;
        }
        let kind = media_kind_from_url(&resolved);
        found.push(Candidate {
            label: label.to_string(),
            url: resolved,
            kind: kind.to_string(),
            size: None,
        });
    };

    // <title> ve og:title
    if let Some(caps) = meta_title_regex().captures(html) {
        let text = html_unescape(caps[1].trim());
        if !text.is_empty() {
            title = Some(text);
        }
    }

    for (property, label) in [
        ("og:video:secure_url", "og:video"),
        ("og:video:url", "og:video"),
        ("og:video", "og:video"),
        ("og:audio:secure_url", "og:audio"),
        ("og:audio", "og:audio"),
        ("twitter:player:stream", "twitter:stream"),
        ("twitter:image", "twitter:image"),
        ("og:image", "og:image"),
    ] {
        for content in meta_contents(html, property) {
            push(&content, label);
        }
    }

    // JSON-LD contentUrl / embedUrl
    for caps in json_url_regex().captures_iter(html) {
        if let Some(value) = caps.get(1).or_else(|| caps.get(2)) {
            push(value.as_str(), "json-ld");
        }
    }

    // <video src>, <source src>, <audio src>, <track>
    for caps in media_tag_regex().captures_iter(html) {
        if let Some(src) = caps.get(1) {
            push(src.as_str(), "video etiketi");
        }
    }

    // <iframe src> (gömülü oynaticilar)
    for caps in iframe_regex().captures_iter(html) {
        if let Some(src) = caps.get(1) {
            let cleaned = clean_url(src.as_str());
            if let Some(resolved) = resolve_url(base, &cleaned) {
                if is_known_media_host(&resolved) || is_manifest(&resolved) {
                    push(&resolved, "gömülü oynatıcı");
                }
            }
        }
    }

    // Script/JSON icindeki manifest ve dogrudan medya adresleri
    for caps in loose_media_regex().captures_iter(html) {
        if let Some(url) = caps.get(0) {
            push(url.as_str(), "sayfa içi kaynak");
        }
    }

    // Siralama: manifestler once, sonra video/ses, sonra gorsel
    found.sort_by_key(|c| match c.kind.as_str() {
        "hls" | "dash" => 0,
        "video" => 1,
        "audio" => 2,
        "image" => 4,
        _ => 3,
    });

    (found, title)
}

fn clean_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_quotes = trimmed.trim_matches(|c| c == '"' || c == '\'' || c == ',');
    // HTML entity'lerini coz (&amp; gibi) ve ters slash kacislarini temizle.
    html_unescape(without_quotes)
        .replace("\\/", "/")
        .replace("\\u0026", "&")
}

fn html_unescape(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&#38;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
}

fn resolve_url(base: &str, raw: &str) -> Option<String> {
    if raw.is_empty() || raw.starts_with("data:") || raw.starts_with("blob:") {
        return None;
    }
    if raw.starts_with("//") {
        let scheme = Url::parse(base)
            .map(|u| u.scheme().to_string())
            .unwrap_or_else(|_| "https".into());
        return Some(format!("{scheme}:{raw}"));
    }
    let base_url = Url::parse(base).ok()?;
    base_url.join(raw).ok().map(|u| u.to_string())
}

fn meta_contents(html: &str, property: &str) -> Vec<String> {
    let mut out = Vec::new();
    // <meta property="og:video" content="..."> her iki sirada da olabilir.
    for caps in meta_tag_regex().captures_iter(html) {
        let tag = caps.get(0).map(|m| m.as_str()).unwrap_or("");
        if !tag.contains(property) {
            continue;
        }
        if let Some(content) = attr_regex().captures(tag).and_then(|c| c.get(1)) {
            out.push(content.as_str().to_string());
        }
    }
    out
}

fn meta_title_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<title[^>]*>(.*?)</title>").expect("gecerli regex"))
}

fn meta_tag_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<meta\b[^>]*>").expect("gecerli regex"))
}

fn attr_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?is)content\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("gecerli regex")
    })
}

fn json_url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?is)"(?:contentUrl|embedUrl)"\s*:\s*"([^"]+)""#).expect("gecerli regex")
    })
}

fn media_tag_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?is)<(?:video|audio|source|track)\b[^>]*\bsrc\s*=\s*(?:"([^"]*)"|'([^']*)')"#,
        )
        .expect("gecerli regex")
    })
}

fn iframe_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?is)<iframe\b[^>]*\bsrc\s*=\s*(?:"([^"]*)"|'([^']*)')"#)
            .expect("gecerli regex")
    })
}

fn loose_media_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)(?:https?:)?(?:\\?/\\?/|//)[^\s"'<>\\]+?\.(?:m3u8|mpd|mp4|webm|mkv|mov|mp3|m4a|flac|wav|ogg|opus|aac|pdf|epub|zip|rar|7z|iso|apk)(?:\?[^\s"'<>\\]*)?"#,
        )
        .expect("gecerli regex")
    })
}

/// HLS master playlist'indeki varyantlari `Format` listesine cevirir.
///
/// Ayrıştırma `engine::hls::parse_master_variants` ile ortaktır; burada
/// yalnız sıralama ve etiket üretilir: en yüksek bant genişliğinden düşüğe
/// (arayüz ilkini seçili gösterir, yani varsayılan en yüksek kalitedir).
/// `id` varyantın mutlak adresidir — motor bunu `format` olarak alırsa
/// master seçimini atlayıp doğrudan o varyantı indirir. Medya playlist'i
/// (master değil) boş liste döner: seçilecek kalite yoktur.
pub fn parse_hls_variants(playlist: &str, base: &str) -> Vec<Format> {
    let mut variants = crate::engine::hls::parse_master_variants(playlist, base);
    // Kararlı sıralama: eşit bantta playlist sırası korunur.
    variants.sort_by_key(|a| std::cmp::Reverse(a.bandwidth));
    variants
        .into_iter()
        .map(|variant| {
            let mut parts: Vec<String> = Vec::new();
            if let Some(height) = variant.height {
                parts.push(format!("{height}p"));
            }
            if variant.bandwidth > 0 {
                parts.push(bitrate_label(variant.bandwidth));
            }
            if let Some(name) = &variant.name {
                parts.push(name.clone());
            }
            let label = if parts.is_empty() {
                "varyant".to_string()
            } else {
                parts.join(" · ")
            };
            Format {
                id: variant.url,
                label,
                ext: Some("m3u8".into()),
                height: variant.height,
                filesize: None,
                vcodec: variant.codecs,
                acodec: None,
                note: Some("HLS varyantı".into()),
            }
        })
        .collect()
}

fn bitrate_label(bps: u64) -> String {
    if bps >= 1_000_000 {
        // Türkçe ondalık virgülü ("5,0 Mbps").
        format!("{:.1} Mbps", bps as f64 / 1_000_000.0).replace('.', ",")
    } else {
        format!("{} kbps", bps / 1000)
    }
}

/// DASH manifestindeki video temsillerini `Format` listesine çevirir.
///
/// `id` şeması `dash:{adaptationIndex}/{representationId}` (`dash.rs`'te
/// belgeli); motor bu değeri `format` olarak alırsa seçilen temsili indirir,
/// ses otomatik eşleşir. Sıra bant azalan, kararlı (arayüz ilkini seçili
/// gösterir, yani varsayılan en yüksek kalitedir). Bozuk/DRM'li MPD ya da
/// video temsili yoksa boş liste döner; çağıran eski davranışa düşer.
pub fn parse_dash_representations(mpd: &str, base: &str) -> Vec<Format> {
    let Ok(manifest) = crate::dash::parse_mpd(mpd, base) else {
        return Vec::new();
    };
    crate::dash::video_representations(&manifest)
        .into_iter()
        .map(|track| {
            let mut parts: Vec<String> = Vec::new();
            if let Some(height) = track.height {
                parts.push(format!("{height}p"));
            }
            if track.bandwidth > 0 {
                parts.push(bitrate_label(track.bandwidth));
            }
            if let Some(codecs) = track.codecs.as_deref().and_then(dash_codec_label) {
                parts.push(codecs);
            }
            let label = if parts.is_empty() {
                "DASH temsili".to_string()
            } else {
                parts.join(" · ")
            };
            Format {
                id: track.format_id(),
                label,
                ext: Some("mpd".into()),
                height: track.height.and_then(|h| u32::try_from(h).ok()),
                // MPD segment boyutlarından dosya boyutu çıkarılmaz; şema
                // `filesize` yokluğunu izin verir (HLS varyantlarıyla aynı).
                filesize: None,
                vcodec: track.codecs.clone(),
                acodec: None,
                note: Some("DASH temsili".into()),
            }
        })
        .collect()
}

/// Codec dizgisinin kısa etiketi: `avc1.640028` → `AVC`, `vp09...` → `VP9`.
/// Bilinmeyen codec ilk belirteci aynen taşır; boşsa `None`.
fn dash_codec_label(codecs: &str) -> Option<String> {
    let token = codecs.split(',').next()?.trim();
    let head = token.split('.').next()?.trim();
    if head.is_empty() {
        return None;
    }
    let label = if head.starts_with("avc1") || head.starts_with("avc3") {
        "AVC"
    } else if head.starts_with("hvc1") || head.starts_with("hev1") {
        "HEVC"
    } else if head.starts_with("vp09") || head.starts_with("vp9") {
        "VP9"
    } else if head.starts_with("av01") {
        "AV1"
    } else {
        head
    };
    Some(label.to_string())
}

fn ytdlp_formats_to_formats(list: &[YtdlpFormat]) -> Vec<Format> {
    let mut out: Vec<Format> = list
        .iter()
        .filter(|f| f.vcodec.as_deref() != Some("none") || f.acodec.as_deref() != Some("none"))
        .map(|f| {
            let video_only =
                f.vcodec.as_deref() != Some("none") && f.acodec.as_deref() == Some("none");
            // Video-only formatta ses ayri akista; yt-dlp'nin en iyi sesi eklemesini
            // sagla. Aksi halde kullanici "1080p" secince sessiz video iner.
            let id = if video_only {
                format!("{}+bestaudio/{}", f.format_id, f.format_id)
            } else {
                f.format_id.clone()
            };
            Format {
                id,
                label: f.label(),
                ext: f.ext.clone(),
                height: f.height,
                filesize: f.filesize.or(f.filesize_approx),
                vcodec: f.vcodec.clone(),
                acodec: f.acodec.clone(),
                note: f.format_note.clone(),
            }
        })
        .collect();
    out.sort_by(|a, b| {
        b.height
            .unwrap_or(0)
            .cmp(&a.height.unwrap_or(0))
            .then(b.filesize.unwrap_or(0).cmp(&a.filesize.unwrap_or(0)))
    });
    out
}

/// Manifest/duz metin icerigi indirir (HLS playlist, DASH XML, JSON).
async fn fetch_text(client: &reqwest::Client, url: &str) -> Result<String, String> {
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("adres açılamadı: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("{} döndürdü", response.status()));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("içerik okunamadı: {e}"))?;
    let slice = &bytes[..bytes.len().min(MAX_HTML)];
    Ok(String::from_utf8_lossy(slice).to_string())
}

async fn fetch_html(client: &reqwest::Client, url: &str) -> Result<(String, String), String> {
    let response = client
        .get(url)
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .timeout(std::time::Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| format!("sayfa açılamadı: {e}"))?;
    let final_url = response.url().to_string();
    if !response.status().is_success() {
        return Err(format!("sayfa {} döndürdü", response.status()));
    }
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !content_type.contains("html") && !content_type.contains("json") && !content_type.is_empty()
    {
        return Err(format!("sayfa değil ({content_type})"));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("sayfa okunamadı: {e}"))?;
    let slice = &bytes[..bytes.len().min(MAX_HTML)];
    Ok((String::from_utf8_lossy(slice).to_string(), final_url))
}

/// Ana giris noktasi: baglantiyi incele ve indirilebilir secenekleri dondur.
pub async fn probe(
    client: &reqwest::Client,
    ytdlp_bin: Option<&std::path::Path>,
    raw_url: &str,
    media: Option<bool>,
) -> Result<ProbeResult, String> {
    probe_with(client, ytdlp_bin, raw_url, media, None, None).await
}

/// Baslikli probe: giris isteyen sitelerde referer/cerez gerekir.
pub async fn probe_with(
    client: &reqwest::Client,
    ytdlp_bin: Option<&std::path::Path>,
    raw_url: &str,
    media: Option<bool>,
    referer: Option<&str>,
    cookie: Option<&str>,
) -> Result<ProbeResult, String> {
    let raw_url = raw_url.trim();
    if raw_url.is_empty() {
        return Err("Bağlantı boş".into());
    }
    if is_torrent_source(raw_url) {
        let mut result = ProbeResult::base(raw_url, "torrent");
        result.needs_ytdlp = false;
        result.resumable = true;
        result.filename = torrent_name_hint(raw_url);
        return Ok(result);
    }
    let parsed = Url::parse(raw_url).map_err(|_| "Geçersiz bağlantı".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Yalnızca http/https bağlantıları destekleniyor".into());
    }

    let prefer_media = media == Some(true);
    let avoid_ytdlp = media == Some(false);
    let known_media = is_known_media_host(raw_url);
    let mut warnings: Vec<String> = Vec::new();

    // 1) Dogrudan dosya mi?
    let direct =
        http::probe_with(client, raw_url, http::RequestHeaders::new(referer, cookie)).await;
    if let Ok(probe) = &direct {
        let mime = probe.mime.clone().unwrap_or_default();
        let is_html = looks_like_html(Some(&mime));
        if !is_html && probe.total.is_some() && !is_manifest(raw_url) {
            let mut result = ProbeResult::base(raw_url, media_kind_from_url(raw_url));
            if result.kind == "file" && mime.starts_with("video/") {
                result.kind = "video".into();
            } else if result.kind == "file" && mime.starts_with("audio/") {
                result.kind = "audio".into();
            } else if result.kind == "file" && mime.starts_with("image/") {
                result.kind = "image".into();
            }
            result.filename = probe
                .filename
                .clone()
                .or_else(|| crate::util::filename_from_url(raw_url));
            result.size = probe.total;
            result.mime = if mime.is_empty() {
                None
            } else {
                Some(mime.clone())
            };
            result.resumable = probe.resumable;
            result.final_url = raw_url.to_string();
            result.candidates.push(Candidate {
                url: raw_url.to_string(),
                kind: result.kind.clone(),
                label: "Doğrudan bağlantı".into(),
                size: probe.total,
            });
            result.formats.push(Format {
                id: "direct".into(),
                label: match probe.total {
                    Some(size) => format!("Orijinal dosya · {}", human_size(size)),
                    None => "Orijinal dosya".into(),
                },
                ext: result
                    .filename
                    .as_deref()
                    .and_then(|n| n.rsplit('.').next())
                    .map(|s| s.to_ascii_lowercase()),
                height: None,
                filesize: probe.total,
                vcodec: None,
                acodec: None,
                note: None,
            });
            return Ok(result);
        }
        if is_manifest(raw_url) {
            // 2) HLS/DASH manifesti: varyantlari coz
            let mut result =
                ProbeResult::base(raw_url, if is_dash(raw_url) { "dash" } else { "hls" });
            result.resumable = true;
            if !is_dash(raw_url) {
                if let Ok(text) = fetch_text(client, raw_url).await {
                    result.formats = parse_hls_variants(&text, raw_url);
                }
            } else if let Ok(text) = fetch_text(client, raw_url).await {
                result.formats = parse_dash_representations(&text, raw_url);
            }
            result.filename =
                Some(crate::util::filename_from_url(raw_url).unwrap_or_else(|| "stream".into()));
            // HLS'te yapay "hls" formatı konmaz: liste yalnız gerçek
            // varyantlardır (medya playlist'inde boş). DASH'te yerel MPD
            // çözülebildiyse liste gerçek temsillerdir ve yt-dlp gerekmez.
            // Çözülemezse (DRM/bozuk/temsil yok) eski tek yapay kayıt ve
            // yt-dlp yolu korunur: sayfa-içi gömülü MPD'ler bu dalda değildir,
            // onların yolu (yt-dlp formatları) aynen sürer.
            if is_dash(raw_url) {
                if result.formats.is_empty() {
                    result.formats.push(Format {
                        id: "dash".into(),
                        label: "DASH akışı (yt-dlp)".into(),
                        ext: Some("mpd".into()),
                        height: None,
                        filesize: None,
                        vcodec: None,
                        acodec: None,
                        note: Some("manifest".into()),
                    });
                    result.needs_ytdlp = ytdlp_bin.is_some();
                } else {
                    result.needs_ytdlp = false;
                }
            }
            return Ok(result);
        }
    }

    // 3) Sayfa: HTML'i indir ve adaylari cikar
    let mut title: Option<String> = None;
    let mut final_url = raw_url.to_string();
    let mut candidates: Vec<Candidate> = Vec::new();
    if !known_media {
        match fetch_html(client, raw_url).await {
            Ok((html, resolved)) => {
                final_url = resolved.clone();
                let (found, found_title) = extract_candidates(&html, &resolved);
                candidates = found;
                title = found_title;
            }
            Err(err) => {
                warnings.push(err);
            }
        }
    }

    let ytdlp_available = ytdlp_bin.is_some();
    let mut formats: Vec<Format> = Vec::new();
    let mut duration_secs: Option<f64> = None;

    // Adaylarin ilk manifesti varsa varyantlari cikar.
    if let Some(manifest) = candidates.iter().find(|c| c.kind == "hls") {
        if let Ok(text) = fetch_text(client, &manifest.url).await {
            formats = parse_hls_variants(&text, &manifest.url);
        }
    }

    // 4) yt-dlp: bilinen medya sitesi, sayfada aday yok ya da kullanici medya dedi
    let want_ytdlp = !avoid_ytdlp
        && ytdlp_available
        && (known_media || prefer_media || candidates.is_empty() || formats.is_empty());
    if want_ytdlp {
        if let Some(binary) = ytdlp_bin {
            let info =
                tokio::time::timeout(YTDLP_TIMEOUT, ytdlp::list_formats(binary, raw_url)).await;
            match info {
                Ok(Ok(info)) => {
                    if title.is_none() {
                        title = info.title.clone();
                    }
                    duration_secs = info.duration_secs;
                    if info.formats.is_empty() {
                        warnings.push("yt-dlp bu bağlantı için format listesi vermedi".into());
                    }
                    formats = ytdlp_formats_to_formats(&info.formats);
                    if !formats.is_empty() {
                        // yt-dlp format kimlikleri "media" turu icin gecerlidir.
                        if let Some(first) = formats.first_mut() {
                            first.note = Some("en iyi kalite".into());
                        }
                    }
                    if info.is_live {
                        warnings.push(
                            "Canlı yayın: indirme başladığı andan itibaren kaydedilir".into(),
                        );
                    }
                }
                Ok(Err(err)) => warnings.push(format!("yt-dlp: {err}")),
                Err(_) => warnings.push("yt-dlp zaman aşımına uğradı".into()),
            }
        }
    } else if !known_media && candidates.is_empty() && !avoid_ytdlp && !ytdlp_available {
        warnings.push(
            "Sayfada doğrudan medya bulunamadı. Video indirmek için yt-dlp kurun (Ayarlar → Medya)."
                .into(),
        );
    }

    let has_av = candidates
        .iter()
        .any(|c| c.kind == "video" || c.kind == "audio");
    let kind = if !formats.is_empty() || (!candidates.is_empty() && known_media) || has_av {
        "media"
    } else if candidates.is_empty() {
        "page"
    } else {
        "file"
    };

    // Aday yoksa ve elimizde yt-dlp formati varsa "en iyi" sanal aday ekle.
    if candidates.is_empty() && !formats.is_empty() {
        candidates.push(Candidate {
            url: raw_url.to_string(),
            kind: "media".into(),
            label: "Medya sayfası (en iyi kalite)".into(),
            size: formats.first().and_then(|f| f.filesize),
        });
    }

    let mut result = ProbeResult::base(raw_url, kind);
    result.final_url = final_url;
    // Dosya adi: gercek dosya adayi > manifest adayi > sayfa adresi.
    let best_for_name = candidates
        .iter()
        .find(|c| matches!(c.kind.as_str(), "video" | "audio" | "file"))
        .or_else(|| candidates.first());
    let name_from_url = best_for_name
        .and_then(|c| crate::util::filename_from_url(&c.url))
        .or_else(|| crate::util::filename_from_url(raw_url));
    // Medya sayfalarinda URL'den turetilen ad anlamsiz olur (YouTube'da "watch").
    // Baslik varsa onu kullan; yoksa eski davranisa don.
    result.filename = if kind == "media" {
        media_filename_from_title(title.as_deref(), formats.first()).or(name_from_url)
    } else {
        name_from_url
    };
    result.title = title;
    result.size = candidates.iter().find_map(|c| c.size);
    result.mime = candidates.first().map(|c| c.kind.clone());
    result.duration_secs = duration_secs;
    result.resumable = candidates
        .iter()
        .any(|c| matches!(c.kind.as_str(), "file" | "video" | "audio"));
    result.needs_ytdlp = ytdlp_available
        && formats
            .iter()
            .any(|f| f.note.as_deref() == Some("en iyi kalite"));
    result.formats = formats;
    result.candidates = candidates;
    result.warnings = warnings;

    if result.formats.is_empty() && result.candidates.is_empty() {
        return Err(
            "Bu bağlantıda indirilebilir bir kaynak bulunamadı. Sayfa giriş istiyor ya da JavaScript ile yükleniyor olabilir."
                .into(),
        );
    }
    Ok(result)
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Medya sayfasinda basliktan Windows-guvenli dosya adi uretir: `Baslik.mp4`.
///
/// YouTube gibi adreslerde URL'den turetilen ad anlamsiz oluyor ("watch");
/// baslik varsa kullaniciya onu gosteriyoruz. Uzanti secilen formattan gelir.
fn media_filename_from_title(title: Option<&str>, best: Option<&Format>) -> Option<String> {
    let title = title?.trim();
    if title.is_empty() {
        return None;
    }
    let base = crate::util::sanitize_filename(title);
    if base == "download" {
        return None;
    }
    let ext = best
        .and_then(|f| f.ext.clone())
        .map(|e| e.trim_start_matches('.').to_string())
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| "mp4".into());
    Some(format!("{base}.{ext}"))
}

/// Magnet baglantisindaki `dn=` (gorunen ad) alanini cozer. Yuzde kodlamasi
/// cozulur; alan yoksa ya da bos ise `None`. Ad **temizlenmez** (cagiran secer).
pub fn magnet_display_name(source: &str) -> Option<String> {
    let rest = source.strip_prefix("magnet:")?;
    let query = rest.strip_prefix('?').unwrap_or(rest);
    for pair in query.split('&') {
        if let Some(name) = pair.strip_prefix("dn=") {
            let decoded = percent_encoding::percent_decode_str(name)
                .decode_utf8_lossy()
                .to_string();
            if !decoded.trim().is_empty() {
                return Some(decoded);
            }
        }
    }
    None
}

pub fn torrent_name_hint(source: &str) -> Option<String> {
    if source.starts_with("magnet:") {
        if let Some(name) = magnet_display_name(source) {
            return Some(crate::util::sanitize_filename(&name));
        }
    }
    crate::util::filename_from_url(source).or_else(|| Some("torrent".into()))
}

/// `.torrent` baytlarindaki `info.name` alanini yerel olarak cozer (ag turu yok).
/// Bozuk/eksik bencode `None` doner; panik yok.
pub fn torrent_name_from_bytes(bytes: &[u8]) -> Option<String> {
    let root: BencodeValue<ByteBufOwned> = dyn_from_bytes(bytes).ok()?;
    let BencodeValue::Dict(root_map) = root else {
        return None;
    };
    let info = root_map
        .iter()
        .find(|(k, _)| k.as_ref() == b"info")
        .map(|(_, v)| v)?;
    let BencodeValue::Dict(info_map) = info else {
        return None;
    };
    let name = info_map
        .iter()
        .find(|(k, _)| k.as_ref() == b"name")
        .map(|(_, v)| v)?;
    let BencodeValue::Bytes(raw) = name else {
        return None;
    };
    let text = String::from_utf8_lossy(raw.as_ref());
    Some(crate::util::safe_component(&text))
}

/// Kaynagin indirme klasoru adi: `.torrent` bayti verilmisse bencode'dan,
/// magnet'te `dn=`'den, aksi halde URL ipucundan. Magnet'te `dn=` yoksa `None`
/// (cagiran kayit id'sine duser). Ad her zaman tek yol bilesenidir.
pub fn torrent_folder_name(source: &str, torrent_bytes: Option<&[u8]>) -> Option<String> {
    if let Some(bytes) = torrent_bytes {
        if let Some(name) = torrent_name_from_bytes(bytes) {
            return Some(name);
        }
    }
    if source.starts_with("magnet:") {
        // Ad yoksa `None`: cagiran kayit id'sine duser (uydurma ad uretmeyiz).
        return magnet_display_name(source).map(|name| crate::util::safe_component(&name));
    }
    torrent_name_hint(source)
}

/// Indirme turunu kaynaktan tahmin et.
pub fn kind_for_source(source: &str, media: Option<bool>) -> Kind {
    if let Some(forced) = media {
        return if forced { Kind::Media } else { Kind::Http };
    }
    if is_torrent_source(source) {
        Kind::Torrent
    } else if is_known_media_host(source) || is_manifest(source) {
        Kind::Media
    } else {
        Kind::Http
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magnet_algilanir() {
        assert!(is_torrent_source(
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=ornek"
        ));
        assert!(is_torrent_source("https://example.com/a.torrent"));
        assert!(!is_torrent_source("https://example.com/a.mp4"));
    }

    #[test]
    fn magnet_adi_cozulur() {
        let name = torrent_name_hint("magnet:?xt=urn:btih:abc&dn=Ubuntu%2024.04.iso&tr=udp://x");
        assert_eq!(name.as_deref(), Some("Ubuntu 24.04.iso"));
    }

    #[test]
    fn torrent_adi_bencode_den_cozulur() {
        // d 8:announce 17:"http://x/announce" 4:info d 4:name 5:"ornek" e e
        let bytes = b"d8:announce17:http://x/announce4:infod4:name5:ornekee".to_vec();
        assert_eq!(torrent_name_from_bytes(&bytes).as_deref(), Some("ornek"));
        // Bozuk/eksik bencode panik degil, None.
        assert_eq!(torrent_name_from_bytes(b"d4:info"), None);
        assert_eq!(torrent_name_from_bytes(b""), None);
        // name icinde yol ayirici varsa temizlenir.
        let tricky = b"d4:infod4:name9:..\\..\\etcee".to_vec();
        let got = torrent_name_from_bytes(&tricky).unwrap();
        assert!(!got.contains('\\') && !got.starts_with('.'), "{got}");
    }

    #[test]
    fn torrent_klasor_adi_bayt_ve_magnet_den_cozulur() {
        let bytes = b"d4:infod4:name6:Klasoree".to_vec();
        assert_eq!(
            torrent_folder_name("https://example.com/a.torrent", Some(&bytes)).as_deref(),
            Some("Klasor")
        );
        // Bayt bozuksa magnet/URL ipucuna duser.
        assert_eq!(
            torrent_folder_name("magnet:?xt=urn:btih:abc&dn=Magnet%20Adi", Some(b"bozuk"))
                .as_deref(),
            Some("Magnet Adi")
        );
        assert_eq!(
            torrent_folder_name("magnet:?xt=urn:btih:abc", None),
            None,
            "dn= yoksa cagiran kayit id'sine duser"
        );
        assert_eq!(
            torrent_folder_name("https://example.com/b.torrent", None).as_deref(),
            Some("b.torrent")
        );
    }

    #[test]
    fn bilinen_medya_hostlari() {
        assert!(is_known_media_host("https://www.youtube.com/watch?v=1"));
        assert!(is_known_media_host("https://youtu.be/abc"));
        assert!(is_known_media_host("https://m.instagram.com/reel/x"));
        assert!(!is_known_media_host("https://example.com/a.mp4"));
    }

    #[test]
    fn html_adaylari_cikarilir() {
        let html = r#"
        <html><head>
          <title>Kedi videosu &amp; arkadaslari</title>
          <meta property="og:title" content="Kedi">
          <meta property="og:video" content="https://cdn.example.com/v/kedi.mp4">
          <meta name="twitter:player:stream" content="//cdn.example.com/v/kedi2.mp4">
          <script type="application/ld+json">
            {"@type":"VideoObject","contentUrl":"https://cdn.example.com/v/json.mp4"}
          </script>
        </head><body>
          <video src="/media/local.webm"></video>
          <video><source src="https://cdn.example.com/v/source.mp4"></video>
          <iframe src="https://player.vimeo.com/video/123"></iframe>
          <script>var src = "https:\/\/cdn.example.com\/hls\/master.m3u8?token=1";</script>
        </body></html>"#;
        let (candidates, title) = extract_candidates(html, "https://site.example/sayfa/1");
        assert_eq!(title.as_deref(), Some("Kedi videosu & arkadaslari"));
        let urls: Vec<&str> = candidates.iter().map(|c| c.url.as_str()).collect();
        assert!(urls.contains(&"https://cdn.example.com/v/kedi.mp4"));
        assert!(urls.contains(&"https://cdn.example.com/v/kedi2.mp4"));
        assert!(urls.contains(&"https://cdn.example.com/v/json.mp4"));
        assert!(urls.contains(&"https://site.example/media/local.webm"));
        assert!(urls.contains(&"https://cdn.example.com/v/source.mp4"));
        assert!(urls.contains(&"https://player.vimeo.com/video/123"));
        assert!(
            urls.iter().any(|u| u.contains("master.m3u8?token=1")),
            "manifest bulunamadi: {urls:?}"
        );
        // manifestler onde
        assert_eq!(candidates[0].kind, "hls");
    }

    #[test]
    fn reklam_ve_veri_adresleri_atlanir() {
        let html = r#"
          <video src="data:video/mp4;base64,AAAA"></video>
          <video src="blob:https://site.example/123"></video>
          <a href="/reklam">reklam</a>
        "#;
        let (candidates, _) = extract_candidates(html, "https://site.example/");
        assert!(candidates.is_empty(), "beklenmeyen adaylar: {candidates:?}");
    }

    #[test]
    fn hls_varyantlari_cozulur() {
        let playlist = "#EXTM3U\n\
            #EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080,CODECS=\"avc1.640028,mp4a.40.2\"\n\
            1080/index.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=1280x720\n\
            https://cdn.example.com/720/index.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=400000\n\
            low/index.m3u8\n";
        let formats = parse_hls_variants(playlist, "https://cdn.example.com/master.m3u8");
        assert_eq!(formats.len(), 3);
        assert_eq!(formats[0].height, Some(1080));
        assert!(
            formats[0].label.contains("1080p"),
            "etiket: {}",
            formats[0].label
        );
        assert!(
            formats[0].label.contains("5,0 Mbps"),
            "etiket: {}",
            formats[0].label
        );
        assert_eq!(formats[0].id, "https://cdn.example.com/1080/index.m3u8");
        assert_eq!(formats[0].ext.as_deref(), Some("m3u8"));
        assert_eq!(formats[0].vcodec.as_deref(), Some("avc1.640028,mp4a.40.2"));
        assert_eq!(formats[1].id, "https://cdn.example.com/720/index.m3u8");
        assert_eq!(formats[2].height, None);
    }

    #[test]
    fn hls_varyantlari_banta_gore_azalan_sirali() {
        // Playlist sırası ne olursa olsun en yüksek bant önce gelir
        // (arayüz ilkini seçili gösterir → varsayılan en yüksek kalite).
        let playlist = "#EXTM3U\n\
            #EXT-X-STREAM-INF:BANDWIDTH=400000\n\
            low/index.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080,NAME=\"Full HD\"\n\
            high/index.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=1280x720\n\
            mid/index.m3u8\n";
        let formats = parse_hls_variants(playlist, "https://cdn.example.com/master.m3u8");
        let ids: Vec<&str> = formats.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "https://cdn.example.com/high/index.m3u8",
                "https://cdn.example.com/mid/index.m3u8",
                "https://cdn.example.com/low/index.m3u8",
            ]
        );
        // NAME etikete girer; RESOLUTION yoksa yalnız bant görünür.
        assert!(
            formats[0].label.contains("Full HD"),
            "etiket: {}",
            formats[0].label
        );
        assert!(
            formats[2].label.contains("400 kbps"),
            "etiket: {}",
            formats[2].label
        );
    }

    #[test]
    fn medya_playlistinde_format_listesi_bos() {
        // Master olmayan (medya) playlist'te seçilecek kalite yoktur.
        let playlist = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:6.0,\nseg0.ts\n";
        let formats = parse_hls_variants(playlist, "https://x/y/index.m3u8");
        assert!(
            formats.is_empty(),
            "medya playlist format uretmemeli: {formats:?}"
        );
    }

    #[test]
    fn dash_temsilleri_formata_cevirilir() {
        let mpd = r#"<MPD mediaPresentationDuration="PT30S">
  <Period>
    <AdaptationSet mimeType="video/mp4">
      <SegmentTemplate media="seg-$Number$.m4s" duration="2" timescale="1"/>
      <Representation id="v1" bandwidth="500000" width="640" height="360" codecs="avc1.4d401e"/>
      <Representation id="v2" bandwidth="3000000" width="1920" height="1080" codecs="avc1.640028"/>
    </AdaptationSet>
    <AdaptationSet mimeType="audio/mp4">
      <SegmentTemplate media="a-$Number$.m4s" duration="2" timescale="1"/>
      <Representation id="a1" bandwidth="128000" codecs="mp4a.40.2"/>
    </AdaptationSet>
  </Period>
</MPD>"#;
        let formats = parse_dash_representations(mpd, "https://cdn.example.com/dash/manifest.mpd");
        assert_eq!(formats.len(), 2, "yalnız video temsilleri: {formats:?}");
        // Bant azalan: 1080p önce, arayüz ilkini seçili gösterir.
        assert_eq!(formats[0].id, "dash:0/v2");
        assert_eq!(formats[0].height, Some(1080));
        assert_eq!(formats[0].ext.as_deref(), Some("mpd"));
        assert!(
            formats[0].label.contains("1080p"),
            "etiket: {}",
            formats[0].label
        );
        assert!(
            formats[0].label.contains("3,0 Mbps"),
            "etiket: {}",
            formats[0].label
        );
        assert!(
            formats[0].label.contains("AVC"),
            "codec etiketi: {}",
            formats[0].label
        );
        assert_eq!(
            formats[0].filesize, None,
            "şema filesize yokluğuna izin verir"
        );
        assert_eq!(formats[0].vcodec.as_deref(), Some("avc1.640028"));
        assert_eq!(formats[1].id, "dash:0/v1");
        assert_eq!(formats[1].height, Some(360));
        assert!(
            formats.iter().all(|f| !f.id.contains("a1")),
            "ses temsili forma girmez (ses otomatik)"
        );
    }

    #[test]
    fn dash_bozuk_ve_ses_only_mpd_bos_liste_verir() {
        // Bozuk metin: çağıran eski yapay kayıt/yt-dlp yoluna düşer.
        assert!(parse_dash_representations("manifest değil", "https://x/m.mpd").is_empty());
        let audio_only = r#"<MPD mediaPresentationDuration="PT4S">
  <Period>
    <AdaptationSet mimeType="audio/mp4">
      <Representation id="a" bandwidth="64000">
        <SegmentList><SegmentURL media="s1.m4s"/></SegmentList>
      </Representation>
    </AdaptationSet>
  </Period>
</MPD>"#;
        assert!(
            parse_dash_representations(audio_only, "https://x/m.mpd").is_empty(),
            "video temsili yoksa liste boş (seçim yok)"
        );
    }

    #[test]
    fn video_only_formata_ses_eklenir() {
        let list = vec![
            YtdlpFormat {
                format_id: "137".into(),
                ext: Some("mp4".into()),
                height: Some(1080),
                width: None,
                filesize: Some(50_000_000),
                filesize_approx: None,
                vcodec: Some("avc1".into()),
                acodec: Some("none".into()),
                format_note: Some("1080p".into()),
                tbr: None,
                protocol: None,
            },
            YtdlpFormat {
                format_id: "140".into(),
                ext: Some("m4a".into()),
                height: None,
                width: None,
                filesize: None,
                filesize_approx: Some(4_000_000),
                vcodec: Some("none".into()),
                acodec: Some("mp4a".into()),
                format_note: Some("medium".into()),
                tbr: None,
                protocol: None,
            },
            YtdlpFormat {
                format_id: "18".into(),
                ext: Some("mp4".into()),
                height: Some(360),
                width: None,
                filesize: None,
                filesize_approx: None,
                vcodec: Some("avc1".into()),
                acodec: Some("mp4a".into()),
                format_note: Some("360p".into()),
                tbr: None,
                protocol: None,
            },
        ];
        let formats = ytdlp_formats_to_formats(&list);
        let video = formats
            .iter()
            .find(|f| f.height == Some(1080))
            .expect("1080p yok");
        assert_eq!(
            video.id, "137+bestaudio/137",
            "video-only formata ses eklenmeli"
        );
        let audio = formats
            .iter()
            .find(|f| f.ext.as_deref() == Some("m4a"))
            .expect("ses yok");
        assert_eq!(audio.id, "140", "ses formatina dokunulmamali");
        let combined = formats
            .iter()
            .find(|f| f.height == Some(360))
            .expect("360p yok");
        assert_eq!(combined.id, "18", "sesli videoya dokunulmamali");
        // Siralama: 1080 -> 360 -> ses (height yok)
        assert_eq!(formats[0].height, Some(1080));
    }

    #[test]
    fn tur_tahmini() {
        assert_eq!(
            kind_for_source("magnet:?xt=urn:btih:a", None),
            Kind::Torrent
        );
        assert_eq!(
            kind_for_source("https://youtube.com/watch?v=a", None),
            Kind::Media
        );
        assert_eq!(
            kind_for_source("https://cdn.example.com/a.m3u8", None),
            Kind::Media
        );
        assert_eq!(
            kind_for_source("https://cdn.example.com/a.zip", None),
            Kind::Http
        );
        assert_eq!(
            kind_for_source("https://cdn.example.com/a.zip", Some(true)),
            Kind::Media
        );
    }

    #[test]
    fn boyut_bicimi() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(16 * 1024 * 1024), "16.0 MB");
    }

    #[test]
    fn medya_adi_basliktan_uretilir() {
        // Gercek sorun: YouTube'da liste "watch" gosteriyordu, baslik elde oldugu halde.
        let format = Format {
            id: "137+bestaudio/137".into(),
            label: "1080p · mp4".into(),
            ext: Some("mp4".into()),
            height: Some(1080),
            filesize: None,
            vcodec: Some("avc1".into()),
            acodec: Some("none".into()),
            note: Some("en iyi kalite".into()),
        };
        let name = media_filename_from_title(
            Some("Kimi K3.1 Pro'yu Canlı Zorluyoruz: Açık Model Nereye Kadar Gider?"),
            Some(&format),
        )
        .expect("ad uretilmedi");
        assert!(name.starts_with("Kimi K3.1"), "{name}");
        assert!(name.ends_with(".mp4"), "{name}");
        assert!(!name.contains(':'), "yasak karakter: {name}");

        // Baslik yoksa URL'den gelen ad kullanilir (None doner).
        assert_eq!(media_filename_from_title(None, Some(&format)), None);
        assert_eq!(media_filename_from_title(Some("   "), Some(&format)), None);

        // Uzanti bilinmiyorsa mp4 varsayilir.
        assert_eq!(
            media_filename_from_title(Some("Deneme videosu"), None).as_deref(),
            Some("Deneme videosu.mp4")
        );
    }
}
