//! Segment indirme için ortak HTTP yardımcıları (HLS ve DASH paylaşır).

use super::http::{RequestHeaders, Timeouts};
use futures_util::StreamExt;
use reqwest::header::{ACCEPT_ENCODING, RANGE};
use reqwest::Client;
use std::time::Duration;

/// Parça başına en fazla deneme sayısı (ilk deneme dahil).
const MAX_SEGMENT_ATTEMPTS: u32 = 4;

/// Hata mesajı geçici mi (yeniden denenebilir)?
///
/// Neden metin üzerinden: `fetch_inner` hata tipini `String` olarak döndürüyor
/// (HLS ve DASH aynı yolu paylaşıyor). Sınıflandırma tek yerde tutulur ve saf
/// fonksiyon olarak test edilir.
pub(crate) fn is_transient(message: &str) -> bool {
    // Kalıcı: zaman aşımı — askıda kalan sunucuya aynı isteği tekrar sormak
    // kullanıcıyı yalnız bekletir (HTTP yolundaki stall deseni, Değişmez 13).
    // Bu kontrol en başta olmalı: mesaj önekleri aşağıdaki geçici kalıplarla
    // çakışsa bile zaman aşımı asla yeniden denenmez.
    if message.starts_with("zaman aşımı") {
        return false;
    }
    // Kalıcı: parça beklenenden büyük (bozuk yönlendirme) — tekrar denemek boşuna.
    if message.contains("beklenenden büyük") {
        return false;
    }
    if let Some(code) = http_code(message) {
        // 5xx ve 429 geçici; diğer 4xx kalıcı (yetki, bulunamadı).
        return code >= 500 || code == 429;
    }
    // Ağ / gövde okuma hataları geçici.
    message.starts_with("bağlantı hatası") || message.starts_with("gövde okunamadı")
}

/// `"HTTP 503 Service Unavailable"` → `Some(503)`.
fn http_code(message: &str) -> Option<u16> {
    let rest = message.strip_prefix("HTTP ")?;
    rest.split_whitespace().next()?.parse().ok()
}

/// Yanıt başlıkları gelmezse zaman aşımı mesajı (kalıcı, bkz. `is_transient`).
///
/// Süre `http::Timeouts::request` (30 sn) — HTTP yolundaki desen aynen alınır;
/// reqwest'in toplam istek `.timeout()`'u bilinçli kullanılmaz, o büyük
/// segmentlerin gövdesini de keserdi. Send burada `tokio::time::timeout`
/// ile sınırlanır, gövde ayrıca parça başına sessizlik sınırına tabidir.
fn request_timeout_message(limit: Duration) -> String {
    format!(
        "zaman aşımı: sunucu {} sn içinde yanıt vermedi",
        limit.as_secs().max(1)
    )
}

/// Gövde akarken sessizlik zaman aşımı mesajı (kalıcı, bkz. `is_transient`).
fn idle_timeout_message(limit: Duration) -> String {
    format!(
        "zaman aşımı: sunucu {} sn boyunca veri göndermedi",
        limit.as_secs().max(1)
    )
}

/// Gelen gövde parçasını biriktirir; `limit` aşılırsa kalıcı hata verir.
///
/// Limit kontrolü saf parçada tutulur: erken kesme hem belleği korur hem
/// mesaj biçimi (`segment beklenenden büyük: X > limit bayt`) aynen kalır —
/// X, aşımın fark edildiği andaki birikimli uzunluktur.
fn append_chunk(bytes: &mut Vec<u8>, chunk: &[u8], limit: Option<u64>) -> Result<(), String> {
    if let Some(limit) = limit {
        let total = (bytes.len() as u64).saturating_add(chunk.len() as u64);
        if total > limit {
            return Err(format!("segment beklenenden büyük: {total} > {limit} bayt"));
        }
    }
    bytes.extend_from_slice(chunk);
    Ok(())
}

/// Parçayı geçici hatalarda yeniden dener (üstel geri çekilme).
///
/// Neden gerekli: bir HLS akışı yüzlerce parçadan oluşur; tek bir anlık ağ
/// hatası tüm indirmeyi çöpe atardı. Kalıcı hatalar (404, sınır aşımı) hemen
/// döner — boşuna beklemeyiz.
async fn with_retry<F, Fut>(mut attempt_fetch: F) -> Result<Vec<u8>, String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>, String>>,
{
    let mut last_error = String::new();
    for attempt in 0..MAX_SEGMENT_ATTEMPTS {
        match attempt_fetch().await {
            Ok(bytes) => return Ok(bytes),
            Err(message) => {
                last_error = message;
                if !is_transient(&last_error) || attempt + 1 == MAX_SEGMENT_ATTEMPTS {
                    return Err(last_error);
                }
                // 200 ms, 400 ms, 800 ms.
                let delay = Duration::from_millis(200u64 << attempt);
                tokio::time::sleep(delay).await;
            }
        }
    }
    Err(last_error)
}

