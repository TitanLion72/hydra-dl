# PLAN

v0.2 = "IDM'den iyi" temeli. Sıra bağımlılığa göre; üstteki bitmeden alttakine geçilmez.

## v0.2 — tamamlanan

- [x] Segmentli HTTP indirme, devam, kuyruk, hız limiti (v0.1 çekirdeği)
- [x] yt-dlp: format listesi (`-J`), kalite seçimi, ilerleme, iptal
- [x] **Akıllı kaynak bulucu** (`extract.rs`): meta/og/JSON-LD/video/iframe/script tarama,
      HLS varyant çözümü, reklam ve `blob:`/`data:` ayıklama, bilinen medya siteleri
- [x] **BitTorrent/P2P** (librqbit): magnet + .torrent, pause/resume, peer sayısı,
      açılışta yeniden bağlanma
- [x] **Kalite/format paneli** (masaüstü): İncele → format tablosu, dosya adı, diğer kaynaklar
- [x] **Telefon için web arayüzü**: `webapp/` + LAN sunucusu, SSE, PWA, token, QR eşleşme
- [x] **Tek API** : yakalama ve web sunucusu aynı yönlendiriciyi kullanır (`docs/API.md`)
- [x] Tarayıcı eklentisi: IDM tarzı panel, avcı modu, paneli kapatma ayarı
- [x] **yt-dlp tek tıkla kurulum** (GitHub releases → `<app_data>/bin`, doğrulamalı)
- [x] **Video-only formatlara otomatik ses ekleme** (`137+bestaudio/137`)
- [x] AGPL-3.0 lisansı, GitHub şablonu, CI, README/ARCHITECTURE/FAQ
- [x] Görsel/UI koşum takımı: `tools/ui-harness` (mock API + Playwright)
- [x] Sağlamlık: `.torrent` indirme sayfası takibi (çerez/UA), bağlantı bütçesi
      (toplam 64 soket), medyada parça eşzamanlılığı + hız limiti
- [x] Web arayüzünde yt-dlp kurulum düğmesi + `tools/web-ui-check.mjs`
- [x] **Torrent'te dosya seçimi**: `POST /torrent/files` (liste + seçim), indirme
      durmadan seçim değiştirme, masaüstü + telefon arayüzü

## v0.4 — kullanım kolaylığı (tamamlanan)

- [x] **Pano izleme**: bağlantı kopyalanınca adres alanı dolar (varsayılan **kapalı**,
      yalnız pencere odaktayken okur, kullanıcının yazdığını ezmez, aynı bağlantı iki kez
      doldurulmaz). Saf mantık `src/clipboard-watch.ts`, 16 test.
- [x] **Zamanlanmış indirme**: `02:00–06:00` gibi pencere; dışında yeni indirme başlamaz,
      sürenler **durmaz**; gece yarısını aşan aralık (23:00–05:00). Saf hesap hem Rust
      (`schedule.rs`) hem TS (`schedule.ts`), 31 test.
- [x] **Adil hız paylaşımı**: hız bütçesi açık indirmelere eşit bölünür (10 indirme +
      1 MB/s → 100 KB/s), alt sınır 1 KB/s, `0` = sınırsız.
- [x] **HLS canlı akış kaydı**: ENDLIST yoksa playlist yoklanır, yeni segmentler indirilir
      (ENDLIST / iptal / 6 saat sınırı); tekrar indirme yok — gerçek sunucuyla E2E test.
- [x] **HLS `EXT-X-BYTERANGE`**: `uzunluk[@offset]`, offset yoksa önceki parçanın
      bitişinden devam (RFC 8216), dosya değişince sıfırlanır.
- [x] **Kod imzalı NSIS iskeleti**: `tools/nsis-sign.mjs` (pfx veya depo parmak izi);
      sertifika tanımlı değilse derleme **aynen** çalışır.

## v0.3 — bir sonraki dilim (tamamlanan çekirdek)

- [x] **Çerez/oturum aktarımı**: eklenti `cookies` izni → `/probe` + `/add` `cookie` →
      `Cookie` başlığı + yt-dlp `--add-header`; CRLF/8 KB doğrulaması
- [x] `Retry-After` + üstel geri çekilme (segment başına 5 deneme, `Download.retry`)
- [x] **Proxy** (HTTP/HTTPS/SOCKS5): tek ayar, HTTP + probe + yt-dlp; torrent hariç
- [x] **HLS indirme (yt-dlp olmadan)**: `.m3u8` → segmentler paralel çekilir,
      AES-128 şifre çözme, master playlist'te en yüksek varyant, fMP4 `EXT-X-MAP`,
      duraklat/devam; DRM (`SAMPLE-AES` vb.) **reddedilir**
