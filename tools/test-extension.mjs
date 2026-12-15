// Eklenti tarayıcı uyumluluğu testleri (ağ/tarayıcı gerekmez).
//
// Kullanım: node tools/test-extension.mjs
// Neyi korur:
//  1. compat.js doğru API'yi seçer (Chrome / Edge / Firefox / API yok).
//  2. Paketlenmiş manifestler Chrome ve Firefox için doğru biçimde.
//  3. compat.js her bağlamda ilk yüklenir (background, content script, HTML).
//  4. Doğrudan `chrome.*` çağrısı yok (compat.js dışında).
import assert from "node:assert/strict";
import { readdir, readFile, stat } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const ext = path.join(root, "extension");
let passed = 0;
let failed = 0;

function check(name, fn) {
  try {
    fn();
    passed += 1;
    console.log(`OK   ${name}`);
  } catch (err) {
    failed += 1;
    console.log(`FAIL ${name}\n     ${err.message}`);
  }
}

async function checkAsync(name, fn) {
  try {
    await fn();
    passed += 1;
    console.log(`OK   ${name}`);
  } catch (err) {
    failed += 1;
    console.log(`FAIL ${name}\n     ${err.message}`);
  }
}

async function readJson(file) {
  return JSON.parse(await readFile(file, "utf8"));
}

async function readAll(dir) {
  const out = new Map();
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      for (const [k, v] of await readAll(full)) out.set(k, v);
    } else {
      out.set(path.relative(dir, full).split(path.sep).join("/"), await readFile(full, "utf8"));
    }
  }
  return out;
}

const compatSrc = await readFile(path.join(ext, "compat.js"), "utf8");
const files = await readAll(ext);

function loadCompat(globals) {
  const ctx = vm.createContext(globals);
  vm.runInContext(compatSrc, ctx);
  return ctx.HX;
}

// ---------------------------------------------------------------- compat.js

check("Chrome: api = chrome.*, isFirefox = false", () => {
  const chrome = { runtime: { id: "x" } };
  const hx = loadCompat({ chrome });
  assert.equal(hx.api, chrome);
  assert.equal(hx.isFirefox, false);
});

check("Edge (browser + chrome): Firefox sanmaz", () => {
  // Chromium 121+ `browser` global'ini de tanımlar; eski ölçüt bu yüzden yanlıştı.
  const chrome = { runtime: { id: "x" } };
  const browser = { runtime: { id: "x" } };
  const hx = loadCompat({ chrome, browser });
  assert.equal(hx.api, chrome);
  assert.equal(hx.isFirefox, false);
});

check("Firefox: api = browser.*, isFirefox = true", () => {
  const chrome = { runtime: { id: "x" } };
  const browser = { runtime: { id: "x", getBrowserInfo: () => ({ name: "Firefox" }) } };
  const hx = loadCompat({ chrome, browser });
  assert.equal(hx.api, browser);
  assert.equal(hx.isFirefox, true);
});

check("API yoksa HX tanımlanmaz", () => {
  assert.equal(loadCompat({}), undefined);
});

// ---------------------------------------------------------------- netlog.js
//
// Ağdan medya yakalama sınıflandırıcısı. "Site fark etmeksizin" çalışması bu
// fonksiyona bağlı: yanlış tararsa ya hiçbir şey yakalanmaz ya da panel çöple dolar.

const netlogSrc = await readFile(path.join(ext, "netlog.js"), "utf8");
const netlog = (() => {
  // `URL` tarayıcıda global; vm bağlamına açıkça veriyoruz.
  const ctx = vm.createContext({ URL });
  vm.runInContext(netlogSrc, ctx);
  return ctx.HydraNetlog;
})();

check("netlog: HLS/DASH manifestleri yakalanır", () => {
  const hls = netlog.classifyMediaRequest("https://cdn.example.com/v/master.m3u8?tok=1");
  assert.equal(hls.kind, "hls");
  const dash = netlog.classifyMediaRequest("https://cdn.example.com/v/manifest.mpd");
  assert.equal(dash.kind, "dash");
});