/// Bir segmenti (tam) indirir. `limit` aşılırsa hata verir: bozuk/yanlış
/// yönlendirme büyük dosyaları sessizce diske yazmasın.
pub(crate) async fn fetch_bytes(
    client: &Client,
    url: &str,
    headers: RequestHeaders<'_>,
    limit: Option<u64>,
) -> Result<Vec<u8>, String> {
    with_retry(|| fetch_inner(client, url, headers, None, limit)).await
}

/// Byte-range ile indirir (`bytes=start-...`). SegmentBase/SegmentList için.
pub(crate) async fn fetch_range(
    client: &Client,
    url: &str,
    headers: RequestHeaders<'_>,
    range: (u64, Option<u64>),
    limit: Option<u64>,
) -> Result<Vec<u8>, String> {
    with_retry(|| fetch_inner(client, url, headers, Some(range), limit)).await
}

/// `start` ofsetinden `length` baytlik dilim ister (BYTERANGE icin).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn fetch_range_end(
    client: &Client,
    url: &str,
    headers: RequestHeaders<'_>,
    start: u64,
    length: u64,
    limit: Option<u64>,
) -> Result<Vec<u8>, String> {
    let mut bytes = fetch_range(client, url, headers, (start, Some(length)), limit).await?;
    // Sunucu fazla bayt dondururse kirp: birlesen dosya bozulmasin.
    if let Ok(len) = usize::try_from(length) {
        if bytes.len() > len {
            bytes.truncate(len);
        }
    }
    Ok(bytes)
}