- [x] **DASH indirme (yt-dlp olmadan)**: `.mpd` → `SegmentTemplate` (süre/sayı ve
      `SegmentTimeline`), `SegmentList`, tek dosyalı `SegmentBase`, `BaseURL` zinciri,
      en yüksek varyant; `ContentProtection` (DRM) **reddedilir**. Ses ayrı akıştaysa
      ikinci dosya üretilir (birleştirme ffmpeg ile).
- [x] **Avcı modunda ağ isteği dinleme (`webRequest`) ile blob/manifest yakalama**:
      `m3u8`/`mpd`/`mp4`/ses istekleri sekme başına yakalanır, panelde listelenir,
      tek tıkla indirilir; HLS/DASH parçaları listeye alınmaz (gürültü olmasın).
      Varsayılan **kapalı**, yalnız medya istekleri saklanır.
- [x] Bildirimler (tamamlandı/hata) — `notify-rust` + AUMID, kullanıcı teyit etti
- [x] **Tray simgesi**: menü (Göster/Gizle, Tümünü duraklat/devam, Çıkış), sol tık
      pencereyi açar, pencere kapatınca tepsiye küçülür, tooltip'te aktif indirme + hız
- [x] **Web arayüzünde torrent ekleme**: telefondan `.torrent` yükleme
      (`POST /torrent/upload`, base64 + bencode doğrulama, kalıcı klasör) ve
      tohum oranı (`↑ 1.25`) masaüstü + telefon satırlarında
- [x] Toplu içe aktarma: yapıştırılan listeden bağlantı çıkarma, yinelenen eleme,
      bağlantı olmayan satırları gösterme, sıralı ekleme + başarısızları kutuda bırakma.
      Ayrıştırıcı **tek kaynak** (`webapp/links.js`), masaüstü + telefon aynı kodu kullanır.
      Panoda birden çok bağlantı varsa "Yapıştır" doğrudan toplu pencereyi açar; Ctrl+Shift+V.
- [x] **Geçmişte arama + sıralama**: ad/adres araması (Türkçe/büyük-küçük harf
      duyarsız), sıralama (tarih/ad/boyut/durum, tercih kalıcı), Ctrl+F ve `/`
      kısayolları, aramada boş durum metni
- [x] **Geçmişte toplu seçim + sanal liste**: satır seçim kutuları, seçim çubuğu
      (duraklat/devam/iptal/çıkar), Ctrl+A; 150+ kayıtta yalnız görünen pencere çizilir
      (`src/virtual.ts`, değişken satır yüksekliği, overscan) — 300 kayıtta DOM'da ~14 satır
- [x] **yt-dlp otomatik güncelleme**: `GET /ytdlp/latest` (GitHub releases `tag_name`,
      30 dk önbellek) + sürüm karşılaştırma (`is_newer`: eksik bileşen 0, `.1` yeniden
      yayını yeni sayılır, okunamayan kurulu sürüm güncellenebilir). Masaüstü + telefonda
      "Güncelleme var mı?" → "Güncelle (sürüm)" düğmesi; güncelleme mevcut kurulum
      yolunu kullanır, sonrasında iki önbellek de temizlenir. Ağ hatası 200 + `error`
      alanıyla döner (istek başarısız sayılmaz).

## Güvenlik — tamamlanan (2026-10-28)

- [x] **Yol okuma açığı kapatıldı** (`resolve_static_path`: bileşen doğrulama +
      `canonicalize`; symlink dahil)
- [x] **Token koruması varsayılan reddet** (`needs_token`) — yeni uç otomatik korunur
- [x] **Origin kontrolü** (`origin_guard`) — localhost CSRF kapalı
- [x] `SECURITY.md` tehdit modeli + 10 bağlayıcı kural; AGENTS'te "Güvenlik değişmezleri"
- [x] CI: **CodeQL** (Rust + JS/TS), `cargo audit`, `npm audit`,
      `node tools/security-check.mjs`
- [x] CodeQL analizi yapıldı; bulgular ya düzeltildi ya `SECURITY.md`'de gerekçeyle
      kabul edildi (SSRF, download_dir)
- [x] Rate limit (10 dk / 20 hatalı token → 429) — `AuthLimiter` (0.2.8)
- [x] Token karşılaştırmasını sabit zamanlı yap (`subtle`/elle) — `token_matches` (0.2.8)
- [x] İsteğe bağlı HTTPS (yerel ağda self-signed): `tls.rs` — sertifika
      `<app_data>/tls/` altında, LAN adreslerini kapsar, IP değişince yenilenir;
      ayarlarda "HTTPS kullan" anahtarı (varsayılan kapalı)

