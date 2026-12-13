# HANDOFF

> Yeni oturum: **önce bu dosyayı oku**, sonra `git status`. Bitirdiğin dilimi en alta 10 satır yaz.

**Son güncelleme:** 2026-12-13 · denetim sonrası düzeltmeler (Faz 0-3) · AGPL-3.0-or-later

---

## Nerede kaldık

v0.2 kapsamı çalışıyor ve **gerçek içerikle doğrulandı**: segmentli HTTP, akıllı kaynak bulucu,
yt-dlp medya indirme (tek tıkla kurulum dahil), BitTorrent motoru, masaüstü kalite paneli,
telefon için web arayüzü, tarayıcı eklentisi (panel + avcı modu).

**Repo public:** <https://github.com/TitanLion72/hydra-dl> (AGPL-3.0, ilk commit `9495fd4`).

**Kurulu sürüm:** v0.8.1 (`%LOCALAPPDATA%\Hydra DL`); **v1.0.0 yayında** (2026-12-13, imzalı; güncelleme şeridi kurulu sürüme önerecek).

## Bu oturum (v0.9.0 — torrent düzeni + ekleme akışı)

| Ne | Kanıt |
|---|---|
| Torrent alt klasörü, **kayıt anında atomik** (`create_dir` yarışı yok) | `cargo test` **205**; gerçek `.torrent` ile `(2)` doğrulandı |
| Yükseltmede yarım torrent sıfırdan inmez (`item.dir` sabit) | `yarim_torrent_kendi_klasorunde_devam_eder` |
| Silmede boş klasör temizlenir, **kök asla silinmez** | 2 test (eski düz kayıtlar) |
| `.torrent` adı yerel bencode'dan, **ağ turu yok** | `librqbit-bencode` 9 (`dyn_from_bytes`) |
| "Nereye" klasör seçimi + `#probe-dir` artık gerçekten gönderiliyor | ui-harness |
| İnceleme/toplu = erişilebilir modal (`role=dialog`, odak tuzağı, `Esc`, `inert`) | ui-harness |
| Kapılar | fmt, clippy `-D warnings`, build, harness, web-ui, i18n 25, links 27, virtual 28, schedule 24, updater 17, eklenti 30, security — **hepsi PASS** |

**Bu oturumda bulunan gerçek hatalar:** (1) alt klasör kayıt anında oluşturulmadığı için
aynı adlı iki torrent tek klasörü paylaşabiliyordu; (2) eski düz kayıtlarda "dosyalarıyla sil"
**boş indirme kökünü** kaldırabiliyordu; (3) aynı torrent ikinci kez eklenince kayıt motorun
gerçek klasörü yerine `(2)`'yi gösteriyordu; (4) `#probe-dir` klasörü gösterip göndermiyordu.

**Canlı GUI testi yapılmadı:** `tauri dev` kullanıcının gerçek `downloads.json`'ına dokunur.
Gerçek `.torrent` fikstürüyle fonksiyon düzeyinde doğrulandı.

## Arayüz kimliği (aynı oturum, v1.0 dilimi)

Tasarım kararları **Codex CLI** danışmasıyla (`docs/design-consult-codex.md`): teşhis
"renk değil **kart düzeni**" oldu.

| Değişiklik | Kanıt |
|---|---|
| Kart listesi → kuyruk: düz satır, 1 px ayırıcı, nötr ikon, ad tek 600 öğe | ekran görüntüsü; `virtual.ts` 79/8 → 68/0 |
| Tek vurgu (indigo), gradyan/parıltı yok, AA kontrast **metnin yüzeyine** karşı | harness: `--muted-2` 3.83 → 4.59 |
| `:focus-visible` halkası, `prefers-reduced-motion`, toast `role=status` | harness klavye senaryosu |
| Ekleme çubuğu 7 → 4 kontrol (`Seçenekler` menüsü: tür + klasör + toplu) | harness |
| Sağ detay paneli; `#files-sheet` **kaldırıldı** (tek yol) | harness: `#files-sheet` sayısı 0 |
| Yeni uygulama ikonu + logo (Codex `image_generation`, 1024px → 32/128/256/512/.ico) | 32×32 gözle doğrulandı |

| `main.ts` modül bölünmesi: 2341 → **302 satır**, `src/ui/` 18 modül | her dilim harness PASS, davranış aynı |
| i18n denetimi kaynağı tarıyor (t() + title: alanları) | 8 eksik anahtar bulundu ve kapatıldı |

Kapılar: 205 Rust testi + fmt + clippy + build + harness + web-ui + i18n 25 + links 27 +
virtual 28 + schedule 24 + updater 17 + eklenti 30 + security — hepsi PASS.

