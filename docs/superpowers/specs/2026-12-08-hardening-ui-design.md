# Sağlamlaştırma + yeni arayüz — tasarım

**Tarih:** 2026-12-08 · **Hedef:** v0.9.0 (davranış) + v1.0.0 (görsel kimlik)
**Durum:** yaklaşım onaylandı (kullanıcı: "reshape + restyle", 1A + 2A + 3A)

## Neden

Özellikler bitti, ürün **başkalarına dağıtılacak**. İki engel var:

1. **Akış boşlukları** (kullanıcının kendi şikâyeti): torrent'ler indirme klasörüne
   **düz** açılıyor (`torrent.rs:135` tek `output_folder`), ekleme anında ne indireceğini
   seçemiyorsun, "Ekle" ile "İncele" ayrı düğmeler ve seçenekler yalnız İncele'de.
2. **Arayüz yetersiz**: `main.ts` 2206 satır tek dosya, masaüstünde 8 `aria-*` / 0
   `tabindex`. Dağıtımda ilk izlenim ve erişilebilirlik zayıf.

## Hedefler

1. **Torrent dağınıklığı biter**: her torrent kendi alt klasörüne; eklerken klasör ve
   dosya seçimi.
2. **Tek ekleme akışı**: yapıştır → Enter (hızlı yol korunur); İncele artık bir **modal**
   (kalite + ad + klasör + torrent dosyaları).
3. **Yeni görsel kimlik**: koyu tema korunur, tipografi/renk/hareket yenilenir; sol
   kenar yok, **sağdan açılan detay paneli** var.
4. **Modülerlik**: `main.ts` gerçek sorumluluklara bölünür (görünür davranış değişmeden).
5. **Erişilebilirlik**: tüm etkileşim klavyeyle; odak halkası görünür; `aria-*` tamam.

## Hedef olmayanlar

- Mobil arayüzü yeniden tasarlamak (dokunmatik hedefler ve düzen **korunur**, yalnız
  renk/tipografi ortak tema uyumu).
- Eklenti arayüzünü yeniden tasarlamak.
- Linux/macOS.
- Türkçe dışında yeni dil.

## Kötü senaryolar

- Hızlı yapıştır-Ekle yavaşlar (kullanıcı günde onlarca kez kullanıyor).
- 300 kayıtlık listede yeni panel performansı düşürür.
- Torrent alt klasörü mevcut indirmelerin yolunu bozar (dosya bulunamaz).
- Restyle sırasında işlev kaybolur (bir düğme, bir kısayol).

## Kısıtlar

- Rust API sözleşmesi **korunur**; torrent klasörü için `dir` alanı zaten var
  (`add_download(url, dir, …)`) — yeni alan eklenmez, kullanımı düzeltilir.
- `downloads.json` geriye uyumlu kalır (`#[serde(default)]`); mevcut kayıtların
  `filePath`'i değişmez.
- Türkçe arayüz, İngilizce kod. `audit-i18n` yeşil kalmalı.
- Vanilla TS + CSS; **yeni UI çatısı (React/Vue) yok** — mevcut yapı korunur.
- Bitiş tanımı: `cargo test` + clippy + fmt + build + test-i18n + ui-harness +
  web-ui-check + security-check yeşil.

## Yaklaşımlar

### A) Davranış önce, görünüm sonra (seçilen)

v0.9.0: torrent alt klasörü + ekleme modalı + ekleme çubuğunda klasör/ad.
v1.0.0: görsel kimlik + `main.ts` modülerleştirme.

- Artı: her dilim kendi başına sevk edilebilir ve test edilebilir; UI'ı 2206 satırlık
  dosyada yeniden tasarlamak gerekmez.
- Eksi: görsel değişim iki adımda gelir.

### B) Tek büyük yeniden yazım

- Eksi: haftalarca görünür ilerleme yok; 191 testin çoğu UI'a bağlı olduğu için regresyon
  riski yüksek. **Reddedildi.**

### C) Yalnız görsel (restyle), davranış aynı

