# AGENTS.md — hydra-dl

Kısa, güncel ve bağlayıcı. Uzun anlatım `docs/`, durum `HANDOFF.md`, yol haritası `PLAN.md`.
Üst klasör kuralları: `..\AGENTS.md` (Türkçe yollar, `npm.cmd`, PS 5.1 tuzakları).

## Komutlar

```powershell
npm.cmd install
npm.cmd run tauri dev                        # geliştirme (Vite + Tauri)
npm.cmd run build                            # yalnız arayüz (tsc + vite)
cargo fmt   --manifest-path src-tauri\Cargo.toml
cargo clippy --manifest-path src-tauri\Cargo.toml --all-targets -- -D warnings
cargo test  --manifest-path src-tauri\Cargo.toml
node tools/e2e.mjs --port 6790 --dir "$env:TEMP\hydra-e2e"          # uygulama açıkken (web açık; tokenliyse --token/HYDRA_WEB_TOKEN)
node tools/web-smoke.mjs --port 6790                                 # web API'si (opsiyonel)
node tools/web-ui-check.mjs                                          # web (telefon) arayüzü (mock API)
node tools/security-check.mjs                        # sır/yol/XSS taraması
node tools/hygiene.mjs                               # depo/disk sağlığı
node tools/build-extension.mjs                       # eklenti paketleri
node tools/ui-harness/run.mjs                        # masaüstü UI (mock API)
node tools/test-links.mjs · test-virtual.mjs · test-i18n.mjs · audit-i18n.mjs · test-schedule.mjs
node tools/soak.mjs --port 6790 --count 10            # eşzamanlı indirme (uygulama açıkken, web açık)
node tools/hang-check.mjs --port 6790                 # askıda sunucu → zaman aşımı (uygulama açıkken, web açık)
node tools/release.mjs <x.y.z> [--dry-run]            # yayınla (anahtar parolası sorulur)
node tools/nsis-sign.mjs --check                      # kod imzalama hazır mı? (sertifika opsiyonel)
node tools/net-capture-check.mjs                     # eklenti ağ yakalama
```