## Doğrulanmış (önceki oturumlar, kanıt var)

| Ne | Kanıt |
|---|---|
| Segmentli indirme | `tools/e2e.mjs` → 16 MB sha256 ✓ |
| Web API + SSE, LAN, tray, HTTPS | `web-smoke`, `check-web-tls` 21/21 |
| yt-dlp / YouTube | kurulum 7 sn; 4K probe 49 format; 360p indi |
| Torrent (yasal) | Ubuntu 24.04 3.1 GB; Big Buck Bunny 264 MB; 4 yarım indirmeyle devam |
| HLS / DASH | 13 HLS + 9 MPD; canlı HLS, AES-128, DRM→400 |
| Güvenlik / audit | `security-check` PASS, `cargo audit` exit 0 |

Detay: `docs/HISTORY.md`. Bu oturumun ayrıntıları yukarıda.

## Önceki oturumlarda düzeltilen gerçek hatalar

Tam liste: [`docs/HISTORY.md`](docs/HISTORY.md) (25 madde). Öne çıkanlar: web sunucusu kök
dışını servis ediyordu; token koruması 2 ucu atlıyordu; localhost CSRF; `.hydra-tmp`
sızıntısı; HLS/DASH'te yeniden deneme yokluğu; askıda sunucuda sonsuz asılma.
Diğer: 429/503 + `Retry-After`, torrent dosya seçimi, ağ yakalamada sekme başına kuyruk.

## Bilinen açık uçlar

- **Firefox/Zen**: `compat.js` + `HX.api` + `background.scripts` + gecko id ile paket hazır;
  19 statik test + kullanıcı Zen'de yükleyip çalıştırdı ("çözdüm şimdi oldu"). MV3 arka plan
  sayfası boşta about:debugging'de "Stopped" görünür — normal, hata değil.
- **Torrent etik sınırı:** motor gerçek ve yasal torrentlerle (Ubuntu, Big Buck Bunny)
  doğrulandı; telifli içerik test edilmedi, edilmeyecek.
- **Eklenti Chrome/Edge'de gerçek tarayıcıda doğrulandı** (Edge 156 + Playwright, 17 madde;
  `tools/ext-check/REPORT.md`). Chrome markalı derlemede `--load-extension` kapalı olduğu
  için Edge kullanıldı; elle yükleme yolu değişmedi.
- Torrent dosya seçimi canlı doğrulandı (0.2.3): liste + `files:[0,2]` doğru boyutlar.
- **Windows bildirimi çalışıyor** (kullanıcı teyit etti): biten indirmede toast görünüyor;
  AUMID + `notify-rust` yeterliydi. Telefon tarafı cihazda denenmedi.
- **Çerez/oturum**: eklenti `cookies` izniyle, kullanıcı indirmeyi başlattığında hedef
  adresin çerezlerini toplar ve **yalnız kullanıcının kendi Hydra sunucusuna** gönderir.
  Firefox'ta tüm siteler için host izni kullanıcı onayı ister; izin yoksa indirme
  **çerezsiz** sürer. Çerez `downloads.json`'da saklanır (duraklat/devam için) — dikkat.
- **Tray**: tepside sürer (indirmeler devam eder); çıkmak için tray → **Çıkış**.
  Tooltip'te aktif indirme + hız. Simge gizli kutuda olabilir.
- **HLS (`.m3u8`) yt-dlp olmadan**: segmentler paralel indirilir, AES-128 çözülür,
  master playlist'te en yüksek varyant seçilir, duraklat/devam çalışır; DRM reddedilir.
- **DASH (`.mpd`) yt-dlp olmadan**: `SegmentTemplate` (süre/sayı, `SegmentTimeline`),
  `SegmentList`, tek dosyalı `SegmentBase`, `BaseURL` zinciri. Ses ayrı akıştaysa **iki
  dosya** üretilir; birleştirme ffmpeg ister. Duraklatma dosyayı saklamaz (baştan indirir).
  Canlı akış ve `EXT-X-BYTERANGE` desteklenmez.
- **Depo sağlığı**: `node tools/hygiene.mjs` — git, büyük dosya, `.git` boyutu, `target/`
  şişmesi, geçici klasörler, disk eşiği, güvenlik. `--clean` geçici `hydra-*` klasörlerini
  siler. CI'da değil; elle/haftalık.
- **Telefondan torrent**: `.torrent` base64 ile `POST /torrent/upload`'a gider ve
  `<app_data>/torrents/<uuid>.torrent` olarak saklanır; kayıt silinince kopya gider.
  Tohum oranı `↑ 1.25`. **HTTPS** ayarlardan açılır; sertifika `<app_data>/tls/` altında,
  LAN adlarını kapsar, IP değişince yenilenir. Kendinden imzalı → tarayıcı uyarır
  (**Gelişmiş → devam et**). Yakalama sunucusu (`6712`) **HTTP kalır**.