check("netlog: doğrudan video/ses dosyaları yakalanır", () => {
  assert.equal(netlog.classifyMediaRequest("https://x/a.mp4").kind, "video");
  assert.equal(netlog.classifyMediaRequest("https://x/a.webm?x=1").kind, "video");
  assert.equal(netlog.classifyMediaRequest("https://x/a.mp3").kind, "audio");
  assert.equal(netlog.classifyMediaRequest("https://x/a.flac").kind, "audio");
});

check("netlog: HLS parçaları listeye girmez (panel çöplüğe dönmesin)", () => {
  assert.equal(netlog.classifyMediaRequest("https://x/seg-1.ts"), null);
  assert.equal(netlog.classifyMediaRequest("https://x/chunk.m4s?i=2"), null);
  assert.equal(netlog.classifyMediaRequest("https://x/sub.vtt"), null);
});

check("netlog: medya olmayan istekler yok sayılır", () => {
  assert.equal(netlog.classifyMediaRequest("https://x/style.css"), null);
  assert.equal(netlog.classifyMediaRequest("https://x/app.js"), null);
  assert.equal(netlog.classifyMediaRequest("https://x/logo.png"), null);
  assert.equal(netlog.classifyMediaRequest("https://x/api/data"), null);
  assert.equal(netlog.classifyMediaRequest("https://x/a.mp4", "", "image"), null);
  assert.equal(netlog.classifyMediaRequest("data:video/mp4;base64,AAAA"), null);
  assert.equal(netlog.classifyMediaRequest("blob:https://x/abc"), null);
  assert.equal(netlog.classifyMediaRequest("", ""), null);
});

check("netlog: uzantısız ama content-type medya (CDN)", () => {
  assert.equal(
    netlog.classifyMediaRequest("https://cdn.example.com/stream/abc", "video/mp4").kind,
    "video",
  );
  assert.equal(
    netlog.classifyMediaRequest("https://cdn.example.com/live", "application/vnd.apple.mpegurl").kind,
    "hls",
  );
  assert.equal(
    netlog.classifyMediaRequest("https://cdn.example.com/live", "application/dash+xml").kind,
    "dash",
  );
});

check("netlog: çok uzun adres reddedilir", () => {
  const long = `https://x/${"a".repeat(5000)}.mp4`;
  assert.equal(netlog.classifyMediaRequest(long), null);
});

check("netlog: pushNetEntry tekrarsız + en yeni başta + sınırlı", () => {
  let list = [];
  list = netlog.pushNetEntry(list, { url: "https://x/a.mp4" }, 3);
  list = netlog.pushNetEntry(list, { url: "https://x/b.mp4" }, 3);
  assert.equal(list[0].url, "https://x/b.mp4", "en yeni başta");
  list = netlog.pushNetEntry(list, { url: "https://x/a.mp4" }, 3);
  assert.equal(list.length, 2, "tekrar eklenmez, taşınır");
  assert.equal(list[0].url, "https://x/a.mp4");
  list = netlog.pushNetEntry(list, { url: "https://x/c.mp4" }, 3);
  list = netlog.pushNetEntry(list, { url: "https://x/d.mp4" }, 3);
  assert.equal(list.length, 3, "sınır uygulanır");
  assert.deepEqual(
    list.map((item) => item.url),
    ["https://x/d.mp4", "https://x/c.mp4", "https://x/a.mp4"],
  );
});

check("netlog: pushNetEntry girdi dizisini değiştirmez", () => {
  const original = [{ url: "https://x/a.mp4" }];
  const next = netlog.pushNetEntry(original, { url: "https://x/b.mp4" });
  assert.equal(original.length, 1, "orijinal dizi korunur");
  assert.equal(next.length, 2);
});

