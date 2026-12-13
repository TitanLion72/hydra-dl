# Denetim sonrası düzeltme planı (2026-12-13)

Beş bağımsız denetim (UI/UX, motor, güvenlik, eklenti, güncelleme/yayın) sonrası.
Kullanıcı kararları: sıralama aşağıdaki gibi; orkestrasyonla ilerlenecek;
eklenti hover butonu IDM tarzı, açılıp kapatılabilir olacak (kapalıyken
kullanıcı avcı seçim modunu kendisi açar); kalite kapısı kurulacak;
indirme başına seçenekler oldukça fazla ölçüde ama ayarlanabilir olacak.

## Kalite kapısı nedir?

"İş bitti" demeden önce koşulan **tek komutluk tam kontrol seti**: fmt + clippy +
cargo test + build + security-check + i18n/audit + node testleri + ui-harness +
web-ui-check. Biri kırmızıysa iş bitmemiş sayılır, commit atılmaz.
Bugün kontroller dağınık komutlar; kapı hepsini tek komutta toplar ve CI'da da
aynı set koşulur — böylece "bende çalışıyordu" ve sessiz regresyonlar kapanır.
Her düzeltme, regression testiyle aynı commit'te gelir.

## Faz 0 — Kritik kapatmalar

- [x] **0A Güvenlik:** `Download.cookie` API yanıtlarından çıkar (`model.rs`,
      yalnız iç kullanım); yakalama sunucusu `PUT /settings` (ve import)
      yolunu sunmasın (`web.rs`/`capture.rs`). Yeni testler: cookie serileşmede
      yok; capture yönlendiricisi settings yazma yolunu içermez.
- [x] **0B Torrent:** aynı info-hash ikinci kez eklenirse kayıt reddedilir
      (tek motor paylaşımı biter), boşa ayrılan `(2)` klasörü temizlenir;
      `run_http` stall hatasını ikinci kez denemesin.
- [x] **0C Fetch timeout:** HLS/DASH ortak segment yolu (`engine/fetch.rs`)
      yanıt + gövde sessizliği zaman aşımına sahip olsun; timeout'ta tekrar
      deneme yok (HTTP'deki stall bütçesi deseni).
- [x] **0D Store:** `downloads.json` parse edilemezse dosya yedeği alınıp
      uyarı verilsin, sessiz üzerine yazma olmasın; `STATE_VERSION` kontrolü.

## Faz 1 — Şikâyet düzeltmeleri

- [x] İncele yarışı: liste durumu tipli (loading/loaded/error/empty), liste
      hazır olmadan İndir devre dışı; doğrudan Ekle, torrent'te İncele'ye
      yönlendirsin.
- [x] Updater: manuel "Şimdi denetle" düğmesi, son kontrol durumu (hata
      görünür), atlanan sürümü gösterme yolu; release sonrası artefaktta
      endpoint/pubkey gömülü assert'i.
- [x] Eklenti: IDM tarzı hover indirme butonu (ayarlanabilir, varsayılan
      kapalı olabilir — karar: hunter varsayılanı kapalı değişmezi korunur);
      health sessiz hatası her yolda toast; sağ tık menüsüne sayfa bağlamı +
      SW açılışında kurulum onarımı; popup'a netCapture anahtarı.

## Faz 2 — Seçenek genişletme (önce docs/API.md)

- [x] İndirme başına seçenekler: `AddArgs` genişler (hız limiti, bağlantı
      sayısı, duraklat-başlat, zamanlama, proxy/başlık/çerez vb. — küresel
      varsayılanlar üzerine basılır). Sözleşme değişikliği önce `docs/API.md`.
- [x] Masaüstü `.torrent` dosya seçici; HLS kalite seçimi (DASH temsil seçimi
      ayrı iş — bkz. `docs/API.md` notu); diğer kaynaklardan seçim.
- [x] Detay paneli canlı güncelleme + eylemler (duraklat/devam, aç, klasörü
      göster); tür filtreleri.
- [x] Erişilebilirlik: ayarlar çekmecesi modal desenine, detay klavye/odak
      dönüşü, tablist semantiği, popover Esc, URL label.

## Faz 3 — Kalite kapısı

- [x] `tools/gate.mjs`: tek komutla tüm kontroller + özet tablo, kırmızı = exit 1.
- [x] CI'da zorunlu kapı (push/PR); branch protection kararı kullanıcıda.
- [ ] (İsteğe bağlı, ayrı karar) CI release workflow'u: secret ile imzalı
      derleme; mevcut TTY parola tasarımı korunur.