async fn fetch_inner(
    client: &Client,
    url: &str,
    headers: RequestHeaders<'_>,
    range: Option<(u64, Option<u64>)>,
    limit: Option<u64>,
) -> Result<Vec<u8>, String> {
    // Ek başlıklar + çerez/referer ortak yoldan (cookie/referer ezer,
    // Range/Host korunur); motor Range'i en son yazılır.
    let mut request = headers.apply_to(client.get(url).header(ACCEPT_ENCODING, "identity"));
    if let Some((start, length)) = range {
        let spec = match length {
            Some(length) => format!("bytes={start}-{}", start + length - 1),
            None => format!("bytes={start}-"),
        };
        request = request.header(RANGE, spec);
    }

    // HTTP yolundaki `Timeouts` deseni (30 sn yanıt + 30 sn gövde sessizliği):
    // askıda kalan sunucu sonsuz beklenmez (Değişmez 13).
    let timeouts = Timeouts::default();
    let response = match tokio::time::timeout(timeouts.request, request.send()).await {
        Err(_) => return Err(request_timeout_message(timeouts.request)),
        Ok(Err(e)) if e.is_timeout() => return Err(format!("zaman aşımı: {e}")),
        Ok(Err(e)) => return Err(format!("bağlantı hatası: {e}")),
        Ok(Ok(response)) => response,
    };
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    // Gövde parça parça okunur: iki parça arasındaki sessizlik sınırlanır,
    // toplam süre sınırlanmaz (büyük segment erken kesilmesin).
    let mut stream = response.bytes_stream();
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        match tokio::time::timeout(timeouts.idle, stream.next()).await {
            Err(_) => return Err(idle_timeout_message(timeouts.idle)),
            Ok(None) => break,
            Ok(Some(Err(e))) if e.is_timeout() => return Err(format!("zaman aşımı: {e}")),
            Ok(Some(Err(e))) => return Err(format!("gövde okunamadı: {e}")),
            Ok(Some(Ok(chunk))) => append_chunk(&mut bytes, &chunk, limit)?,
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_basligi_dogru_kurulur() {
        // Başlık biçimi saf olarak test edilebilir olsun diye aynı mantığı burada doğruluyoruz.
        let spec = |start: u64, length: Option<u64>| match length {
            Some(length) => format!("bytes={start}-{}", start + length - 1),
            None => format!("bytes={start}-"),
        };
        assert_eq!(spec(0, Some(1024)), "bytes=0-1023");
        assert_eq!(spec(2048, None), "bytes=2048-");
    }

    #[tokio::test]
    async fn gecersiz_adres_hata_doner() {
        let client = Client::new();
        let result = fetch_bytes(
            &client,
            "http://127.0.0.1:1/yok",
            RequestHeaders::new(None, None),
            None,
        )
        .await;
        assert!(result.is_err(), "bağlantı kurulamayan adres hata vermeli");
    }

    #[test]
    fn korunan_baslik_adlari_extra_ile_ezilemez() {
        use super::super::http::is_protected_header;
        // Range/Host her yazımda korunur (motor kendi Range'ini yazar,
        // Host hedeften türer); boşluklu yazım da aynı sayılır.
        for name in [
            "Range", "range", "RANGE", "Host", "host", "HOST", " range ", " host",
        ] {
            assert!(is_protected_header(name), "korunmalı: {name:?}");
        }
        for name in ["Cookie", "Referer", "X-Ozel", "User-Agent", "Accept"] {
            assert!(!is_protected_header(name), "korunmamalı: {name:?}");
        }
    }

    #[test]
    fn gecici_hata_siniflandirmasi() {
        // Geçici: ağ hatası, 5xx, 429 — yeniden denenir.
        for message in [
            "bağlantı hatası: connection reset",
            "gövde okunamadı: unexpected eof",
            "HTTP 503 Service Unavailable",
            "HTTP 500 Internal Server Error",
            "HTTP 429 Too Many Requests",
        ] {
            assert!(is_transient(message), "geçici sayılmalıydı: {message}");
        }
        // Kalıcı: 4xx (429 hariç), sınır aşımı — yeniden denenmez.
        for message in [
            "HTTP 404 Not Found",
            "HTTP 403 Forbidden",
            "HTTP 401 Unauthorized",
            "segment beklenenden büyük: 999 > 10 bayt",
            "anahtar bulunamadı",
            "zaman aşımı: sunucu 30 sn içinde yanıt vermedi",
            "zaman aşımı: sunucu 30 sn boyunca veri göndermedi",
        ] {
            assert!(!is_transient(message), "kalıcı sayılmalıydı: {message}");
        }
    }

    #[test]
    fn zaman_asimi_mesajlari_kalici_siniflanir() {
        // Üretici yardımcıları ile sınıflandırıcı aynı önekte buluşmalı:
        // hem yanıt (send) hem gövde sessizliği aşımı yeniden denenmez.
        let request_msg = request_timeout_message(Duration::from_secs(30));
        let idle_msg = idle_timeout_message(Duration::from_secs(30));
        assert!(request_msg.starts_with("zaman aşımı:"), "{request_msg}");
        assert!(idle_msg.starts_with("zaman aşımı:"), "{idle_msg}");
        assert!(!is_transient(&request_msg), "kalıcı olmalı: {request_msg}");
        assert!(!is_transient(&idle_msg), "kalıcı olmalı: {idle_msg}");
        // Zaman aşımı olmayan aynı ailedeki hatalar geçici kalmaya devam eder.
        assert!(is_transient("bağlantı hatası: connection reset"));
        assert!(is_transient("gövde okunamadı: unexpected eof"));
    }

    #[test]
    fn govde_parcasi_limit_asi_minca_kalici_hata_verir() {
        let mut bytes: Vec<u8> = Vec::new();
        append_chunk(&mut bytes, b"12345", Some(10)).expect("limit altında olmalı");
        append_chunk(&mut bytes, b"67890", Some(10)).expect("tam limitte olmalı");
        assert_eq!(bytes, b"1234567890");
        let err = append_chunk(&mut bytes, b"x", Some(10)).unwrap_err();
        assert!(err.contains("beklenenden büyük"), "hata: {err}");
        assert!(err.contains("> 10 bayt"), "hata: {err}");
        assert!(!is_transient(&err), "limit aşımı kalıcı olmalı: {err}");
        // Limitsiz birikim eskisi gibi çalışır.
        append_chunk(&mut bytes, b"y", None).expect("limitsiz eklenmeli");
        assert_eq!(bytes.len(), 11);
    }

    /// HLS/DASH parçası: geçici hatada yeniden denenir, kalıcıda hemen döner.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn gecici_hata_sonrasi_parca_yeniden_denenir() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Arc;

        let hits = Arc::new(AtomicU64::new(0));
        let hits_server = hits.clone();
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = server.accept().await else {
                    return;
                };
                let hits = hits_server.clone();
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = [0u8; 2048];
                    let _ = socket.read(&mut buf).await;
                    let hit = hits.fetch_add(1, Ordering::SeqCst);
                    let body = b"parca-icerigi";
                    let response = if hit < 2 {
                        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_string()
                    } else {
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                    };
                    let _ = socket.write_all(response.as_bytes()).await;
                    if hit >= 2 {
                        let _ = socket.write_all(body).await;
                    }
                    let _ = socket.shutdown().await;
                });
            }
        });

        let client = Client::new();
        let url = format!("http://{addr}/segment.ts");
        let bytes = fetch_bytes(&client, &url, RequestHeaders::new(None, None), None)
            .await
            .expect("iki geçici hatadan sonra parça inmeli");
        assert_eq!(bytes, b"parca-icerigi");
        assert!(
            hits.load(Ordering::SeqCst) >= 3,
            "en az iki yeniden deneme olmalı"
        );
    }
}
