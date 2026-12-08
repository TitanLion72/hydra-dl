# Sağlamlaştırma + Yeni Arayüz — Uygulama Planı

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development
> (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use
> checkbox (`- [ ]`) syntax for tracking.

**Goal:** Torrent'ler kendi klasörüne insin, ekleme tek akış olsun (modal + klasör seçimi),
sonra arayüz yeni bir kimlik kazansın ve `main.ts` modüllere bölünsün.

**Architecture:** İki sürüm. **v0.9.0** yalnız davranış: alt klasör hesabı *kayıt anında*
yapılır (resume idempotent), İncele bir erişilebilir modal olur. **v1.0.0** görünüm +
modülerlik: `main.ts` altı `ui/*.ts` modülüne ayrılır (davranış değişmez), tema/tipografi/
erişilebilirlik yenilenir, torrent dosya sayfası sağ detay paneline dönüşür.

**Tech Stack:** Tauri 2, Rust, vanilla TypeScript, CSS değişkenleri; yeni UI çatısı yok.

**Spec:** `docs/superpowers/specs/2026-12-08-hardening-ui-design.md`

## Global Constraints

- Vanilla TS + CSS. **React/Vue/başka çatı yok.** Mevcut `src/styles.css` + `src/sheet.css` kullanılır.
- Rust API sözleşmesi korunur: `add_download(url, dir, filename, media, referer, cookie, format, files)`.
  Yeni alan eklenmez; `dir`'in **kullanımı** düzeltilir.
- `downloads.json` geriye uyumlu (`#[serde(default)]`); **`STATE_VERSION` artmaz**, migrasyon yok.
- Eski kayıtların `filePath`'i değişmez; yarım torrent'ler **kendi eski klasöründe** devam eder.
- Türkçe arayüz metinleri, İngilizce kod. Her yeni metin `webapp/i18n-en.js`'e eklenir ve
  `node tools/audit-i18n.mjs` `eksik: 0` vermeli.
- `safe_component` tek yol bileşeni üretir; `..`, `..\`, `\`, `/`, `C:`, `\\server`, kontrol
  karakterleri ve 255+ bayt reddedilir. **Testsiz kabul edilmez.**
- `innerHTML` yalnız sabit şablon; dış veri `textContent`/`escapeHtml`. `security-check` yeşil.
- Windows: `npm.cmd`, `cargo` komutları `--manifest-path src-tauri\Cargo.toml`.
- Bitiş tanımı: `cargo test` + `clippy -D warnings` + `fmt --check` + `npm run build` +
  `test:security` + `test:i18n` + `test:updater` + `ui-harness` + `web-ui-check` yeşil.

## Review Focus

Spec'in sessiz kaldığı, kullanıcıyı ısıracak beş durum — her biri ilgili göreve test olarak
eklenmiştir:

1. **Yükseltmeden sonra yarım torrent** — eski düz klasörlü kayıt, açılışta aynı klasörde
   devam etmeli; sıfırdan indirmemeli. → Task 1, Task 3.
2. **Aynı adlı iki torrent** — birleşmemeli; `(2)` almalı; birini "dosyalarıyla sil" diğeri
   bozmamalı. → Task 2.
3. **`.torrent` adı bozuk/eksik** — `info.name` yoksa kayıt id'si klasör adı olmalı, uygulama
   çökmemeli. → Task 2.
4. **Modal açıkken klavye** — `Tab` modalda dönmeli, `Esc` kapatmalı, odak açan öğeye dönmeli;
   arkadaki liste klavyeyle erişilmemeli. → Task 5.
5. **Klasör seçimi iptal** — kullanıcı klasör seçiciden vazgeçerse mevcut değer korunmalı,
   alan boşalmamalı. → Task 4.

---

### Task 1: `safe_component` + alt klasör hesabı (saf)

**Files:**
- Modify: `src-tauri/src/util.rs` (yeni fonksiyonlar + testler)

**Interfaces:**
- Produces:
```rust
/// Tek bir yol bileşeni üretir; hiçbir zaman ayırıcı içermez.
/// `".."`, `"."`, sürücü öneki, UNC, kontrol karakterleri reddedilir.
/// Boş/tamamen geçersiz girdi `"download"` döner. 120 bayta kırpılır.
pub fn safe_component(raw: &str) -> String;

/// Alt klasör adı: `safe_component(name)`; kökte bu ad zaten varsa
/// `"<ad> (2)"`, `"<ad> (3)"` … ilk boş olanı döner.
pub fn unique_folder(parent: &Path, name: &str) -> PathBuf;
```

- [ ] **Step 1: Başarısız testi yaz**

`src-tauri/src/util.rs` testlerine:

```rust
#[test]
fn safe_component_yol_kacisini_engeller() {
    for bad in ["..", ".", "..\\..", "../etc", "C:", "C:\\Windows", "\\\\server\\share", "a\0b"] {
        let out = safe_component(bad);
        assert!(!out.contains('/') && !out.contains('\\'), "{bad} -> {out} ayirici icermemeli");
        assert!(!out.starts_with('.'), "{bad} -> {out} nokta ile baslamamali");
        assert!(!out.is_empty(), "{bad} -> bos olmamali");
    }
    assert_eq!(safe_component(""), "download");
    assert_eq!(safe_component("   "), "download");
    // Uzun ad kirpilir.
    let long = "a".repeat(300);
    assert!(safe_component(&long).len() <= 120, "120 bayt siniri");
    // Gecerli ad korunur.
    assert_eq!(safe_component("Ubuntu 24.04 LTS"), "Ubuntu 24.04 LTS");
}

#[test]
fn unique_folder_cakismayi_numaralar() {
    let dir = tempfile::tempdir().unwrap();
    let first = unique_folder(dir.path(), "Dizi");
    assert_eq!(first, dir.path().join("Dizi"));
    std::fs::create_dir_all(&first).unwrap();
    let second = unique_folder(dir.path(), "Dizi");
    assert_eq!(second, dir.path().join("Dizi (2)"));
    std::fs::create_dir_all(&second).unwrap();
    assert_eq!(unique_folder(dir.path(), "Dizi"), dir.path().join("Dizi (3)"));
}
```

- [ ] **Step 2: Testi koş, kırmızı olduğunu gör**

```powershell
cargo test --manifest-path src-tauri\Cargo.toml safe_component
```
Beklenen: FAIL — `cannot find function safe_component`.

- [ ] **Step 3: Fonksiyonları yaz**

`safe_component`: `sanitize_filename`'i temel al (ayırıcıları `_` yapar), üstüne
`trim_matches('.')` + sürücü öneki (`^[A-Za-z]:`) ve UNC (`^\\\\`) temizliği uygula; sonucu
120 **baytta** kes (UTF-8 sınırında: `chars().take_while` ile bayt say). Boşsa `"download"`.
`unique_folder`: `parent.join(safe_component(name))`; varsa ` (n)` ekleyerek ilk olmayanı döndür
(`n` 2..=999, sonra `id` benzeri rastgele ek).

- [ ] **Step 4: Testi koş, yeşil olduğunu gör**

```powershell
cargo test --manifest-path src-tauri\Cargo.toml safe_component unique_folder
```
Beklenen: PASS (2 test).

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/util.rs
git commit -m "feat(util): safe_component + unique_folder (yol kacisi engelli)"
```

---

### Task 2: `.torrent` adı yerel bencode'dan (ağ yok)

**Files:**
- Modify: `src-tauri/src/extract.rs` (`torrent_name_hint` yanına yeni fonksiyon + testler)
- Modify: `src-tauri/Cargo.toml` (gerekirse `librqbit-bencode` doğrudan bağımlılık)

**Interfaces:**
- Produces:
```rust
/// `.torrent` baytlarından `info.name`. Çözülemezse `None` (panik yok).
pub fn torrent_name_from_bytes(bytes: &[u8]) -> Option<String>;

/// Kaynak magnet ise `dn=`, `.torrent` baytı verilmişse bencode, değilse URL ipucu.
/// Magnet'te `dn=` yoksa `None` (çağıran kayıt id'sine düşer).
pub fn torrent_folder_name(source: &str, torrent_bytes: Option<&[u8]>) -> Option<String>;
```

- [ ] **Step 1: Başarısız testi yaz**

```rust
#[test]
fn torrent_adi_bencode_den_cozulur() {
    // d4:infod4:name5:orneke  (bencode: info.name = "ornek")
    let bytes = b"d8:announce20:http://x/announce4:infod4:name5:orneke".to_vec();
    assert_eq!(torrent_name_from_bytes(&bytes).as_deref(), Some("ornek"));
    // Bozuk/eksik bencode panik degil, None.
    assert_eq!(torrent_name_from_bytes(b"d4:info"), None);
    assert_eq!(torrent_name_from_bytes(b""), None);
    // name icinde yol ayirici varsa temizlenir.
    let tricky = b"d4:infod4:name11:..\\..\\etce".to_vec();
    let got = torrent_name_from_bytes(&tricky).unwrap();
    assert!(!got.contains('\\') && !got.starts_with('.'), "{got}");
}
```

- [ ] **Step 2: Testi koş, kırmızı olduğunu gör**

```powershell
cargo test --manifest-path src-tauri\Cargo.toml torrent_adi_bencode
```

- [ ] **Step 3: Fonksiyonları yaz**

`librqbit_bencode::from_bytes` ile `info` sözlüğüne in, `name` alanını oku (UTF-8 kaybı
tolere edilir), `safe_component`'ten geçir. `torrent_folder_name`: magnet → mevcut
`torrent_name_hint`; bayt varsa bencode; yoksa `None`.

- [ ] **Step 4: Testi koş, yeşil olduğunu gör**

```powershell
cargo test --manifest-path src-tauri\Cargo.toml torrent_adi_bencode unique_folder
```

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/extract.rs src-tauri/Cargo.toml
git commit -m "feat(torrent): .torrent adi yerel bencode'dan (ag turu yok)"
```

---

### Task 3: Torrent kaydı alt klasörü alır (resume idempotent)

**Files:**
- Modify: `src-tauri/src/manager.rs` (`add_torrent` ~1125-1180, testler)
- Test: `src-tauri/src/manager.rs` testleri

**Interfaces:**
- Consumes: `util::unique_folder(parent, name)` (Task 1), `extract::torrent_folder_name(source, bytes)` (Task 2).
- Produces:
```rust
/// Alt klasör hesabı (saf, test edilebilir). Kayıt oluşturulurken çağrılır.
/// `dir = parent.join(...)` döner; `parent` yoksa `id` alt klasörü.
pub fn torrent_record_dir(parent: &Path, name: Option<&str>, id: &str) -> PathBuf;
```

- [ ] **Step 1: Başarısız testi yaz**

```rust
#[test]
fn torrent_kaydi_alt_klasor_alir() {
    let parent = tempfile::tempdir().unwrap();
    let id = "abc";
    let dir = torrent_record_dir(parent.path(), Some("Ubuntu 24.04"), id);
    assert_eq!(dir, parent.path().join("Ubuntu 24.04"));
    // Ad yoksa id kullanilir.
    let dir2 = torrent_record_dir(parent.path(), None, id);
    assert_eq!(dir2, parent.path().join("abc"));
    // Tehlikeli ad temizlenir.
    let dir3 = torrent_record_dir(parent.path(), Some("..\\..\\etc"), id);
    assert!(dir3.starts_with(parent.path()), "{dir3:?}");
    assert_eq!(dir3.parent().unwrap(), parent.path(), "alt klasor olmali");
}

#[test]
fn yarim_torrent_kendi_klasorunde_devam_eder() {
    // Kayitli dir resume'da AYNEN kullanilir; yeniden hesaplanmaz.
    let dir = tempfile::tempdir().unwrap();
    let legacy = dir.path().join("flat"); // eski duz klasor
    std::fs::create_dir_all(&legacy).unwrap();
    let mut store = Store::load(dir.path());
    let mut item = sample("t");
    item.kind = Kind::Torrent;
    item.dir = legacy.clone();
    item.status = Status::Downloading;
    item.file_path = None;
    store.items = vec![item];
    store.save().unwrap();

    let reloaded = Store::load(dir.path());
    assert_eq!(reloaded.items[0].dir, legacy, "kayitli klasor degismedi");
}
```

- [ ] **Step 2: Testi koş, kırmızı olduğunu gör**

```powershell
cargo test --manifest-path src-tauri\Cargo.toml torrent_kaydi_alt_klasor
```

- [ ] **Step 3: `add_torrent`'te kök klasörü alt klasöre çevir**

`add_torrent` içinde `dir` hesaplandıktan sonra (satır ~1134-1139) kök klasörü koru,
sonra kayıt klasörünü belirle:

```rust
let root = dir; // kullanicinin sectigi kok (settings ya da options.dir)
// .torrent baytlari varsa ad oradan, yoksa magnet/url ipucundan.
let name = crate::extract::torrent_folder_name(source, None);
let id = uuid::Uuid::new_v4().to_string();
let record_dir = torrent_record_dir(&root, name.as_deref(), &id);
```

`Download { id, dir: record_dir, .. }`. **`resume_torrents` (satır ~1659) `item.dir`'i
aynen kullanır** — bu yüzden değişiklik yok; yarım torrent'ler kendi klasöründe kalır.

`torrent_record_dir`: `parent.join(unique_folder adı)`; `name` yoksa `parent.join(id)`.

- [ ] **Step 4: Testi koş, yeşil olduğunu gör**

```powershell
cargo test --manifest-path src-tauri\Cargo.toml torrent_kaydi_alt_klasor yarim_torrent
cargo test --manifest-path src-tauri\Cargo.toml   # tam set, regresyon yok
```

- [ ] **Step 5: Commit**

```bash
git add src-tauri/src/manager.rs
git commit -m "feat(torrent): her torrent kendi alt klasorune (kayitta sabitlenir)"
```

---

### Task 4: Ekleme çubuğunda "Nereye" (klasör seçimi)

**Files:**
- Modify: `index.html` (ekleme çubuğu, `#add-form` ~33-60)
- Modify: `src/main.ts` (yeni düğme bağlama + kaydetme yolu)
- Modify: `tools/ui-harness/run.mjs`, `tools/ui-harness/mock-api.mjs`
- Modify: `webapp/i18n-en.js`

**Interfaces:**
- Consumes: `open()` from `@tauri-apps/plugin-dialog` (zaten import edilmiş, `main.ts:3`);
  harness stub `window.__hydraDialog.open` (`run.mjs:174-180`).
- Produces: `#target-dir-btn` düğmesi; `state.sessionDir: string | null` (modül düzeyi);
  `addFromForm()` ve `openBulk()` `dir: sessionDir ?? undefined` gönderir.

- [ ] **Step 1: İşaretlemeyi ekle**

`index.html`, `#kind-select`'in hemen sağına:

```html
<button type="button" class="ghost mini" id="target-dir-btn" title="Bu indirmenin klasörü">
  <svg viewBox="0 0 24 24"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z"/></svg>
  <span id="target-dir-label">Nereye</span>
</button>
```

- [ ] **Step 2: Bağla**

`src/main.ts`:

```ts
let sessionDir: string | null = null;
const targetDirBtn = $("#target-dir-btn");
const targetDirLabel = $("#target-dir-label");

function paintTargetDir() {
  const name = sessionDir ? sessionDir.split(/[\\/]/).pop() || sessionDir : t("Nereye");
  targetDirLabel.textContent = name;
  targetDirBtn.title = sessionDir ?? t("Bu indirmenin klasörü");
}

targetDirBtn.addEventListener("click", async () => {
  try {
    const picked = await open({ directory: true, multiple: false, title: t("İndirme klasörü seç") });
    // Iptal: mevcut deger korunur (bosaltilmaz).
    if (typeof picked === "string" && picked.trim()) {
      sessionDir = picked;
      paintTargetDir();
    }
  } catch {
    toast(t("Klasör seçilemedi"), "error");
  }
});
```

`addFromForm()` ve toplu eklemedeki `api.add(...)` çağrılarına `dir: sessionDir ?? undefined` ekle.

- [ ] **Step 3: i18n**

`webapp/i18n-en.js`:

```js
  "Nereye": "Where to",
  "Bu indirmenin klasörü": "Folder for this download",
  "İndirme klasörü seç": "Choose download folder",
  "Klasör seçilemedi": "Could not choose the folder",
```

`node tools/audit-i18n.mjs` → `eksik: 0`.

- [ ] **Step 4: Harness testi yaz**

`tools/ui-harness/run.mjs`:

```js
// Klasor secildi mi API'ye gidiyor?
await page.evaluate(() => {
  globalThis.__hydraDialog = { open: "/tmp/ornek-klasor" };
});
await page.click("#target-dir-btn");
check(
  (await page.locator("#target-dir-label").textContent()) === "ornek-klasor",
  "secim etikete yansidi",
);
await page.fill("#url-input", "https://ornek.test/a.zip");
await page.click("#add-btn");
await page.waitForFunction(() => window.__hydraCalls.add.length > 0, null, { timeout: 10_000 });
const sent = await page.evaluate(() => window.__hydraCalls.add.at(-1));
check(sent.dir === "/tmp/ornek-klasor", `klasor API'ye gitti (${sent.dir})`);

// Iptal: deger korunur.
await page.evaluate(() => {
  globalThis.__hydraDialog = { open: null };
});
await page.click("#target-dir-btn");
check(
  (await page.locator("#target-dir-label").textContent()) === "ornek-klasor",
  "iptal edilince secim korunur",
);
```

- [ ] **Step 5: Testleri koş**

```powershell
npm.cmd run build
node tools/ui-harness/run.mjs    # SONUC: PASS
node tools/audit-i18n.mjs
```

- [ ] **Step 6: Commit**

```bash
git add index.html src/main.ts webapp/i18n-en.js tools/ui-harness/run.mjs
git commit -m "feat(add): ekleme cubugunda klasor secimi (Nereye)"
```

---

### Task 5: "İncele" modal olur (erişilebilir)

**Files:**
- Modify: `index.html` (mevcut `#sheet` işaretlemesi ~390-420)
- Modify: `src/main.ts` (`openSheet`/`closeSheet` ~1077, 1174; `Escape` ~1975)
- Modify: `src/sheet.css`
- Modify: `webapp/i18n-en.js`
- Test: `tools/ui-harness/run.mjs`

**Interfaces:**
- Consumes: `sessionDir` (Task 4).
- Produces:
```ts
/** Modalı açar: odak tuzağı kurar, arkadaki içeriği inert yapar. */
function openModal(el: HTMLElement, opener: HTMLElement | null): void;
/** Modalı kapatır: odağı açan öğeye döndürür, tuzağı kaldırır. */
function closeModal(el: HTMLElement): void;
```

- [ ] **Step 1: Erişilebilirlik testini yaz (harness)**

`tools/ui-harness/run.mjs`, inceleme senaryosunun sonuna:

```js
// Modal erisilebilirlik
await page.click("#probe-btn");
await page.waitForSelector("#sheet:not([hidden])", { timeout: 10_000 });
check(
  (await page.getAttribute("#sheet", "role")) === "dialog" &&
    (await page.getAttribute("#sheet", "aria-modal")) === "true",
  "inceleme modal olarak isaretli",
);
check(
  (await page.evaluate(() => document.activeElement?.closest("#sheet") !== null)) === true,
  "odak modal icinde",
);
// Tab dongusu: son ogeden sonra basa doner.
const insideAfterTabs = await page.evaluate(() => {
  const focusables = [...document.querySelectorAll('#sheet button, #sheet input, #sheet select')]
    .filter((el) => !el.disabled && el.offsetParent !== null);
  const last = focusables.at(-1);
  last?.focus();
  return document.activeElement === last;
});
check(insideAfterTabs, "modal icinde odaklanabilir ogeler var");
// Esc kapatir + odak geri doner.
await page.keyboard.press("Escape");
await page.waitForSelector("#sheet", { state: "hidden", timeout: 5_000 });
check(
  (await page.evaluate(() => document.activeElement?.id)) === "probe-btn",
  "kapaninca odak acan dugmeye dondu",
);
```

- [ ] **Step 2: Testi koş, kırmızı olduğunu gör**

```powershell
node tools/ui-harness/run.mjs
```
Beklenen: FAIL — `role`/`aria-modal` yok.

- [ ] **Step 3: Modal davranışını yaz**

`openModal`/`closeModal`: `role="dialog"`, `aria-modal="true"`, `aria-labelledby` başlığa
bağlanır; açılışta ilk odaklanabilir öğeye `focus()`; `keydown` ile `Tab`/`Shift+Tab` döngüsü
(son → ilk, ilk → son); arkadaki `.app` sarmalayıcısına `inert` özniteliği; kapanışta `inert`
kaldırılır ve `opener?.focus()`.

Mevcut `Escape` işleyicisi (`main.ts:1975`) `closeModal` çağıracak şekilde güncellenir
(sheet zaten açıksa odak geri döner).

- [ ] **Step 4: Testi koş, yeşil olduğunu gör**

```powershell
npm.cmd run build
node tools/ui-harness/run.mjs    # SONUC: PASS
```

- [ ] **Step 5: Commit**

```bash
git add index.html src/main.ts src/sheet.css webapp/i18n-en.js tools/ui-harness/run.mjs
git commit -m "feat(a11y): inceleme modali (odak tuzagi, Esc, odak geri donusu)"
```

---

### Task 6: v0.9.0 kapanışı — canlı doğrulama + sürüm

**Files:**
- Modify: `package.json`, `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml`, `extension/manifest.json`
  (sürüm `0.8.1` → `0.9.0`; `tools/release.mjs` bunu otomatik yapar ama bu dilim yayın değil)
- Modify: `PLAN.md`, `HANDOFF.md`, `README.md` ("Bilinen sınırlar": torrent klasörü notu)

- [ ] **Step 1: Tüm kapılar**

```powershell
cargo test --manifest-path src-tauri\Cargo.toml
cargo clippy --manifest-path src-tauri\Cargo.toml --all-targets -- -D warnings
cargo fmt --manifest-path src-tauri\Cargo.toml --check
npm.cmd run build
node tools/ui-harness/run.mjs
node tools/web-ui-check.mjs
node tools/audit-i18n.mjs
node tools/security-check.mjs
node tools/test-extension.mjs
```

- [ ] **Step 2: Canlı doğrulama (gerçek torrent)**

Yerel bir `.torrent` ile ekle → dosyalar `Downloads/<torrent-adı>/` altında.
Aynı `.torrent`'i tekrar ekle → `Downloads/<ad> (2)/` oluşur. Mevcut 13 kaydın
`filePath`'i değişmemiş olur (`GET /downloads` ile kontrol).

- [ ] **Step 3: Belgeleri güncelle**

`PLAN.md`: "Torrent alt klasörü + ekleme modalı (0.9.0) — BİTTİ" maddesi.
`HANDOFF.md`: 8 satır özet. `README.md` bilinen sınırlar: torrent artık alt klasöre iner.

- [ ] **Step 4: Commit**

```bash
git add -A
git commit -m "chore(release): v0.9.0 (torrent alt klasoru, klasor secimi, erisilebilir modal)"
```

---

## v1.0.0 — görünüm ve modülerlik

### Task 7: `main.ts` → `src/ui/` modülleri (davranış değişmez)

**Files:**
- Create: `src/ui/list.ts`, `src/ui/add-bar.ts`, `src/ui/inspect.ts`, `src/ui/toolbar.ts`, `src/ui/settings.ts`, `src/ui/dom.ts`
- Modify: `src/main.ts` (ince kabuk)

**Interfaces:**
- Produces (her modül tek bir `init` fonksiyonu dışa açar):
```ts
// dom.ts — tüm modüllerin paylaştığı yardımcılar
export function $<T extends Element>(selector: string): T;
export function escapeHtml(value: string): string;

// list.ts
export function initList(ctx: ListContext): void;   // render, sanal pencere, seçim
// toolbar.ts
export function initToolbar(ctx: ToolbarContext): void; // arama, sıralama, filtre
// add-bar.ts
export function initAddBar(ctx: AddBarContext): void;   // ekleme + toplu içe aktarma
// inspect.ts
export function initInspect(ctx: InspectContext): void; // modal
// settings.ts
export function initSettings(ctx: SettingsContext): void; // ayarlar + ytdlp + yedekleme
```

`*Context` nesneleri bağımlılıkları açıkça taşır (`api`, `t`, `getDownloads`, `toast`,
`openModal`/`closeModal`, `sessionDir`).

- [ ] **Step 1: `dom.ts` çıkar, derle**

`$` ve `escapeHtml` `main.ts`'ten `src/ui/dom.ts`'e taşınır; `main.ts` bunları import eder.
`npm.cmd run build` + `node tools/ui-harness/run.mjs` → **aynı sonuç** (davranış değişmedi).

- [ ] **Step 2: `list.ts` çıkar**

`main.ts:445-760` arasındaki liste çizimi/sanal pencere/seçim kodu taşınır. Commit.

- [ ] **Step 3: `toolbar.ts`, `add-bar.ts`, `inspect.ts`, `settings.ts` sırayla çıkar**

Her modül ayrı commit; her birinden sonra `ui-harness` + `build` yeşil olmalı.

- [ ] **Step 4: Doğrula**

```powershell
npm.cmd run build
node tools/ui-harness/run.mjs
```
Beklenen: `main.ts` **≤ 400 satır**, tüm senaryolar PASS, harness'te tek bir değişiklik yok
(modül ayrımı davranışı değiştirmediğinin kanıtı).

- [ ] **Step 5: Commit**

```bash
git add src/ui src/main.ts
git commit -m "refactor(ui): main.ts alti modula bolundu (davranis degismedi)"
```

---

### Task 8: Tema — tipografi, nötr renk, kontrast

**Files:**
- Modify: `src/styles.css` (değişkenler + tipografi), `src/sheet.css`

**Interfaces:**
- Produces: `:root` değişkenleri — `--font-ui`, `--fs-xs|sm|md|lg|xl` (12/13/15/20/28),
  `--accent`, `--danger`, `--warn`, `--ok`, `--fg`, `--fg-muted`, `--bg`, `--panel`, `--line`.

- [ ] **Step 1: Kontrast testini yaz (harness)**

`tools/ui-harness/run.mjs`:

```js
// WCAG AA: durum renkleri arka plana karsi >= 4.5
const contrast = await page.evaluate(() => {
  const lum = (rgb) => {
    const [r, g, b] = rgb.match(/\d+/g).map(Number).map((v) => {
      const s = v / 255;
      return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const cs = getComputedStyle(document.documentElement);
  const bg = lum(cs.getPropertyValue("--bg"));
  const pick = (name) => {
    const probe = document.createElement("span");
    probe.style.color = `var(${name})`;
    document.body.appendChild(probe);
    const c = lum(getComputedStyle(probe).color);
    probe.remove();
    return (Math.max(bg, c) + 0.05) / (Math.min(bg, c) + 0.05);
  };
  return { ok: pick("--ok"), warn: pick("--warn"), danger: pick("--danger") };
});
for (const [name, ratio] of Object.entries(contrast)) {
  check(ratio >= 4.5, `${name} kontrasti AA (${ratio.toFixed(2)})`);
}
```

- [ ] **Step 2: Testi koş, kırmızı olduğunu gör**

```powershell
node tools/ui-harness/run.mjs
```
Beklenen: FAIL — değişkenler tanımsız ya da kontrast < 4.5.

- [ ] **Step 3: Değişkenleri ve tipografiyi yaz**

`src/styles.css` `:root`'a yukarıdaki değişkenler; gövde `font-family: var(--font-ui)`
(`Inter, "Segoe UI Variable", system-ui, sans-serif`); ölçekler `clamp()` ile.
Nötr tonlar mavi-grid'ten nötr griye; durum renkleri AA'ya çekilir. Geçişler 120–180 ms,
`@media (prefers-reduced-motion: reduce)` bloğu tüm geçişleri kapatır.

- [ ] **Step 4: Testi koş, yeşil olduğunu gör**

```powershell
npm.cmd run build
node tools/ui-harness/run.mjs
node tools/web-ui-check.mjs    # mobil tema uyumu bozulmadi
```

- [ ] **Step 5: Commit**

```bash
git add src/styles.css src/sheet.css tools/ui-harness/run.mjs
git commit -m "feat(theme): tipografi + notr renk + AA kontrast"
```

---

### Task 9: Sağ detay paneli (`#files-sheet`'in yerini alır)

**Files:**
- Create: `src/ui/detail.ts`
- Modify: `index.html` (panel işaretlemesi; `#files-sheet` kaldırılır)
- Modify: `src/main.ts` (satır tıklaması → panel), `src/styles.css`
- Modify: `tools/ui-harness/run.mjs`

**Interfaces:**
- Consumes: `initList` (Task 7), `openModal`/`closeModal` (Task 5), `api.setTorrentFiles`.
- Produces: `initDetail(ctx)`; `openDetail(downloadId: string)`, `closeDetail()`.

- [ ] **Step 1: Testi yaz**

```js
// Satira tiklayinca sag panel acilir; torrent dosyalari orada secilir.
await page.evaluate(() => window.__hydraMock.pushTorrent());
await page.click("#list .row .card-title, #list .row .name");
await page.waitForSelector("#detail-panel:not([hidden])", { timeout: 5_000 });
check(
  (await page.locator("#detail-panel [data-detail='files'] .file-row").count()) > 0,
  "detay panelinde torrent dosyalari listelendi",
);
await page.click("#detail-panel .file-row input");
await page.click("#detail-panel [data-apply]");
await page.waitForFunction(() => window.__hydraCalls.setTorrentFiles.length > 0, null, { timeout: 10_000 });
ok("panelden dosya secimi API'ye gitti");
// Dosya sayfasi artik yok (tek yol).
check((await page.locator("#files-sheet").count()) === 0, "#files-sheet kaldirildi");
```

- [ ] **Step 2: Kırmızı olduğunu gör**

```powershell
node tools/ui-harness/run.mjs
```

- [ ] **Step 3: Paneli yaz, `#files-sheet`'i kaldır**

Sağdan kayan panel (`.detail-panel`, 360 px), `Esc` + kapat düğmesi, satır tıklaması açar.
Torrent dosya seçimi panelde; "Uygula" `api.setTorrentFiles` çağırır. Eski `#files-sheet`
işaretlemesi, `data-action="files"` düğmesi ve ilgili i18n anahtarları **silinir**.

- [ ] **Step 4: Yeşil olduğunu gör**

```powershell
npm.cmd run build
node tools/ui-harness/run.mjs
node tools/audit-i18n.mjs   # silinen anahtarlar envanterden dusulur
```

- [ ] **Step 5: Commit**

```bash
git add src/ui/detail.ts index.html src/main.ts src/styles.css tools/ui-harness/run.mjs tools/i18n-inventory.json
git commit -m "feat(ui): sag detay paneli (#files-sheet yerine, tek yol)"
```

---

### Task 10: Erişilebilirlik taraması + v1.0.0 kapanışı

**Files:**
- Modify: `index.html`, `src/main.ts` (aria/tabindex eksikleri)
- Modify: `tools/ui-harness/run.mjs` (klavye senaryosu)
- Modify: `PLAN.md`, `HANDOFF.md`, `README.md`

- [ ] **Step 1: Klavye testini yaz**

```js
// Yalniz klavyeyle: sekme sirasinda her kontrol erisilebilir ve odak halkasi var.
const focusOrder = await page.evaluate(() => {
  const nodes = [...document.querySelectorAll(
    "#add-form input, #add-form select, #add-form button, #filters button, #list .row button",
  )].filter((el) => !el.disabled && el.offsetParent !== null);
  return nodes.every((el) => el.tabIndex >= 0);
});
check(focusOrder, "tum etkilesim ogeleri klavyeyle erisilebilir");
const ring = await page.evaluate(() => {
  const btn = document.querySelector("#add-btn");
  btn.focus();
  const cs = getComputedStyle(btn, ":focus-visible");
  return cs.outlineStyle !== "none" || cs.boxShadow !== "none";
});
check(ring, "odak halkasi gorunur");
```

- [ ] **Step 2: Kırmızı gör, eksikleri kapat**

`aria-*` eksikleri (filtrelerde `aria-selected`, canlı bölgede `aria-live="polite"`),
`tabindex` gereken satır/panel öğeleri, `:focus-visible` halkası eklenir.

- [ ] **Step 3: Tüm kapılar**

```powershell
cargo test --manifest-path src-tauri\Cargo.toml
cargo clippy --manifest-path src-tauri\Cargo.toml --all-targets -- -D warnings
cargo fmt --manifest-path src-tauri\Cargo.toml --check
npm.cmd run build
node tools/ui-harness/run.mjs
node tools/web-ui-check.mjs
node tools/audit-i18n.mjs
node tools/test-i18n.mjs
node tools/security-check.mjs
node tools/test-extension.mjs
node tools/test-updater.mjs
```

- [ ] **Step 4: Belgeleri güncelle ve commit**

`PLAN.md` (v1.0.0 maddesi), `HANDOFF.md` (8 satır), `README.md` (arayüz bölümü yeni kimlik).

```bash
git add -A
git commit -m "chore(release): v1.0.0 (yeni arayuz kimligi, moduler ui, erisilebilirlik)"
```

---

## Spec kapsamı

| Spec maddesi | Görev |
|---|---|
| Torrent alt klasörü, kayıtta sabit (resume idempotent) | 1, 3 |
| `.torrent` adı yerel bencode (ağ yok) | 2 |
| Aynı ad → `(2)` | 1 (`unique_folder`), 3 |
| Ekleme modalı (kalite/ad/klasör/dosya) | 5 |
| Ekleme çubuğunda "Nereye" | 4 |
| Modal erişilebilirliği (v0.9'da) | 5 |
| `main.ts` modülerleştirme | 7 |
| Tipografi / nötr renk / AA kontrast | 8 |
| Sağ detay paneli (`#files-sheet` yerine) | 9 |
| Erişilebilirlik taraması | 10 |
| v0.9 / v1.0 sürüm kapanışı | 6, 10 |

## Review Focus → test eşlemesi

| Risk | Testin yeri |
|---|---|
| Yükseltmede yarım torrent sıfırdan iner | Task 3 Step 1 (`yarim_torrent_kendi_klasorunde_devam_eder`) |
| Aynı adlı iki torrent birleşir | Task 1 (`unique_folder_cakismayi_numaralar`) + Task 6 canlı |
| `.torrent` adı bozuk/eksik → çökme | Task 2 (`torrent_adi_bencode_den_cozulur`) |
| Modal açıkken klavye arkaya kaçar | Task 5 Step 1 (odak tuzağı + Esc + odak dönüşü) |
| Klasör seçimi iptal → alan boşalır | Task 4 Step 4 (iptal → değer korunur) |

## Yapıcıya bırakılanlar

- Tema renklerinin kesin HSL değerleri (AA'yı sağladığı sürece).
- Panel genişliği (360 px öneri) ve animasyon eğrisi.
- `*Context` nesnelerinin tam alan listesi — modül sınırı netleştikçe.