## v1.0 — dağıtım

- [x] **Otomatik güncelleme** (tauri-plugin-updater 2.14.1 + imzalı manifest) —
      **BİTTİ, canlı E2E yapıldı** (0.8.0 → 0.8.1 gerçek güncelleme, `/health` 0.8.1).
      `Settings.updateCheck` (varsayılan açık, masaüstü + telefon), açılışta sessiz
      kontrol, "v… hazır · Güncelle / Sonra" şeridi, imzalı indirme + sessiz kurulum,
      kurulum öncesi temiz kapanış, başarısız kurulumda kuyruk geri açılır, yarım
      kurulum kırmızı şerit, `tools/release.mjs` (tek komut + `--dry-run`).
- [~] **Kod imzalı NSIS** — iskelet hazır (`tools/nsis-sign.mjs`,
      `bundle.windows.signCommand`); sertifika yoksa derleme imzasız devam eder.
      **Kalan:** kod imzalama sertifikası (ücretli; karar kullanıcıda).
- [x] **Ayarların dışa/içe aktarımı** (0.4.1): `GET /settings/export` +
      `POST /settings/import`, `hydra-dl-settings` imzası + sürüm, token varsayılan
      olarak **dışa aktarılmaz**, içe aktarma birleştirir (token'sız yedek anahtarı
      silmez), değerler normalize edilir, klasör oluşturulamazsa önceki korunur.
- [x] **TR/EN yerelleştirme** (0.5.0 — `webapp/i18n.js`, envanter tam).
- [x] **Dayanıklılık testleri** (0.6.0–0.6.7): kopan bağlantı, atomik bitiş,
      `.hydra-tmp` sızıntısı, disk dolu, HLS/DASH parça retry, yeniden başlatma
      tutarlılığı, askıda kalan sunucu (yanıt/gövde/probe zaman aşımı), eşzamanlı soak
      (`tools/soak.mjs`), `tools/hang-check.mjs`.
- [x] **Kullanım kolaylığı** (0.7 dilimi): pano izleme, zamanlanmış indirme, adil hız
      paylaşımı, HLS canlı kayıt + `EXT-X-BYTERANGE`.
- [x] **Torrent düzeni + ekleme akışı** (0.9.0): her torrent kendi alt klasöründe
      (`<ad>`, çakışmada `<ad> (2)`), klasör **kayıt anında atomik** ayrılır (`create_dir`
      yarışı yok) ve `item.dir`'e sabitlenir — yükseltmeden sonra yarım torrent kendi
      klasöründe devam eder, sıfırdan inmez. Silmede boş klasör temizlenir, kök asla
      silinmez. `.torrent` adı **yerel bencode**'dan (ağ turu yok). Ekleme çubuğunda
      "Nereye" (klasör seçimi), inceleme panelindeki klasör artık gerçekten gönderiliyor.
      İnceleme/toplu pencereleri erişilebilir modal (`role=dialog`, odak tuzağı, `Esc`,
      odak dönüşü, arka plan `inert`).
- [ ] **Bilinen sınır**: aynı torrent iki kez eklenirse iki kayıt tek motor handle'ını
      paylaşır; birini "dosyalarıyla sil" diğerini de etkileyebilir. Doğru çözüm ikinci
      eklemeyi reddetmek (v1.0 sonrası).
- [x] **Arayüz kimliği (v1.0 dilimi, kısmi):** kart listesi → **kuyruk** (düz satırlar,
      1 px ayırıcı, nötr ikon, ad tek yarı-kalın öğe), tek vurgu rengi (indigo), AA
      kontrast (metin yüzeyine karşı ölçülüyor), `:focus-visible` halkası,
      `prefers-reduced-motion`, ekleme çubuğu 7 → 4 kontrol (`Seçenekler` menüsü),
      **sağ detay paneli** (`#files-sheet` kaldırıldı — tek yol), yeni uygulama ikonu ve
      logo. Tasarım danışması: `docs/design-consult-codex.md`.
- [x] **`main.ts` modülerleştirme:** 2341 → 302 satır; `src/ui/` altında 18 modül
      (dom, format, rows, list, selection, filelist, detail, inspect, bulk, settings,
      toolbar, addbar, capture, clipboard, updatestrip, shortcuts, modal, toast).
      Her dilim harness yeşiliyle commit'lendi; davranış değişmedi.
- [ ] Linux/macOS deneysel hedefler

## Bilinçli olarak yapılmayacaklar

- DRM korumalı içerik indirme
- Ödeme duvarı / reklam atlatma
- Kaynağı gizleyen veya platform şartlarını ihlal eden toplu kazıyıcılar
