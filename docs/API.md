# Hydra DL — yerel API sözleşmesi (v1)

Aynı API iki sunucuda da çalışır:

| Sunucu | Varsayılan adres | Kullanıcı |
|---|---|---|
| Yakalama sunucusu | `http://127.0.0.1:6712` | Tarayıcı eklentisi |
| Web sunucusu | `http://<lan-ip>:6790` | Telefon / tablet tarayıcısı |

Tüm yanıtlar JSON'dur (SSE hariç). CORS `*`. Hatalar `{ "ok": false, "error": "..." }` +
uygun HTTP kodu ile döner. Alanlar camelCase'dir.

## Durum

### `GET /health`

```json
{ "app": "hydra-dl", "version": "0.2.0", "uptimeSecs": 412, "downloads": 3, "active": 1 }
```

### `GET /downloads`

`Download[]` — arayüzün kullandığı modelin aynısı (`src/api.ts`).

### `GET /events`

`text/event-stream`; her olayda `data:` satırı tam `Download[]` yayınlar. İlk bağlantıda
anlık liste gönderilir, sonra değişiklikte. 15 sn'de bir `: ping` yorumu.

## Keşif

### `POST /probe` · `GET /probe?url=...`

Gövde: `{ "url": "...", "media": true|false|null }`

```json
{
  "ok": true,
  "url": "https://site/sayfa",
  "finalUrl": "https://cdn.site/video.mp4",
  "kind": "media",
  "title": "Başlık",
  "filename": "video.mp4",
  "size": 15234567,
  "mime": "video/mp4",
  "resumable": true,
  "needsYtdlp": true,
  "formats": [
    { "id": "137", "label": "1080p · mp4", "ext": "mp4", "height": 1080,
      "filesize": 15234567, "vcodec": "avc1", "acodec": "none", "note": "video" }
  ],
  "candidates": [
    { "url": "https://cdn.site/video.mp4", "kind": "file", "label": "Doğrudan dosya", "size": 15234567 }
  ],
  "warnings": []
}
```

- `kind`: `file` | `media` | `torrent` | `hls` | `page` | `unknown`
- `formats` boş olabilir (düz dosya). `needsYtdlp` true ise kalite listesi yt-dlp'den gelir.
- `candidates`: sayfadan çıkarılan gerçek indirme kaynakları (reklam/ara sayfa atlanmış).
- **HLS (`kind: "hls"`)**: indirilen playlist master ise `formats`, varyantlardan üretilir — `id` varyantın mutlak adresi, `label` örn. `"1080p · 5,0 Mbps"`, `ext: "m3u8"`, `height` varsa dolu. Sıra en yüksek `BANDWIDTH`'ten düşüğe; arayüz ilkini seçili gösterir. Medya playlist'i (master değil) ise `formats` boştur.
- **DASH (`kind: "dash"`)**: indirilen MPD çözülebiliyorsa `formats`, video temsillerinden üretilir — `id` şeması `dash:{adaptationIndex}/{representationId}` (temsil kimliği öbeği içinde benzersiz olduğundan indeksle birlikte taşınır), `label` örn. `"1080p · 3,0 Mbps · AVC"`, `ext: "mpd"`, `height` varsa dolu, `filesize` yok. Sıra en yüksek banttan düşüğe; arayüz ilkini seçili gösterir. MPD çözülemezse (DRM/bozuk/temsilsiz) eski tek yapay kayıt (`id: "dash"`, yt-dlp yolu) geri döner.

## Ekleme

### `POST /add` · `GET /add?url=&filename=&dir=&referer=&format=&media=`

```json
{ "ok": true, "id": "uuid", "filename": "video.mp4", "totalBytes": 15234567, "media": true }
```

`format` verilirse yt-dlp `-f <format>` ile indirilir. `media` verilmezse otomatik algılanır.