- Eksi: kullanıcının asıl şikâyeti (torrent dağınıklığı, seçenek yokluğu) çözülmez.
  **Reddedildi.**

## Kararlar (kullanıcı onayı)

| Karar | Seçim |
|---|---|
| Ekleme akışı | **1A** — üstteki çubuk kalır; İncele modal olur (kalite + ad + klasör + torrent dosyaları) |
| Liste yerleşimi | **2A** — tam genişlik liste + sağdan açılan detay paneli |
| Torrent | **3A** — her torrent kendi alt klasörü (`torrent.adı`), ekleme anında klasör seçilebilir |
| Genel yön | **Reshape + restyle**, sıra: davranış → görünüm |

## v0.9.0 — davranış

**Torrent alt klasörü — yol kaydı kayıt anında sabitlenir (kritik).**

Şu an `output_folder` indirme kökü; sonuç: `Downloads/` altında yüzlerce dosya.

**Alt klasör hesabı `add()` içinde değil, kayıt oluşturulurken yapılır** ve sonucu
`item.dir`'e yazılır. Neden: `resume_torrents` yarım kalan her torrent'i kayıtlı
`item.dir` ile yeniden ekler (`manager.rs:1640`). Hesap yeniden-ekleme sırasında
yapılsaydı, yükseltmeden sonraki ilk açılışta **her yarım torrent yeni boş klasöre
bakardı**, librqbit hash kontrolünde hiçbir şey bulamaz ve sıfırdan indirirdi;
kullanıcının parçaları öksüz kalırdı. Kayıt anında sabitleyince resume idempotent olur
ve eski kayıtlar **kendi eski klasörlerinde** devam eder (davranış değişmez).
Migrasyon yok, `STATE_VERSION` artmaz.

**Klasör adı nereden gelir (ekleme anında, senkron):**

| Kaynak | Ad |
|---|---|
| `.torrent` dosya yüklemesi | bencode `info.name` — elimizdeki baytlardan yerel çözüm (`librqbit_bencode`); ağ yok, anında |
| `.torrent` URL | aynı çözüm: URL'den küçük dosyayı çek, `info.name` oku; başarısızsa ipucu |
| magnet | `dn=` (varsa, zaten `torrent_name_hint`); yoksa kayıt `id`'si |
| hiçbiri | kayıt `id`'si (uuid klasör) |

**Metadata beklemek yok.** Hızlı yol (yapıştır + Enter) ek ağ turu yapmaz. Ad sonradan
netleşirse klasör **yeniden adlandırılmaz** (yarış ve yarım dosya riski).

**Aynı ada sahip iki torrent birleşmez.** Klasör adı çakışırsa `"<ad> (2)"`, `(3)` …
(`unique_path` ruhu). Birleştirme, "dosyalarıyla sil" ile diğerinin verisini silme
riski taşır. `overwrite: true` bu yolda kullanılmaz.

**Ekleme modalı.** "İncele" → modal: kalite listesi, dosya adı, **hedef klasör**
(varsayılan: ayarlardaki klasör), torrent ise **dosya seçimi** tablosu. "Ekle" bu
modalda; yapıştır + Enter hızlı yolu modalı atlar.

Modal **v0.9'da erişilebilir** olur (v1.0'ı beklemez): `role="dialog"`, `aria-modal`,
odak tuzağı, `Esc` ile kapanır, kapanınca odak açan öğeye döner.

**Ekleme çubuğu.** Türkçe etiketli "Nereye" düğmesi: son kullanılan klasörü gösterir,
tıklayınca seçtirir. Seçim o oturum için hatırlanır (`localStorage`), varsayılanı
değiştirmez.

**Detay paneli v1.0'a taşındı.** v0.9 mevcut listeyi ve mevcut torrent dosya
sayfasını (`#files-sheet`) korur; panel v1.0'da onun yerini alır (aşağıya bak).

## v1.0.0 — görünüm ve modülerlik

**Bileşen ayrımı** (davranış değişmez, `main.ts` → `src/ui/`):