check("netlog: etiket ve boyut biçimi", () => {
  assert.equal(netlog.netEntryLabel({ kind: "hls" }), "HLS akışı");
  assert.equal(netlog.netEntryLabel({ kind: "dash" }), "DASH akışı");
  assert.equal(netlog.netEntryLabel({ kind: "video" }), "Video");
  assert.equal(netlog.netEntrySize({ size: 0 }), "");
  assert.equal(netlog.netEntrySize({ size: 1536 }), "1,5 KB");
  assert.equal(netlog.netEntrySize({ size: 5242880 }), "5,0 MB");
  assert.equal(
    netlog.netEntryName({ url: "https://cdn.example.com/v/belgesel%204k.mp4" }),
    "belgesel 4k.mp4",
  );
});

// ---------------------------------------------------------------- manifest

const manifest = await readJson(path.join(ext, "manifest.json"));
checkAsync("kaynak manifest MV3 ve sürüm package.json ile aynı", async () => {
  assert.equal(manifest.manifest_version, 3);
  // Sürüm package.json ile birlikte ilerler; sabit bir seriye kilitlemeyelim.
  const pkg = await readJson(path.join(ext, "..", "package.json"));
  assert.equal(manifest.version, pkg.version, "manifest sürümü package.json ile aynı");
  assert.match(manifest.version, /^\d+\.\d+\.\d+$/);
});

check("kaynak manifest: compat.js content script'lerin ilk elemanı", () => {
  assert.equal(manifest.content_scripts[0].js[0], "compat.js");
});

check("kaynak manifest: optional_host_permissions var (Firefox izni)", () => {
  assert.ok(Array.isArray(manifest.optional_host_permissions));
  assert.ok(manifest.optional_host_permissions.includes("http://127.0.0.1/*"));
});

check("kaynak manifest: cookies izni var (giriş isteyen siteler)", () => {
  assert.ok(
    manifest.permissions.includes("cookies"),
    "cookies izni yok: oturum çerezi okunamaz",
  );
  // Çerez okumak için hedef sitelere host erişimi gerekir.
  assert.ok(
    manifest.host_permissions.includes("https://*/*") &&
      manifest.host_permissions.includes("http://*/*"),
    "host_permissions tüm siteleri kapsamalı (çerez okuma)",
  );
});

await checkAsync("panel: çerez toplanıp /add gövdesine konuyor", async () => {
  const panel = await readFile(path.join(ext, "panel.js"), "utf8");
  const shared = await readFile(path.join(ext, "shared.js"), "utf8");
  assert.ok(shared.includes("hydraCookiesFor"), "shared.js'te hydraCookiesFor yok");
  assert.ok(shared.includes("cookies.getAll"), "çerezler cookies.getAll ile okunmalı");
  assert.ok(shared.includes("body.cookie"), "/add gövdesine cookie konmalı");
  assert.ok(panel.includes("H.hydraCookiesFor"), "panel çerez toplamıyor");
  assert.ok(panel.includes("cookie: state.cookie"), "panel cookie alanını göndermiyor");
});

// ---------------------------------------------------------------- bağlam sırası