HLS'te özel durum: `url` bir `.m3u8` master playlist'i ve `format` mutlak `http(s)` varyant adresi ise indirici o varyantı doğrudan indirir (master'dan otomatik seçim atlanır; kayıt `format`ı sakladığından devam/resume aynı varyantla sürer). `format` adres değilse HLS yolunda yoksayılır ve en yüksek bant genişlikli varyant otomatik seçilir. DASH'te özel durum aynı desendedir: `url` bir `.mpd` ve `format` `dash:` şemalı (`dash:{adaptationIndex}/{representationId}`) bir temsil kimliği ise indirici o video temsilini indirir, ses en iyi bantla otomatik eşleşir (seçim yoksa ya da bozuk/uyumsuzsa en yüksek bantlı video otomatik seçilir). `format` göndermeyen istemci her durumda eski davranışı görür.

### Çerez / oturum (giriş isteyen siteler)

`/probe` ve `/add` gövdelerine `cookie` alanı eklenebilir:

```json
{ "url": "https://site/dosya.zip", "referer": "https://site/panel", "cookie": "sid=abc; tema=koyu" }
```

- Çerez **hem probe** (HEAD/Range) **hem segment indirmelerinde** `Cookie` başlığı olarak
  gönderilir; medya indirmelerinde yt-dlp'ye `--add-header "Cookie: …"` + `--referer` gider.
- Değer tarayıcı eklentisinden gelir (`cookies` izni). Alan yoksa indirme çerezsiz sürer.
- **Güvenlik:** CR/LF/NUL içeren veya 8 KB'tan uzun değer reddedilir (başlık enjeksiyonu).
  Çerez indirmenin **kalıcı kaydında** (`downloads.json`) saklanır — duraklatılan
  ya da uygulama kapanıp açılan indirme aynı çerezle sürer — ama hiçbir API/olay
  yanıtında **dönmez** (`/downloads`, SSE `/events`, `downloads:changed` temizlenmiş
  klon kullanır). Kayıt silinince çerez de gider. **Bitiş temizliği:** indirme
  `completed` ya da `cancelled` olunca çerez + ek başlıklar + indirmeye özel
  `proxyUrl` kalıcı kayıttan da silinir (bu durumlar aynı kayıttan sürdürülemez);
  `failed` kayıtta **korunur**, çünkü "devam ettir" aynı kaydı çerezle sürdürür.

### İndirme başına seçenekler

`/add` gövdesine aşağıdaki **opsiyonel** alanlar eklenebilir. Alan yoksa veya
`null` ise küresel ayar (`Settings`) geçerlidir; dolu değer **yalnız bu
indirmeyi** etkiler, küresel ayarı değiştirmez.

| Alan | Tip | Anlamı |
|---|---|---|
| `speedLimitKbps` | sayı | Bu indirme için hız limiti (KB/s). `0` = sınırsız (küresel limiti de ezer). Aralık: `0..=10_000_000`; dışı `400`. |
| `connections` | sayı | Parçalı indirmede eşzamanlı bağlantı sayısı. Aralık: `1..=16`; dışı `400`. |
| `startPaused` | bool | `true` ise kayıt **duraklatılmış** başlar, kuyruğa girmez (varsayılan `false`). |
| `notBefore` | metin | RFC 3339 zamanından önce indirme **başlamaz** (kayıt `Queued` kalır, zaman gelince kendiliğinden başlar). Bozuk biçim `400`. |
| `headers` | nesne | Ek HTTP başlıkları (`{"User-Agent": "...", "X-Özel": "..."}`). CR/LF/NUL içeren ad/değer veya 8 KB'tan uzun değer `400`. GET sorgusuyla gönderilemez, yalnız POST gövdesi. |
| `proxyUrl` | metin | Bu indirme için proxy (küresel `proxyUrl`'i ezer). Boş metin (`""`) = bu indirmede proxy yok. Şema `http/https/socks5/socks5h`; geçersizse `400`. P2P (torrent) trafiği etkilenmez. Kalıcı kayda yazılır ama API yanıtında dönmez; bitiş temizliği çerezle aynıdır (bkz. üstte). |

Örnek:

```json
{ "url": "https://ornek.com/buyuk.iso", "speedLimitKbps": 512, "connections": 4,
  "notBefore": "2026-12-14T02:00:00+03:00", "headers": { "User-Agent": "HydraDL-Test/1.0" } }
```

Kurallar:

- `GET /add` sorgusunda aynı alanlar (`speedLimitKbps=512&connections=4&startPaused=true&notBefore=...&proxyUrl=...`)
  kullanılabilir; sayısal alan çözülemezse `400`. `headers` yalnız POST gövdesindedir.
- Başlık önceliği: ayrı `cookie`/`referer` alanları, `headers` içindeki aynı adlı
  başlığı **ezer**. `Range`/`Host` gibi motor başlıkları `headers` ile ezilemez.
- Başlıklar HTTP indirmesine, HLS/DASH segment isteklerine ve yt-dlp'ye
  (`--add-header`) uygulanır. Başlıklar da `proxyUrl` gibi indirmenin kalıcı
  kaydında saklanır (uygulama yeniden açılınca duraklatılmış indirme aynı
  başlıklarla sürer); ancak ikisi de `/downloads` yanıtında **dönmez**
  (çerezle aynı kural — içinde sır olabilir). Bitiş temizliği üstteki çerez
  kuralıyla aynıdır: `completed`/`cancelled` kayıtta silinir, `failed`
  kayıtta resume için korunur.
- `/downloads` yanıtında bu indirmeye özel değerler görünür: `speedLimitKbps`
  (`null` = küresel ayar) ve `notBefore` (`null` yoksa). `connections` alanı
  zaten vardır ve bu indirmede kullanılan bağlantı sayısını taşır.
- `startPaused` ve `notBefore` tür fark etmez (dosya/medya/torrent). Torrent'te
  `startPaused` motoru da duraklatılmış başlatır.
- Eski istemciler etkilenmez: alanlar yoksa davranış v1 sözleşmesindeki gibidir.

## Kontrol

| Metot | Yol | Not |
|---|---|---|
| POST | `/downloads/{id}/pause` | |
| POST | `/downloads/{id}/resume` | |
| POST | `/downloads/{id}/cancel` | |
| DELETE | `/downloads/{id}?deleteFile=true` | |

### Geçici hatalar ve yeniden deneme

Segment indirmesi `408`, `425`, `429` ve `5xx` (`501` hariç) durumlarında ya da ağ hatasında
otomatik yeniden denenir:

- En fazla **5 deneme** (ilk deneme dahil), denemeler arası üstel geri çekilme
  (0,5 → 1 → 2 → 4 sn, ±jitter), üst sınır 30 sn.
- Sunucu `Retry-After` gönderdiyse (saniye veya HTTP tarihi) ona uyulur; 30 sn ile kırpılır.
- `4xx` (401/403/404/410/416…) tekrar denenmez; hata `failed` olarak raporlanır.
- Deneme sürerken `Download.retry` dolar:

```json
{ "retry": { "attempt": 3, "max": 5, "waitMs": 4000 } }
```

`attempt` çalışmakta olan denemedir (2 = ikinci deneme), `waitMs` o denemeden önce beklenen
süre. Bitişte/başarıda `retry` alanı düşer. Segment bazlı denemeler tükendiyse tüm dosya için
bir kez daha baştan denenir (parçalar diskte kalır).

## Ayarlar

`GET /settings`, `PUT /settings` — `Settings` modeli (`src/api.ts`). `PUT` tüm nesneyi ister.

| Alan | Anlamı |
|---|---|
| `notifyOnFinish` | İndirme bitince/hata olunca işletim sistemi bildirimi (varsayılan `true`) |
| `proxyUrl` | HTTP/SOCKS5 proxy: `http://host:port`, `https://…`, `socks5://…`, `socks5h://…`. Boş = proxy yok. Geçersiz değer kaydedilirken temizlenir |
| `language` | Arayüz dili: `"tr"` (varsayılan) veya `"en"`. Tanınmayan değer `tr`'ye indirgenir. Eski ayar dosyalarında alan yoksa `tr` kabul edilir |
| `updateCheck` | Açılışta otomatik güncelleme kontrolü (varsayılan `true`). Eski ayar dosyalarında alan yoksa `true` kabul edilir |

Windows'ta paketsiz uygulama bildirimi için AUMID kaydı gerekir; Hydra bunu ilk
bildirimde HKCU\\Software\\Classes\\AppUserModelId\\com.hydradl.app altına yazar.
Bildirim yalnız masaüstü uygulamasında görünür; telefon arayüzünde anahtar yalnızca ayarı
değiştirir. Bildirim gösterilemezse indirme akışı bozulmaz.

**Proxy:** `proxyUrl` doluysa tüm HTTP indirmeleri, sayfa taraması (`/probe`), `.torrent`
çözümleme ve **medya indirmeleri (yt-dlp `--proxy`)** aynı proxy'yi kullanır. Ayar
kaydedildiğinde HTTP istemcisi yeniden kurulur; çalışan indirmeler eski bağlantılarıyla
devam eder, yeni indirmeler proxy'yi kullanır. Torrent (P2P) trafiği proxy'den geçmez
— librqbit'in proxy desteği yok.

`POST /notify/test` — ayar kapalı olsa da bir deneme bildirimi gönderir; altyapı çalışmıyorsa
`502` + hata metni döner (masaüstü ayarlarında "Test bildirimi" düğmesi bunu kullanır).

## Torrent

| Metot | Yol | Gövde |
|---|---|---|
| POST | `/torrents` | `{ "source": "magnet:..." \| "base64 .torrent", "dir": "...", "name": "..." }` |
| GET | `/torrents` | `{ "ok": true, "torrents": [{ "id", "filename", "status", "downloadedBytes", "totalBytes", "speedBps", "peers", "error", "filePath" }] }` |
| POST | `/torrent/files` | `{ "source": "magnet:..." }` → dosya listesi (indirme **başlamaz**) |
| POST | `/torrent/files` | `{ "id": "uuid", "files": [0, 2] }` → eklenmiş torrent'in seçimini değiştirir |
| POST | `/torrent/upload` | `{ "filename": "x.torrent", "data": "<base64>" }` → telefondan `.torrent` yükler |

```json
{ "name": "arsiv", "infoHash": "0123...", "totalBytes": 3145728000,
  "files": [{ "index": 0, "path": "bolum-01.mkv", "length": 1572864000, "included": true }] }
```

Dosya seçimi:

- `POST /add` gövdesine `"files": [0, 2]` eklersen yalnız o dosyalar iner; alan yoksa hepsi.
- `POST /torrent/files` listesi `.torrent` kaynağında hemen, magnet'te metadata peer'lerden
  gelene kadar (en fazla 60 sn) sürer; süre aşılırsa `422`.
- Seçim değişince indirme durmaz: motor kalan parçaları yeniden planlar, bitmiş dosyalar
  diskte kalır. `totalBytes` seçili dosyaların toplamıdır; `/downloads` kaydında
  `torrentFiles` alanı seçim durumunu taşır (tek dosyalı torrentte boş olabilir).
- Boş seçim reddedilir (`400`, "En az bir dosya seçmelisin").

Torrent'ler `/downloads` listesinde `kind: "torrent"` olarak da görünür.
`filePath` tek dosyalı torrentte dosyanın kendisi, çok dosyalıda **indirme klasörüdür**.

### Telefondan `.torrent` yükleme

Telefon masaüstünün dosya sistemine erişemez, bu yüzden dosya içeriği base64 ile gönderilir:

```json
POST /torrent/upload
{ "filename": "arsiv-2026.torrent", "data": "<base64>", "files": [0, 2] }
```

- `data`: `.torrent` içeriği base64; `data:...;base64,` öneki de kabul edilir.
- Sunucu dosyayı **kalıcı** klasöre yazar (`<app_data>/torrents/<uuid>.torrent`) — kayıt
  `downloads.json`'a girdiği için uygulama yeniden açıldığında torrent kaybolmaz.
- `filename` **yalnız görünen ad** içindir; dosya yolunda istemci adı **kullanılmaz**
  (UUID üretilir) — yol enjeksiyonu riski yok.
- Sınırlar: 32 MB, bencode doğrulaması zorunlu; değilse `400`
  ("Bu dosya geçerli bir .torrent değil"). Boş/bozuk base64 → `400`, aşırı büyük → `413`.
- Yanıt: `{ "ok": true, "id": "uuid", "filename": "arsiv-2026", "torrent": true }`.
  Torrent motoru kapalıysa `400`.

Tohum oranı `/downloads` kaydındaki `swarm` alanında taşınır:

```json
"swarm": { "peers": 12, "seeders": 12, "uploaded": 524288000, "downloaded": 1048576000 }
```

Oran = `uploaded / downloaded`; `downloaded == 0` iken oran **tanımsızdır** (arayüz `↑`
göstergesini gizler). Eski kayıtlarda bu iki alan yoktur → `0` varsayılır.

`/add` ve `/torrents` kaynağı şu biçimlerde kabul eder:

- `magnet:?xt=...`
- 40 karakterlik hex info-hash
- `http(s)` **.torrent dosyası** veya `.torrent` indirme sayfası
- diskteki `.torrent` dosyası yolu

İndirme siteleri `.torrent` adresinde ilk istekte HTML sayfası dönebilir. Sunucu bu durumda
tarayıcı UA'sı + çerez ile tekrar dener, ardından sayfadaki gerçek `.torrent`/`magnet:`
bağlantısını izler. Hepsi başarısız olursa `400` ve "indirme sayfası gibi görünüyor" hatası döner.

## Medya araçları (yt-dlp)

| Metot | Yol | Not |
|---|---|---|
| GET | `/ytdlp` | `{available, path, version}` |
| GET | `/ytdlp/latest` | Güncelleme kontrolü: `{current, latest, updateAvailable, error?}`. `latest` GitHub releases API'sinden (`tag_name`), 30 dk önbellekli. **Ağ hatası 200 + `error` alanıyla döner** — istemci "kontrol edilemedi" gösterir, istek başarısız sayılmaz. |
| POST | `/ytdlp/install` | Resmi son sürümü indirir, **önce** yayıncının `SHA2-256SUMS` kaydıyla SHA-256 bütünlüğünü doğrular (uyumsuzsa kurulum reddedilir, kurulu sürüm aynen kalır), eski sürümü yedekleyip atomik taşır, `--version` ile doğrular (başarısızsa eski sürüm geri yüklenir). Kurulum yeri `<app_data>/bin/yt-dlp.exe`. Yanıt `{ok, path}`; hata 502 `{ok:false,error}`. Yavaş olabilir (≈7 sn / 20 MB). Güncelleme de aynı yolu kullanır, sonrasında sürüm önbellekleri temizlenir. |

Masaüstü ayrıca `ytdlp:install` olayıyla ilerleme yayınlar:
`{stage: "downloading"|"verifying"|"done"|"failed", downloaded, total, error?}`.

## Eklenti ↔ uygulama

- Yakalama açık/kapalı: `Settings.captureEnabled`
- Her indirmede onay iste: `Settings.askOnDownload` (kapalıysa eklenti doğrudan indirir)
- Avcı modu: `Settings.hunterEnabled`; içerik betiği seçilen öğenin `src`/`currentSrc`/
  `href` adresini `POST /add` ile `referer` olarak sayfa adresiyle gönderir.

## Ayarların dışa/içe aktarımı (yedekleme)

| Metot | Yol | Not |
|---|---|---|
| GET | `/settings/export` | `{format:"hydra-dl-settings", version:1, exportedAt, settings:{…}}`. **`webToken` varsayılan olarak yoktur** (dosya paylaşılabilir kalsın) ve **`proxyUrl` kullanıcı bilgisi (`kullanici:parola@`) her durumda ayıklanır** — token bayrağı açıkken bile yedeğe yazılmaz. `Content-Disposition: attachment` ile dosya olarak iner. |
| POST | `/settings/import` | Gövde aynı biçim. Yanıt `{settings, changed[], warnings[]}`; hata **400** ve ayarlar **değişmez** (doğrulama kaydetmeden önce). Gövde > 1 MB → 413. |

Kurallar:

- `includeToken=1` sorgu bayrağı **yalnız** açıkça istenirse erişim anahtarını dosyaya
  koyar. `token` adı **kimlik doğrulama** anahtarıdır; bayrakla karıştırılmaz.
- Proxy kimlik bilgisi (`proxyUrl` içindeki `kullanici:parola@`) hiçbir dışa
  aktarıma yazılmaz; geri yüklenen yedekte proxy yalnız `host:port` olarak
  gelir, kimlik bilgisi yeniden girilmelidir. Yedeklemede kalan hassas alan
  kişisel yol olan `downloadDir`'dır.
- İçe aktarma **mevcut ayarların üzerine birleştirir**: dosyada olmayan alan mevcut
  değeri korur. Bu yüzden token'sız bir yedek geri yüklenince kullanıcının anahtarı
  **silinmez**. Token'ı sıfırlamak istiyorsan `"webToken": ""` gönder.
- Değerler `Settings::normalize()` ile sınırlanır (port aralığı, bağlantı sayısı, token
  karakter seti, proxy şeması). Geçersiz değer sessizce düzeltilir.
- Dosyadaki `downloadDir` boşsa veya klasör oluşturulamıyorsa **önceki klasör korunur**
  ve `warnings` içinde bildirilir.
- `version` bu sürümden büyükse reddedilir (anlaşılmayan dosya yarım uygulanmaz).
- `changed` alanı camelCase anahtar listesidir; arayüz bunları Türkçe etikete çevirir.

## Kimlik doğrulama

Yakalama sunucusu yalnız `127.0.0.1` dinler, token istemez. Web sunucusu LAN'a açıldığında
`Settings.webToken` boş değilse `?token=` ya da `X-Hydra-Token` başlığı gerekir.

`Settings.webTls` açıkken web sunucusu **HTTPS** (kendinden imzalı) servis eder; aynı port
`http://` isteklerini reddeder. Sertifika `<app_data>/tls/cert.pem` + `key.pem`, kapsanan
adlar `tls.json`; LAN IP'si değişince sertifika yenilenir. `/appinfo` içindeki
`web.url`, `web.lanUrls` ve `webQr` bu şemaya uyar (`https://…`). Yakalama sunucusu
(`127.0.0.1:6712`) her durumda HTTP kalır.