- Avcı modunda `webRequest` yok; sayfa içi blob/manifest yakalama henüz yok.
- Yeniden deneme HTTP indirmesinde **ve** `probe` (HEAD/Range) aşamasında geçerli;
  `.torrent` çözümleme tek deneme yapar, medya (yt-dlp) kendi retry'ini yapar.

## Paketleme

İlk NSIS paketi web arayüzünü **404** veriyordu (`resources` `_up_/` altına koyuyordu);
nesne biçimi + `pick_webapp_dir` ile düzeldi. Paket her değişiklikten sonra **gerçekten
kurulup** denenmeli — `tauri dev` yetmez (`docs/TRAPS.md`).

## Sıradaki iş

1. **Telefon testi** (kullanıcı): `http://<LAN-IP>:6790` — torrent dosya seçimi, yt-dlp
   düğmesi, proxy alanı. Sunucu tarafı doğrulandı, cihazda denenmedi.
2. **Dış PR'lar (`smart-screen`, bizim repo değil):** #3 yol enjeksiyonu **doğru** (ham
   soketle 10/10); #1 `audit` kırmızısını gideriyor; #2 çakışıyor ve lockfile'da alakasız
   sürüm değişikliği var. Kullanıcı onayı bekliyor.
3. **Tamamlanan dilimler:** 0.3.8 toplu içe aktarma · 0.3.9 toplu seçim + sanal liste ·
   0.4.0 yt-dlp güncelleme · 0.4.1 ayar yedekleme · 0.5.0 TR/EN · 0.6.0–0.6.7 dayanıklılık
   (detay `docs/HISTORY.md`) · 0.7.0 pano izleme + zamanlanmış indirme + adil hız + HLS canlı.
4. **Otomatik güncelleme — BİTTİ, yayında.** v0.8.0 (bootstrap) + v0.8.1 (gerçek güncelleme:
   şerit → Güncelle → %81 → kurulum → `/health` 0.8.1). Anahtar
   `~/.tauri/hydra-dl-updater.key` (parolalı, **yedeklenmeli**). Yayında düzeltilenler:
   `gh` boşluğu noktaya çeviriyor (manifest 404), parola istemi görünmüyordu.
5. **0.9.0 BİTTİ (yayın bekliyor):** torrent alt klasörü + "Nereye" + erişilebilir modallar.
6. **Sonra:** v1.0.0 görünüm + `main.ts` modülerleştirme (plan hazır:
   `docs/superpowers/plans/2026-12-09-hardening-ui-plan.md`, görev 7–10) · kod imzalama
   sertifikası (senin kararın, ücretli) · Linux/macOS deneysel.
7. Küçükler: `ringbuf` muafiyeti `librqbit-utp` 0.4.9+/0.5.2+ çıkınca kalkar.

## Oturum kesilirse ilk komut

```powershell
cd C:\Users\titan\Projeler\hydra-dl
git status --short
node tools/gate.mjs --quick
```

## Oturum 2026-12-13 (denetim sonrası düzeltmeler, `docs/denetim-sonrasi-plan.md`)

1. Beş bağımsız denetim (UI/motor/güvenlik/eklenti/updater) + kullanıcı
   şikâyetleri doğrulandı; plan Faz 0-3 olarak uygulandı (orkestrasyonla).
2. **Faz 0:** cookie API'den gizli + capture settings yazmıyor; çift torrent
   reddi; fetch timeout'ları; store yedeği. **Faz 1:** İncele yarışı kapalı;
   eklenti hover butonu (kapalı varsayılan); updater manuel denetim + son
   kontrol + artefakt assert'i. **Faz 2:** indirme-başı 6 seçenek uçtan uca,
   `.torrent` seçici, canlı detay + tür filtresi, HLS kalite seçimi (DASH
   temsil seçimi ayrı iş, `docs/API.md` notlu), güvenlik kalanları (Host
   allowlist, CSP/nosniff, TLS sertifika düzeltmesi kalktı).
3. **Faz 3:** `node tools/gate.mjs` tek komut kapı (14 adım, CI `--quick`);
   `AGENTS.md` bitiş tanımı gate'e çevrildi. Tam koşum 14/14 PASS.
4. Kalan kararlar kullanıcıda: branch protection (CI zorunlu kontrol),
   CI release workflow (isteğe bağlı), DASH temsil seçimi, kod imzalama.