| Modül | Sorumluluk | Kaynak satır |
|---|---|---|
| `ui/list.ts` | satır çizimi, sanal pencere, toplu seçim | 445–760 |
| `ui/add-bar.ts` | ekleme çubuğu, toplu içe aktarma | 761–894 |
| `ui/inspect.ts` | modal (kalite/ad/klasör/dosya) | 895–1378 |
| `ui/toolbar.ts` | arama, sıralama, filtreler | 1379–1448 |
| `ui/settings.ts` | ayarlar + yt-dlp + yedekleme | 1449–1963 |
| `ui/detail.ts` | yeni sağ panel — **eski `#files-sheet`'in yerini alır** (tek yol) | yeni |
| `ui/theme.ts` | tema değişkenleri (yalnız CSS ölçekleri) | yeni |

**Görsel kimlik.** Koyu tema korunur; üç değişiklik:
- **Tipografi**: sistem UI yığını yerine tek bir değişken aile (Inter/system fallback),
  ölçek 12/13/15/20/28.
- **Renk**: tek vurgu (cyan) korunur ama nötr tonlar mavi-grid'ten nötr gri'ye kayar;
  durum renkleri (yeşil/amber/kırmızı) erişilebilir kontrasta çekilir (WCAG AA).
- **Hareket**: 120–180 ms geçişler, `prefers-reduced-motion` desteklenir.

**Erişilebilirlik.** Her etkileşim öğesi `tabindex`/klavye; modal odak tuzağı (focus
trap) ve `Esc`; panel açılınca odak panelde; `aria-selected` filtrelerde; canlı bölge
(`aria-live`) ilerleme duyuruları.

## Dokunulacak yerler

| Yol | Değişiklik |
|---|---|
| `src-tauri/src/torrent.rs` | `output_folder` kayıttan gelir; çakışmada `(2)` eki |
| `src-tauri/src/manager.rs` | torrent kaydı oluşturulurken alt klasör hesaplanır |
| `src-tauri/src/util.rs` | `safe_component`: `sanitize_filename` + `..`/sürücü öneki/UNC reddi |
| `src-tauri/src/extract.rs` | `.torrent` için yerel bencode `info.name` çözümü (URL + dosya) |
| `src/ui/*.ts` | yeni modüller (v1.0) |
| `src/main.ts` | modülleri bağlayan ince kabuk |
| `src/styles.css` + `src/sheet.css` | yeni tema ölçekleri |
| `index.html` | modal + detay paneli işaretlemesi |
| `webapp/*` | yalnız tema uyumu (düzen aynı) |
| `tools/ui-harness/run.mjs` | yeni akış senaryoları |
| `docs/API.md` | torrent `dir` davranışı notu |

## Güvenlik

- `safe_component` testsiz kabul edilmez: `..`, `..\\`, `\`, `C:`, `\\\\server`, kontrol
  karakterleri, 255+ bayt. Tek bileşen üretir (ayırıcı içermez).
- Torrent adı boşsa (`info.name` yok) klasör adı kayıt `id`'si olur.
- Modal/panel `innerHTML` yalnız sabit şablon; dış veri `textContent` (mevcut kural).

## Doğrulama

0. **Yükseltme güvenliği**: eski (düz klasörlü) yarım torrent kaydı ile açılış →
   `item.dir` değişmediği için aynı klasörde devam eder; yeni indirme başlamaz.

1. **Birim**: `safe_component` (yol kaçışı vakaları) + alt klasör/çakışma hesabı + bencode
   ad çözümü (Rust).
2. **Harness**: modal açılır/kapanır (`Esc` + odak tuzağı + odak geri dönüşü), klasör
   seçimi API'ye gider (`window.__hydraDialog.open` stub'ı zaten var,
   `tools/ui-harness/run.mjs:174-180`), detay paneli (v1.0) açılır, 300 kayıtta DOM sınırı.
3. **Canlı**: gerçek torrent → `Downloads/<ad>/` altında dosyalar; eski kayıtların
   `filePath`'i değişmedi; aynı adlı ikinci torrent `(2)` klasörüne gitti.
4. Kapılar: tam set + `ui-harness` + `web-ui-check`.