check("background.js compat.js'i önce yükler", () => {
  assert.match(files.get("background.js"), /importScripts\(\s*"compat\.js"/);
});

for (const html of ["popup.html", "options.html", "panel.html"]) {
  check(`${html}: ilk <script src> compat.js`, () => {
    const srcs = [...files.get(html).matchAll(/<script[^>]*src="([^"]+)"/g)].map((m) => m[1]);
    assert.ok(srcs.length > 0, "script yok");
    assert.equal(srcs[0], "compat.js", `ilk script: ${srcs[0]}`);
  });
}

// ---------------------------------------------------------------- doğrudan chrome.*

check("compat.js dışında doğrudan chrome.* çağrısı yok", () => {
  const offenders = [];
  for (const [name, source] of files) {
    if (!name.endsWith(".js") || name === "compat.js") continue;
    for (const line of source.split(/\r?\n/)) {
      const trimmed = line.trim();
      if (trimmed.startsWith("//")) continue;
      // `chrome.` ile başlayan gerçek çağrı (yorum/açıklama metni değil).
      if (/(^|[^.\w])chrome\.[a-zA-Z]+\.[a-zA-Z]+\s*\(/.test(trimmed)) {
        offenders.push(`${name}: ${trimmed.slice(0, 70)}`);
      }
    }
  }
  assert.deepEqual(offenders, []);
});

// ---------------------------------------------------------------- hover + sağ tık + health
//
// Faz 1b: hover indirme düğmesi (varsayılan kapalı), sağ tık "page" bağlamı,
// SW açılışunda createMenus ve health başarısızlığında görünür toast yolu.

check("hoverDownload varsayılan kapalı (shared + hunter + netCapture değişmezleri)", () => {
  const shared = files.get("shared.js");
  assert.ok(shared.includes("hoverDownload: false"), "shared.js varsayılanı hoverDownload: false değil");
  assert.ok(
    shared.includes("hoverDownload: stored.hoverDownload === true"),
    "getSettings hoverDownload'ı yalnız === true ise açmalı",
  );
  assert.ok(shared.includes('"hoverDownload"') && shared.includes("saveSettings"), "saveSettings hoverDownload anahtarı yok");
  assert.ok(shared.includes("hunterEnabled: false"), "hunterEnabled varsayılanı kapalı kalmalı");
  assert.ok(shared.includes("netCapture: false"), "netCapture varsayılanı kapalı kalmalı");
});

check("manifest içerik betiği hunter.js'i içerir (hover düğmesi orada)", () => {
  const js = manifest.content_scripts?.[0]?.js ?? [];
  assert.ok(js.includes("hunter.js"), "content_scripts içinde hunter.js yok");
  assert.ok(manifest.permissions.includes("contextMenus"), "contextMenus izni kaybolmuş");
});

check("hover düğmesi: createElement button + singleton + İndir + hover-set yolu", () => {
  const hunter = files.get("hunter.js");
  assert.ok(hunter.includes('createElement("button")'), "hover için button öğesi yok");
  assert.ok(hunter.includes("hover-btn"), ".hover-btn stili yok");
  assert.ok(hunter.includes('"İndir"'), "düğme metni İndir değil");
  assert.ok(hunter.includes("hoverDownload === true"), "hover yalnız ayarı true ise açılmıyor");
  assert.ok(hunter.includes("hover-set"), "background hover-set mesaj yolu yok");
  assert.ok(hunter.includes("HOVER_SELECTOR"), "HOVER_SELECTOR yok");
  assert.ok(hunter.includes("downloadHoverTarget"), "hover tıklama indirme yolu yok");
  // Tek düğme: yalnız bir createElement("button") olmalı (singleton).
  assert.equal((hunter.match(/createElement\("button"\)/g) || []).length, 1, "birden çok düğme oluşturuluyor");
});

check("popup + options hover anahtarı (HTML + JS)", () => {
  for (const html of ["popup.html", "options.html"]) {
    assert.ok(files.get(html).includes('id="hover-download"'), `${html}'de hover anahtarı yok`);
  }
  for (const js of ["popup.js", "options.js"]) {
    assert.ok(files.get(js).includes("hoverDownload"), `${js} hoverDownload kullanmıyor`);
    assert.ok(files.get(js).includes("hover-download"), `${js} hover-download öğesini bağlamıyor`);
  }
});

check("sağ tık: createMenus kaydı + indir menüsünde page bağlamı + SW açılış kurulumu", () => {
  const bg = files.get("background.js");
  assert.ok(bg.includes("contextMenus.create"), "contextMenus.create çağrısı yok");
  assert.match(
    bg,
    /MENU_DOWNLOAD[\s\S]*?contexts:\s*\[[^\]]*"page"/,
    "indir menüsü contexts içinde page yok",
  );
  assert.match(bg, /^void createMenus\(\);/m, "SW açılışında bağımsız createMenus() çağrısı yok");
  assert.ok(bg.includes("onInstalled") && bg.includes("onStartup"), "onInstalled/onStartup kaydı kaybolmuş");
  assert.ok(bg.includes("hover-set"), "hover ayarı sekmelere yayınlanmıyor");
});

check("sağ tık menü oluşturma hatası notify ile gösterilir (console.warn değil)", () => {
  const bg = files.get("background.js");
  const start = bg.indexOf("async function createMenus()");
  const end = bg.indexOf("HX.api.runtime.onInstalled");
  assert.ok(start >= 0 && end > start, "createMenus gövdesi bulunamadı");
  const body = bg.slice(start, end);
  assert.ok(body.includes("notify("), "createMenus hatasında notify yok");
  assert.ok(body.includes("oluşturulamadı"), "createMenus hata metni yok");
  assert.ok(!body.includes("console.warn"), "createMenus hâlâ console.warn kullanıyor");
});

check("health başarısızlığı activate içinde görünür toast yoluna girer", () => {
  const hunter = files.get("hunter.js");
  const start = hunter.indexOf("async function activate()");
  const end = hunter.indexOf("function deactivate()");
  assert.ok(start >= 0 && end > start, "activate gövdesi bulunamadı");
  const body = hunter.slice(start, end);
  assert.ok(body.includes("hydra-health"), "activate health sorgusu yok");
  assert.ok(body.includes("showToast("), "activate health başarısızlığında toast yok (sessiz yol)");
  assert.ok(!body.includes("sessizce bekle"), "activate hâlâ sessiz return yolunu anlatıyor");
});

check("popup avcı/hover 'açık' mesajı health sonucuna bağlı", () => {
  const popup = files.get("popup.js");
  assert.ok(popup.includes("refreshHealth()"), "popup health kontrolü yok");
  assert.ok(
    popup.includes("uygulama kapalı olabilir"),
    "popup uygulama kapalıyken koşulsuz 'açık' diyor olabilir",
  );
});

// ---------------------------------------------------------------- U4: panel/onay kuralı
//
// Tek kural: panel = askOnDownload || showPanel (shared.js). İkisi de
// kapalıysa doğrudan indirme. askOnDownload eskiden yalnız saklanıyor,
// indirme kararında hiç okunmuyordu.

const sharedSrc = files.get("shared.js");
const shared = (() => {
  const ctx = vm.createContext({ console });
  ctx.window = ctx;
  ctx.self = ctx;
  vm.runInContext(sharedSrc, ctx);
  return ctx.HydraShared;
})();

check("U4: shouldShowDownloadPanel doğruluk tablosu (ask || showPanel)", () => {
  assert.equal(typeof shared.shouldShowDownloadPanel, "function", "HydraShared.shouldShowDownloadPanel yok");
  const f = shared.shouldShowDownloadPanel;
  assert.equal(f({ askOnDownload: true, showPanel: true }), true, "ikisi açık → panel");
  assert.equal(f({ askOnDownload: true, showPanel: false }), true, "yalnız ask açık → panel (yeni davranış)");
  assert.equal(f({ askOnDownload: false, showPanel: true }), true, "yalnız showPanel açık → panel (geriye uyum)");
  assert.equal(f({ askOnDownload: false, showPanel: false }), false, "ikisi kapalı → doğrudan indir");
  assert.equal(f({}), true, "tanımsız alanlar varsayılan açık sayılır");
  assert.equal(f(undefined), true, "ayar yoksa varsayılan panel");
});

check("U4: background indirme kararı tek kuralı kullanır (yalnız showPanel değil)", () => {
  const bg = files.get("background.js");
  const start = bg.indexOf("async function handleDownloadRequest");
  const end = bg.indexOf("async function broadcastToTabs");
  assert.ok(start >= 0 && end > start, "handleDownloadRequest gövdesi bulunamadı");
  const body = bg.slice(start, end);
  assert.ok(body.includes("shouldShowDownloadPanel(settings)"), "handleDownloadRequest tek kuralı kullanmıyor");
  assert.ok(!body.includes("settings.showPanel"), "handleDownloadRequest hâlâ yalnız showPanel'a bakıyor");
  assert.ok(bg.includes("changes.askOnDownload"), "ask değişince menüler tazelenmiyor");
});

check("U4: askOnDownload options'ta saklanır + shared'da normalize edilir", () => {
  const options = files.get("options.js");
  assert.ok(options.includes("askOnDownload: el.ask.checked"), "options askOnDownload'ı kaydetmiyor");
  assert.ok(sharedSrc.includes("askOnDownload: stored.askOnDownload !== false"), "getSettings askOnDownload normalizasyonu yok");
  assert.ok(sharedSrc.includes("askOnDownload: true"), "askOnDownload varsayılanı açık değil");
});

// ---------------------------------------------------------------- paketler

const chromeManifestPath = path.join(root, "build/extensions/chrome/manifest.json");
const firefoxManifestPath = path.join(root, "build/extensions/firefox/manifest.json");

for (const [label, file] of [
  ["chrome", chromeManifestPath],
  ["firefox", firefoxManifestPath],
]) {
  await checkAsync(`${label} paketi üretilmiş (npm run build:ext)`, async () => {
    const info = await stat(file);
    assert.ok(info.isFile(), `${label} manifest yok: çalıştır → node tools/build-extension.mjs`);
  });
}

if (await stat(chromeManifestPath).then(() => true, () => false)) {
  const chromeManifest = await readJson(chromeManifestPath);
  check("chrome paketi service_worker kullanır", () => {
    assert.equal(chromeManifest.background.service_worker, "background.js");
    assert.equal(chromeManifest.background.scripts, undefined);
  });
  check("chrome paketinde gecko ayarı yok", () => {
    assert.equal(chromeManifest.browser_specific_settings, undefined);
  });
}

if (await stat(firefoxManifestPath).then(() => true, () => false)) {
  const ffManifest = await readJson(firefoxManifestPath);
  check("firefox paketi background.scripts kullanır", () => {
    assert.ok(Array.isArray(ffManifest.background.scripts));
    assert.equal(ffManifest.background.scripts[0], "compat.js");
    assert.equal(ffManifest.background.service_worker, undefined);
  });
  check("firefox paketi gecko kimliği ve min sürüm içerir", () => {
    const gecko = ffManifest.browser_specific_settings?.gecko;
    assert.ok(gecko, "browser_specific_settings.gecko yok");
    assert.ok(gecko.id && gecko.id.includes("@"), `gecko.id geçersiz: ${gecko.id}`);
    const major = Number.parseInt(String(gecko.strict_min_version).split(".")[0], 10);
    assert.ok(major >= 115, `strict_min_version: ${gecko.strict_min_version}`);
  });
  await checkAsync("firefox paketindeki tüm dosyalar mevcut", async () => {
    const dir = path.dirname(firefoxManifestPath);
    const missing = [];
    const must = new Set(["manifest.json"]);
    for (const cs of ffManifest.content_scripts ?? []) {
      for (const f of [...(cs.js ?? []), ...(cs.css ?? [])]) must.add(f);
    }
    for (const f of ffManifest.background.scripts) must.add(f);
    if (ffManifest.action?.default_popup) must.add(ffManifest.action.default_popup);
    if (ffManifest.options_page) must.add(ffManifest.options_page);
    for (const f of Object.values(ffManifest.icons ?? {})) must.add(f);
    for (const f of Object.values(ffManifest.action?.default_icon ?? {})) must.add(f);
    for (const f of must) {
      const ok = await stat(path.join(dir, f)).then(() => true, () => false);
      if (!ok) missing.push(f);
    }
    assert.deepEqual(missing, []);
  });
}

// ---------------------------------------------------------------- rapor

console.log(`\nSONUC: ${failed === 0 ? "PASS" : "FAIL"} (${passed} geçti, ${failed} kaldı)`);
process.exit(failed === 0 ? 0 : 1);