**Bitiş tanımı:** `node tools/gate.mjs` yeşil (fmt + clippy + cargo test + build +
security + i18n + birim testler + harness'lar tek komut); ağ/indirmeye dokunduysan
`tools/e2e.mjs` de. Biri kırmızıysa iş bitmedi.

## Mimari (tek cümlede her dosya)

| Yol | Sorumluluk |
|---|---|
| `src-tauri/src/model.rs` | `Download`, `Segment`, `Status`, `Kind`; **segment planlama + parça doğrulama (saf)** |
| `src-tauri/src/store.rs` | `downloads.json`, `Settings`, kuyruk seçimi; **ayar dışa/içe aktarma (saf)** |
| `src-tauri/src/engine/http.rs` | probe, Range indirme, parça birleştirme, **zaman aşımları** |
| `src-tauri/src/engine/hls.rs` | **HLS indirme**: playlist çözümü, paralel segment, AES-128, DRM reddi |
| `src-tauri/src/engine/dash.rs` | **DASH indirme**: manifest → sıralı birleştirme, ses/video ayrımı |
| `src-tauri/src/engine/fetch.rs` | HLS/DASH ortak segment indirme (Range + başlıklar + **geçici hatada yeniden deneme**) |
| `src-tauri/src/dash.rs` | **MPD çözümü (saf)**: SegmentTemplate/List/Base, BaseURL zinciri, DRM reddi |
| `src-tauri/src/extract.rs` | **akıllı kaynak bulucu**: HTML/JSON-LD/meta/video, HLS varyantları, yt-dlp formatları |
| `src-tauri/src/ytdlp.rs` | yt-dlp bulma, `-J` format listesi, süreç + ilerleme |
| `src-tauri/src/torrent.rs` | librqbit: magnet/.torrent, pause/resume, swarm, **dosya listesi/seçimi** |
| `src-tauri/src/manager.rs` | kuyruk/eşzamanlılık/ticker, yönlendirme, olaylar |
| `src-tauri/src/web.rs` | **tek API yönlendiricisi** + statik `webapp/` + token/CORS (+ HTTPS) |
| `src-tauri/src/tls.rs` | **kendinden imzalı TLS**: üretim, LAN adları, yeniden kullanım |
| `src-tauri/src/capture.rs` | aynı yönlendiriciyi `127.0.0.1:6712`'de açar (eklenti) |
| `src-tauri/src/commands.rs` | Tauri komut yüzeyi |
| `src/` | masaüstü arayüzü (vanilla TS); durum yalnız `downloads:changed` |
| `webapp/i18n.js` | **yerelleştirme motoru (tek kaynak, saf)**: `t`/`tt`, `localizeDom`; `i18n-en.js` sözlük, `i18n.d.ts` tipler, `src/i18n.ts` köprü |
| `src/virtual.ts` | **sanal liste matematiği** (saf): satır ofsetleri, görünen pencere, kaydırma kırpma |
| `src/ui/` | masaüstü arayüz modülleri: `dom`/`format` yardımcıları, `rows` satır, `list` sanal pencere, `selection` toplu işlem, `filelist` dosya seçimi, `detail` sağ panel, `inspect` inceleme, `bulk` toplu içe aktarma, `settings` ayarlar, `toolbar` filtre/arama/sıralama, `addbar` ekleme çubuğu, `capture`, `clipboard`, `updatestrip`, `shortcuts`, `modal`, `toast`. `main.ts` yalnız kabuk (~300 satır) |
| `src/updater.ts` | güncelleme çalışma zamanı; `updater-logic.ts` saf kararlar (atlanan/bekleyen sürüm) |
| `webapp/` | telefonda çalışan statik arayüz (derleme yok, SSE) |
| `webapp/links.js` | **toplu içe aktarma ayrıştırıcısı** (saf): satır/virgül, `<sarmal>`, `magnet`, yinelenen eleme, 500 sınırı |
| `extension/` | Chrome/Edge MV3: panel, avcı modu, **ağdan medya yakalama**; `build-extension.mjs` üretir |
| `extension/netlog.js` | **medya isteği sınıflandırıcı** (saf): m3u8/mpd/mp4/ses; segment elenir |
| `tools/` | e2e, soak, hang-check, release, UI harness, güvenlik/hijyen denetimleri |
| `docs/API.md` | **API sözleşmesi — kırıcı değişiklik önce buraya** |

## Değişmezler (bozulursa indirmeler bozulur)

1. **Segment planı**: boşluk/çakışma yok, `end` dahil, toplam = `total` (`model::tests`).
2. **Parça dosyaları**: `parts/<id>/<index>.part`, sıralı ekleme; kayıt/diskop uyuşmazsa
   diskteki gerçek boy esas.
3. **Duraklat ≠ iptal**: duraklatma parçaları saklar, iptal siler.
4. **Atomik bitiş**: `<hedef>.hydra-tmp` → rename; bitişte parça boyutları **diskten**
   doğrulanır, eksikse `failed` ve parçalar korunur (hata yolunda `.hydra-tmp` silinir).
5. **Olay sözleşmesi**: `downloads:changed` her zaman tam `Download[]` (camelCase).
6. **Durum şeması**: `downloads.json` alanları `#[serde(default)]` ile geriye uyumlu;
   alan sil/yeniden adlandır → `STATE_VERSION` + migrasyon.
7. **API sözleşmesi** (`docs/API.md`): `/probe`, `/add`, `/downloads/{id}/...`,
   `/events`, `/settings`, `/torrents`, `/torrent/files`, `/torrent/upload`. Masaüstü, web
   ve eklenti aynı sözleşmeyi kullanır.
8. **Tauri argümanları** JS'ten camelCase (`deleteFile`, `format`, `media`).
9. **Torrent kuyruğu ayrı**: torrent'ler `take_queued`'ya girmez, kendi motorunda sürer.
10. **Web sunucusu LAN'a açılır**: `0.0.0.0` + token opsiyonu. Token boşsa uyarı metni
    arayüzde kalmalı; varsayılan **kapalı**.
11. **Avcı modu varsayılan kapalı**: içerik betiği yalnız ayar açıkken etkinleşir
    (kullanıcı rahatsız olmasın diye). Bu varsayılanı değiştirme.
12. **Ağ yakalama varsayılan kapalı** (`netCapture`): açıkken yalnız medya uzantılı/türlü
    istekler saklanır, sekme başına tutulur, sekme kapanınca silinir. Kayıt asla dışarı
    gönderilmez.
13. **Askıda kalan sunucu sınırsız beklenmez**: yanıt 30 sn, gövde sessizliği 30 sn, probe
    zaman aşımlı; askıda kalmada **tekrar denenmez** (`http::Timeouts`).
14. **Yerelleştirme tek kaynak**: yeni metin ya mevcut Türkçe metni kullanır ya
    `webapp/i18n-en.js`'e anahtar ekler; `audit-i18n` kapsamı zorlar. Varsayılan **Türkçe**,
    dil değişimi sayfa yenilemez (SSE kopmasın).
15. **Güncelleme**: imza `pubkey` ile doğrulanmadan hiçbir ikili çalıştırılmaz; özel anahtar repoya **asla** girmez — yalnız yerel şifreli kopya + CI `release` ortamı secret'ları (`TAURI_SIGNING_*`, bkz. `SECURITY.md` "Anahtar operasyonu"); onaysız kurulum yok; kurulum öncesi kapanış indirmeleri `Queued`
    bırakır (kullanıcının `Paused`'ına dokunmaz); başarısız kurulum `cancel_shutdown` ile
    kuyruğu geri açar.

## Güvenlik değişmezleri (ihlal = merge yok)

Açık kaynak ve **LAN'a açılan HTTP sunucusu**: aşağıdakiler pazarlık konusu değil. Ayrıntı:
`SECURITY.md`. Kontrol: `node tools/security-check.mjs`.

1. **Varsayılan reddet.** Yeni HTTP yolu **otomatik** token korumasına girer (`needs_token`).
   Serbest bırakma yalnız `/health` + gerçek statik dosya için, açıkça. "İzinli prefix
   listesi" **yasak** — bir kez `/torrent/files` ve `/notify/test` bu yüzden korumasız
   kaldı. Yeni yolu `token_varsayilan_olarak_her_yolu_korur` testine ekle.
2. **Kullanıcı girdisinden dosya yolu kurma.** `Path::join` yetmez (Windows'ta `C:/…` kökü
   ezer). Her yerde `resolve_static_path` deseni: `..`, `\`, sürücü öneki, UNC reddedilir +
   `canonicalize` ile kök altı doğrulanır. Testsiz kabul edilmez.
3. **Origin kontrolü kaldırılmaz** (`origin_guard`): aynı köken veya eklenti şeması;
   `null`/`data:`/`file:` reddedilir.
4. **HTML'e dış veri yazma:** `innerHTML` yalnız sabit şablon; dış veri `textContent` veya
   `escapeHtml`/`escapeAttr`. `security-check` denetler.
5. **Kabuk yok:** `Command::new("cmd"/"powershell"/"sh")` yasak; dış süreçler `arg` listesiyle.
6. **Sır/kişisel yol commit etme.** `security-check` token, anahtar ve `C:\Users\…` arar.
   Test mock'larında örnek yol kullan (`C:\Users\ornek\…`).
7. **CI yeşil olmadan merge yok:** test + clippy + fmt + `security-check` + `npm audit` +
   `cargo audit` + CodeQL. `cargo audit` muafiyeti yalnız gerekçesiyle `audit.toml`'da.
8. **Yıkıcı işlemler varsayılan kapalı:** `deleteFile`, toplu temizlik → parametresiz yapılmaz.

## Kurallar (kullanıcı talebi)

- **Commit/push yalnız kayda değer gelişmede.** Çalışan, doğrulanmış bir dilim bitince
  tek anlamlı commit.
- **Proje dizininden çıkma.** Komutlar `hydra-dl/` içinde; `..\` altındaki projelere dokunma.
- **Workspace şişmesin.** `target/`, `node_modules/`, `dist/`, loglar, ekran görüntüleri
  repoya girmez. Geçici çıktı `%TEMP%` altına; `git status` temiz okunmalı.
- **AGENTS/PLAN/HANDOFF güncel ve kısa** (150 satırı geçmesin; uzun kısım `docs/`a).
  Yeni oturum → önce `HANDOFF.md` oku; bitince 10 satır yaz.
- **Lisans AGPL-3.0-or-later.** Ticari kullanım serbest, kapalı dağıtım yasak.
- **Yasal sınır**: DRM kırma, ödeme duvarı/reklam atlatma, kaynak gizleme yok.
- **Arayüz Türkçe, kod İngilizce.** Kullanıcıya görünen her metin Türkçe ve doğru yazım.

## Tuzaklar (özet — ayrıntı `docs/TRAPS.md`)

- `npm.ps1` engelli → `npm.cmd`. `.ps1` ASCII; UTF-8 kaynak `write`/`edit` ile.
- Disk dolu → garip derleme hataları; `hygiene --clean` + `cargo clean`. Sunucu kesintisi
  sonrası bozuk PDB/incremental → `target\debug\deps\hydra_dl-*` + `incremental` sil.
- `setup()` ana thread'de: orada `tokio::spawn` **yasak** → süreç sessizce kapanır.
- `panic = "abort"`: panic tüm süreci öldürür; yeni bağımlılıkta stderr'i yakala.
- Vite 1420 `strictPort`; yakalama 6712 (loopback), web 6790 (LAN).
- Paketlenen `webapp/` ayrı test edilmeli; `tauri dev` yeşilken NSIS bozuk olabilir.
- Eklenti `HX.api.` kullanır (`compat.js` ilk yüklenir); `chrome.*` callback ekleme.
- `build/extensions/*` üretilen çıktı; kaynağı `extension/`. `.cmd` için
  `spawn(..., { shell: true })` şart; `signCommand` **`src-tauri/` içinden** çalışır.

## Yeni özellik akışı

Saf mantıksa `model`/`util`/`extract` içinde **önce test**; ağ katmanı `engine`/`torrent`/`ytdlp`;
komut+olay `manager`/`commands`; API sözleşmesi `docs/API.md` + `web.rs`; arayüzler `src/`,
`webapp/`, `extension/`; doğrula (üç komut + e2e), sonra `HANDOFF.md`.
