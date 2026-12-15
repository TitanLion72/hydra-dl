// Masaüstü arayüzünü Tauri olmadan gerçek tarayıcıda çalıştıran QA koşum takımı.
//
// Yaptığı iş:
//   1. Vite dev sunucusunu (port 1420) alt süreç olarak başlatır.
//   2. Playwright ile `/src/api.ts` isteğini `mock-api.mjs` kaynağıyla karşılar.
//   3. İnceleme paneli, ayarlar çekmecesi ve indirme listesi akışlarını gezer.
//   4. Her adımda `artifacts/*.png` ekran görüntüsü bırakır.
//
// Kullanım: `cd tools\ui-harness; npm.cmd run test`

import { spawn, spawnSync } from "node:child_process";
import { mkdir, readFile, stat } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "..", "..");
const artifactsDir = path.join(here, "artifacts");
// Vite "localhost" adini ::1'e cozebiliyor; 127.0.0.1 ile denetlersek bos yere duser.
const BASE = "http://localhost:1420";
const PROBE_URL = "https://example.com/video.mp4";
const TORRENT_URL =
  "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=arsiv-2026";
const HLS_URL = "https://cdn.example.com/master.m3u8";
const HLS_VARIANT_720 = "https://cdn.example.com/720/index.m3u8";
const DASH_URL = "https://cdn.example.com/manifest.mpd";
const DASH_REP_360 = "dash:0/v360";
const READY_TIMEOUT = 60_000;

let failures = 0;

function ok(message) {
  console.log(`OK   ${message}`);
}

function fail(message) {
  failures += 1;
  console.error(`FAIL ${message}`);
}

function check(condition, message) {
  if (condition) ok(message);
  else fail(message);
  return Boolean(condition);
}

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function serverUp() {
  try {
    const res = await fetch(BASE, { signal: AbortSignal.timeout(2000) });
    return res.status < 500;
  } catch {
    return false;
  }
}

async function startDevServer() {
  const output = [];
  const child = spawn(process.env.ComSpec ?? "cmd.exe", ["/d", "/s", "/c", "npm.cmd run dev -- --port 1420"], {
    cwd: repoRoot,
    windowsHide: true,
    stdio: ["ignore", "pipe", "pipe"],
  });
  const collect = (chunk) => {
    output.push(chunk.toString());
    if (output.length > 200) output.shift();
  };
  child.stdout.on("data", collect);
  child.stderr.on("data", collect);

  const startedAt = Date.now();
  while (Date.now() - startedAt < READY_TIMEOUT) {
    if (child.exitCode !== null) break;
    if (await serverUp()) return { child, output };
    await sleep(500);
  }
  const tail = output.join("").split(/\r?\n/).slice(-20).join("\n");
  throw new Error(`Vite dev sunucusu yanit vermedi (${READY_TIMEOUT / 1000} sn).\n${tail}`);
}

async function launchBrowser() {
  const errors = [];
  for (const channel of ["chrome", "msedge"]) {
    try {
      return { browser: await chromium.launch({ channel, headless: true }), channel };
    } catch (err) {
      errors.push(`${channel}: ${err instanceof Error ? err.message.split("\n")[0] : String(err)}`);
    }
  }
  throw new Error(`Sistem tarayicisi acilamadi.\n${errors.join("\n")}`);
}

async function main() {
  await mkdir(artifactsDir, { recursive: true });

  if (await serverUp()) {
    throw new Error(`${BASE} zaten yanit veriyor; port 1420 dolu. Kosum baska bir sunucuya baglanmasin diye durduruldu.`);
  }

  let child = null;
  let output = [];
  let browser = null;

  try {
    console.log("..   Vite dev sunucusu baslatiliyor (port 1420)");
    const started = await startDevServer();
    child = started.child;
    output = started.output;
    ok(`Vite dev sunucusu hazir (${BASE})`);

    // Vite, yeni bir bağımlılığı ilk gördüğünde ön-derler ve istemciyi
    // "optimized dependencies changed" diyerek **tam sayfa yeniler**. Bu,
    // senaryoların ortasına denk gelirse şerit kaybolur (flaky). Sunucu
    // hazır olur olmaz bir kez ısıtıp ön-derlemenin oturmasını bekliyoruz.
    // Isıtma başarısızsa sessizce geç: senaryolar gerçek davranışı zaten sınar,
    // başarısız bir ısıtmaya "OK" yazmayız.
    let warmed = false;
    try {
      const first = await fetch(`${BASE}/src/main.ts`);
      await sleep(1500);
      const second = await fetch(`${BASE}/src/main.ts`);
      warmed = first.ok && second.ok;
      await sleep(400);
    } catch {
      warmed = false;
    }
    if (warmed) ok("Vite bagimlilik onbellegi isindi");
    else console.warn("[ui-harness] Vite onbellegi isitilamadi (onemsiz)");

    const launched = await launchBrowser();
    browser = launched.browser;
    ok(`Tarayici acildi (channel: ${launched.channel})`);

    const context = await browser.newContext({
      viewport: { width: 1366, height: 900 },
      locale: "tr-TR",
      deviceScaleFactor: 1,
    });
    const page = await context.newPage();

    // Mock durumu sayfa yenilemesinden sağ çıksın: `globalThis` sıfırlanır,
    // bu yüzden updater senaryosunun durumu `localStorage` üzerinden taşınır.
    await page.addInitScript(() => {
      let updater = { available: false };
      try {
        const raw = window.localStorage.getItem("__hydraUpdaterMock");
        if (raw) updater = JSON.parse(raw);
      } catch {
        // localStorage henüz yok (about:blank) — varsayılanla devam
      }
      globalThis.__hydraUpdater = updater;
    });

    const consoleErrors = [];
    page.on("console", (message) => {
      if (message.type() === "error") consoleErrors.push(`console: ${message.text()}`);
    });
    page.on("pageerror", (error) => {
      consoleErrors.push(`pageerror: ${error.message}`);
    });

    // Sahte api kaynağına senaryo gereği küçük bir yama eklenebilir
    // (ör. `SETTINGS.updateCheck = false;`).
    let apiPatch = "";
    const mockSource = await readFile(path.join(here, "mock-api.mjs"), "utf8");
    await page.route("**/src/api.ts*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "text/javascript; charset=utf-8",
        body: mockSource + apiPatch,
      }),
    );
    ok("`/src/api.ts` sahte modul ile karsilandi");

    // Diyalog eklentisi tarayicida `invoke` cagirir ve patlar; testte sahte
    // modulle degistiriyoruz. Donen yolu `window.__hydraDialog` belirler.
    const dialogStub = `
export async function open(options) {
  return globalThis.__hydraDialog?.open ?? null;
}
export async function save(options) {
  return globalThis.__hydraDialog?.save ?? null;
}
export async function message() {}
export async function ask() { return true; }
export async function confirm() { return true; }
`;
    await page.route(/plugin-dialog/, (route) =>
      route.fulfill({
        status: 200,
        contentType: "text/javascript; charset=utf-8",
        body: dialogStub,
      }),
    );
    ok("diyalog eklentisi sahte modulle karsilandi");

    // Güncelleme eklentisi de tarayıcıda yok; davranışı `__hydraUpdater` sürer.
    // `check()` her çağrıldığında `checks` sayacı artar (ayar kapalı senaryosu
    // "hiç çağrılmadı"yı bununla doğrular). `failWith` verilirse indirme
    // reddeder; `closed` sayacı "Sonra"/başarısız kurulumda kaynağın bırakılıp
    // bırakılmadığını gösterir.
    //
    // Adres iki biçimde gelebilir: Vite paketi ön-derlediğinde
    // `/node_modules/.vite/deps/@tauri-apps_plugin-updater.js` (alt çizgi!),
    // ön-derleme yoksa `/node_modules/@tauri-apps/plugin-updater/...`. Bu
    // yüzden desen hem `-` hem `_` kabul eder.
    const updaterStub = `
export async function check() {
  const u = globalThis.__hydraUpdater ?? {};
  u.checks = (u.checks ?? 0) + 1;
  if (u.checkError) throw new Error(u.checkError);
  if (!u.available) return null;
  return {
    version: u.version ?? "0.0.0",
    body: u.notes ?? "",
    downloadAndInstall: async (cb) => {
      // Kurulum anındaki temiz kapanış sayacı: sıra doğrulanabilsin
      // (duraklatma indirmeden **önce** yapılmalı).
      u.pauseCallsAtInstall = globalThis.__hydraCalls?.pauseAllForShutdown ?? 0;
      u.installed = (u.installed ?? 0) + 1;
      cb?.({ event: "Started", data: { contentLength: 100 } });
      // Arayüzün arada boyayabilmesi için küçük bir bekleme: gerçek indirme
      // saniyeler sürer, anlık çözülen bir stub yüzde metnini görünmez kılar.
      await new Promise((r) => setTimeout(r, 120));
      cb?.({ event: "Progress", data: { chunkLength: 40 } });
      await new Promise((r) => setTimeout(r, 120));
      if (u.failWith) throw new Error(u.failWith);
      cb?.({ event: "Progress", data: { chunkLength: 60 } });
      cb?.({ event: "Finished" });
    },
    close: async () => { u.closed = (u.closed ?? 0) + 1; },
  };
}
`;
    await page.route(/plugin[-_]updater/, (route) =>
      route.fulfill({
        status: 200,
        contentType: "text/javascript; charset=utf-8",
        body: updaterStub,
      }),
    );
    ok("guncelleme eklentisi sahte modulle karsilandi");

    // `getVersion()` (eklentiyle aynı sürüm kaynağı: `tauri.conf.json`).
    // Gerçek modül tarayıcıda `invoke` çağırıp patlar; mock'un uygulama
    // sürümünü (`APP_INFO.version`) döndürüyoruz ki yarım kurulum senaryosu
    // gerçek davranışı yansıtsın.
    //
    // Desen hem çıplak import yolunu (`@tauri-apps/api/app`) hem de Vite'ın
    // ön-derlenmiş adını (`@tauri-apps_api_app.js`) yakalar.
    await page.route(/tauri-apps[/_]api[/_]app/, (route) =>
      route.fulfill({
        status: 200,
        contentType: "text/javascript; charset=utf-8",
        body: `export async function getVersion() {
  return globalThis.__hydraMock?.appInfo?.version ?? "0.0.0";
}`,
      }),
    );
    ok("`getVersion` sahte modulle karsilandi");

    const shot = async (name) => {
      const file = path.join(artifactsDir, name);
      await page.screenshot({ path: file, fullPage: true });
      const info = await stat(file);
      check(info.size > 15 * 1024, `ekran goruntusu ${name} (${Math.round(info.size / 1024)} KB)`);
    };

    /**
     * Yerleşim geometrisi.
     *
     * `.app` 7 satırlı bir grid; şerit ve seçim çubuğu gizliyken `display:none`
     * oldukları için **grid öğesi değiller**. Satırlar açıkça sabitlenmezse
     * öğeler kayar: `.content` `auto` satıra, `.statusbar` `1fr` satıra düşer
     * ve durum çubuğu ekranın altına yapışmaz. Bu kontrol o kaymayı yakalar.
     */
    const checkLayoutPinned = async (label) => {
      const geom = await page.evaluate(() => {
        const bar = document.querySelector(".statusbar");
        const content = document.querySelector(".content");
        const topbar = document.querySelector(".topbar");
        const viewport = window.innerHeight;
        if (!bar || !content || !topbar) return null;
        return {
          viewport,
          barBottom: Math.round(bar.getBoundingClientRect().bottom * 10) / 10,
          barHeight: Math.round(bar.getBoundingClientRect().height),
          contentHeight: Math.round(content.getBoundingClientRect().height),
          topbarTop: Math.round(topbar.getBoundingClientRect().top * 10) / 10,
        };
      });
      if (!geom) {
        fail(`${label}: yerlesim olculemedi`);
        return;
      }
      check(
        Math.abs(geom.barBottom - geom.viewport) <= 2,
        `${label}: durum cubugu ekranin altina sabit (alt=${geom.barBottom}, ekran=${geom.viewport})`,
      );
      check(
        geom.contentHeight > 200,
        `${label}: liste alani makul yukseklikte (${geom.contentHeight}px)`,
      );
      check(
        geom.barHeight < 120,
        `${label}: durum cubugu sismedi (${geom.barHeight}px)`,
      );
    };

    // --- 1. Ana ekran ------------------------------------------------------
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.waitForFunction(() => Boolean(window.__hydraCalls), null, { timeout: 20_000 });
    await page.waitForSelector("#empty:not([hidden])", { timeout: 20_000 });

    check((await page.title()) === "Hydra DL", "ana ekran basligi 'Hydra DL'");
    check(await page.locator("#empty").isVisible(), "bos durum gorunur");
    check((await page.locator("#empty h2").textContent()).trim() === "Henüz indirme yok", "bos durum metni dogru");
    check((await page.locator("#list .row").count()) === 0, "liste baslangicta bos");
    // Şerit gizliyken (normal durum) yerleşim kaymamalı.
    await checkLayoutPinned("serit gizli");
    await shot("01-empty.png");

    // --- 2. Inceleme paneli ------------------------------------------------
    await page.fill("#url-input", PROBE_URL);
    await page.click("#probe-btn");
    await page.waitForSelector("#probe-sheet:not([hidden])", { timeout: 20_000 });
    await page.waitForSelector("#probe-formats .format-row", { timeout: 20_000 });

    const formatRows = page.locator("#probe-formats .format-row");
    const formatCount = await formatRows.count();
    check(formatCount >= 2, `format satiri sayisi >= 2 (${formatCount})`);
    check(await formatRows.first().locator("input[type=radio]").isChecked(), "ilk format satiri secili");
    const summary = (await page.locator("#probe-summary").textContent()).trim();
    check(summary.length > 0, `ozet metni dolu ('${summary}')`);
    check((await page.locator("#probe-extra .candidates").count()) > 0, "diger kaynaklar bolumu var");
    check((await page.locator("#probe-extra .hint.warn").count()) > 0, "uyari metni gosterildi");
    const probeCall = await page.evaluate(() => window.__hydraCalls.probe[0]);
    check(probeCall?.url === PROBE_URL, "probe cagrisi dogru URL ile gitti");
    await shot("02-probe.png");

    // --- 2a. Diger kaynaklar: aday tiklanabilir, yeniden probe eder ---------
    // Aday satirlari gercek <button>: fare tiklamasi paneli ayni akisla
    // (`api.probe` + `openProbe`) aday adresiyle tazeler; klavye Enter da ayni.
    await page.click("#probe-extra .candidates summary");
    const candidateRows = page.locator("#probe-extra .candidates .candidate");
    check((await candidateRows.count()) === 2, `aday satiri sayisi 2 (${await candidateRows.count()})`);
    check(
      await candidateRows.nth(1).evaluate((el) => el.tagName === "BUTTON"),
      "aday satiri gercek <button> (klavye erisilebilir)",
    );
    check(
      ((await candidateRows.nth(1).textContent()) ?? "").includes("Yedek kaynak"),
      "aday etiketi aynen gorunuyor",
    );
    const beforeCandidateProbe = await page.evaluate(() => window.__hydraCalls.probe.length);
    await candidateRows.nth(1).click();
    await page.waitForFunction(
      (before) => window.__hydraCalls.probe.length > before,
      beforeCandidateProbe,
      { timeout: 10_000 },
    );
    const candidateProbe = await page.evaluate(() => window.__hydraCalls.probe.at(-1));
    check(
      candidateProbe?.url === "https://yedek.example.org/video.mp4",
      `aday probe dogru URL ile gitti (${candidateProbe?.url})`,
    );
    check(candidateProbe?.media === true, "aday probe media bayragiyla gitti (kind=media)");
    await page.waitForFunction(
      () => (document.querySelector("#probe-title")?.textContent ?? "").includes("Yedek kaynak"),
      null,
      { timeout: 10_000 },
    );
    check(true, "panel basligi yeni probe sonucuyla guncellendi");
    check(
      (await page.locator("#probe-filename").inputValue()) === "yedek-video.mp4",
      "panel dosya adi yeni probe sonucuyla guncellendi",
    );
    check(
      ((await page.locator("#probe-sub").textContent()) ?? "").includes("yedek.example.org"),
      "panel alt basligi yeni kaynagin sunucusunu gosteriyor",
    );
    check(await page.locator("#probe-sheet").isVisible(), "aday probe sonrasi panel acik kaldi");
    await shot("02a-probe-candidate.png");

    // Klavye: aday dugmesine odak + Enter ayni yeniden probe yolunu calistirir.
    await page.click("#probe-extra .candidates summary");
    const beforeCandidateKey = await page.evaluate(() => window.__hydraCalls.probe.length);
    await page.locator("#probe-extra .candidates .candidate").first().focus();
    await page.keyboard.press("Enter");
    await page.waitForFunction(
      (before) => window.__hydraCalls.probe.length > before,
      beforeCandidateKey,
      { timeout: 10_000 },
    );
    const keyProbe = await page.evaluate(() => window.__hydraCalls.probe.at(-1));
    check(
      keyProbe?.url === "https://cdn.example.com/video.mp4",
      `klavye Enter aday probe dogru URL ile gitti (${keyProbe?.url})`,
    );
    await page.waitForFunction(
      () => (document.querySelector("#probe-title")?.textContent ?? "").includes("Örnek video"),
      null,
      { timeout: 10_000 },
    );
    check(true, "klavye yolu paneli ilk kaynaga geri getirdi");

    // --- 2b. Inceleme penceresi gercek bir modal ---------------------------
    // Sadece gorunur bir kutu degil: `role=dialog`, `aria-modal`, basliga
    // bagli isim, odak tuzagi ve arkada `inert`. Ekran okuyucu ve klavye
    // kullanicisi icin fark burada.
    check(
      (await page.getAttribute("#probe-sheet", "role")) === "dialog",
      "inceleme penceresi role=dialog",
    );
    check(
      (await page.getAttribute("#probe-sheet", "aria-modal")) === "true",
      "inceleme penceresi aria-modal",
    );
    check(
      (await page.getAttribute("#probe-sheet", "aria-labelledby")) === "probe-title",
      "modal basligi aria-labelledby ile bagli",
    );
    check(
      (await page.getAttribute("#probe-sheet", "aria-label")) === null,
      "gereksiz aria-label kaldirildi (aria-labelledby yeterli)",
    );
    check(
      await page.evaluate(() => document.activeElement?.closest("#probe-sheet") !== null),
      "modal acilinca odak iceride basladi",
    );
    check(
      await page.evaluate(() => document.querySelector(".app")?.hasAttribute("inert") === true),
      "arka plan (.app) inert",
    );

    // Odak tuzagi: canli sorgu (her seferinde yeniden). Son ogeden Tab -> ilk,
    // ilk ogeden Shift+Tab -> son. `getClientRects` kullaniliyor cunku
    // `offsetParent` sabit konumlu (position:fixed) pencerede guvenilmez.
    const sheetEdges = () =>
      page.evaluate(() => {
        const sheet = document.querySelector("#probe-sheet");
        const nodes = sheet
          ? [...sheet.querySelectorAll("button, input, select, textarea, summary, a[href]")].filter(
              (el) => el.getClientRects().length > 0,
            )
          : [];
        const first = nodes[0] ?? null;
        const last = nodes.at(-1) ?? null;
        const active = document.activeElement;
        return {
          count: nodes.length,
          firstId: first?.id ?? "",
          lastId: last?.id ?? "",
          activeIsFirst: first !== null && active === first,
          activeIsLast: last !== null && active === last,
          activeInside: active !== null && active !== document.body && active.closest("#probe-sheet") !== null,
        };
      });
    const focusEdge = (edge) =>
      page.evaluate((which) => {
        const sheet = document.querySelector("#probe-sheet");
        const nodes = sheet
          ? [...sheet.querySelectorAll("button, input, select, textarea, summary, a[href]")].filter(
              (el) => el.getClientRects().length > 0,
            )
          : [];
        (which === "last" ? nodes.at(-1) : nodes[0])?.focus();
      }, edge);

    const edges = await sheetEdges();
    check(edges.count >= 3, `modal icinde odaklanabilir oge var (${edges.count})`);
    await focusEdge("last");
    check((await sheetEdges()).activeIsLast, `son ogeye odak verilebildi (#${edges.lastId})`);
    await page.keyboard.press("Tab");
    check(
      (await sheetEdges()).activeIsFirst,
      `Tab son ogeden (#${edges.lastId}) ilk ogeye (#${edges.firstId}) dolasti`,
    );
    await page.keyboard.press("Shift+Tab");
    check(
      (await sheetEdges()).activeIsLast,
      `Shift+Tab ilk ogeden (#${edges.firstId}) son ogeye (#${edges.lastId}) dolasti`,
    );
    check((await sheetEdges()).activeInside, "odak tuzaktan sonra hala modal icinde");

    // --- 3. Esc ile panel kapanir ------------------------------------------
    await page.keyboard.press("Escape");
    await page.waitForSelector("#probe-sheet", { state: "hidden", timeout: 10_000 });
    check((await page.locator("#probe-sheet").getAttribute("hidden")) !== null, "Esc ile inceleme paneli kapandi (hidden)");
    check(
      (await page.evaluate(() => document.activeElement?.id)) === "probe-btn",
      "kapaninca odak acan dugmeye (#probe-btn) dondu",
    );
    check(
      (await page.evaluate(() => document.querySelector(".app")?.hasAttribute("inert") === false)) === true,
      "kapaninca arka planin inert ozelligi kalkti",
    );

    // --- 4. Format secimi + api.add ----------------------------------------
    await page.click("#probe-btn");
    await page.waitForSelector("#probe-sheet:not([hidden])", { timeout: 20_000 });
    await page.waitForSelector("#probe-formats .format-row", { timeout: 20_000 });

    const secondRadio = page.locator("#probe-formats .format-row input[value='137']");
    await secondRadio.check();
    check(await secondRadio.isChecked(), "ikinci format satiri secildi (137)");
    await page.click("#probe-download");
    await page.waitForFunction(() => window.__hydraCalls.add.length > 0, null, { timeout: 10_000 });
    const addCall = await page.evaluate(() => window.__hydraCalls.add[0]);
    check(addCall.url === PROBE_URL, `api.add dogru url ile cagrildi (${addCall.url})`);
    check(addCall.format === "137", `api.add dogru format ile cagrildi (${addCall.format})`);
    check(addCall.media === true, "api.add medya bayragi ile cagrildi");
    await page.waitForSelector("#probe-sheet", { state: "hidden", timeout: 10_000 });
    ok("indirme sonrasi inceleme paneli kapandi");

    // --- 4-hls. HLS varyant secimi ------------------------------------------
    // Mock probe master playlist icin varyant formats'i dondurur; ilk satir
    // (en yuksek bant) secili gelir. Ikinci varyant secilip Incele ile
    // indirilirse `api.add` govdesinde `format` secilen varyant adresi
    // olmali ve `media` gitmemeli (HLS motoru bizimki).
    await page.fill("#url-input", HLS_URL);
    await page.click("#probe-btn");
    await page.waitForSelector("#probe-sheet:not([hidden])", { timeout: 20_000 });
    await page.waitForSelector("#probe-formats .format-row", { timeout: 20_000 });
    check((await page.locator("#probe-formats .format-row").count()) === 2, "HLS varyant satiri sayisi 2");
    check(
      await page.locator("#probe-formats .format-row").first().locator("input[type=radio]").isChecked(),
      "HLS'te ilk varyant (en yuksek bant) secili",
    );
    await page.locator("#probe-formats .format-row").nth(1).locator("input[type=radio]").check();
    const beforeHlsAdd = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.click("#probe-download");
    await page.waitForFunction(
      (before) => window.__hydraCalls.add.length > before,
      beforeHlsAdd,
      { timeout: 10_000 },
    );
    const hlsAdd = await page.evaluate(() => window.__hydraCalls.add.at(-1));
    check(hlsAdd.url === HLS_URL, `HLS api.add dogru url ile cagrildi (${hlsAdd.url})`);
    check(
      hlsAdd.format === HLS_VARIANT_720,
      `HLS secilen varyant adresi format olarak gitti (${hlsAdd.format})`,
    );
    check(hlsAdd.media === undefined, "HLS api.add media bayragisiz cagrildi");
    await page.waitForSelector("#probe-sheet", { state: "hidden", timeout: 10_000 });
    ok("HLS varyant secimiyle indirme gonderildi");

    // --- 4-dash. DASH temsil secimi ------------------------------------------
    // Mock probe MPD icin `dash:` semali temsil formats'i dondurur; ilk satir
    // (en yuksek bant) secili gelir. Ikinci temsil secilip Incele ile
    // indirilirse `api.add` govdesinde `format` secilen temsil kimligi
    // olmali ve `media` gitmemeli (DASH motoru bizimki).
    await page.fill("#url-input", DASH_URL);
    await page.click("#probe-btn");
    await page.waitForSelector("#probe-sheet:not([hidden])", { timeout: 20_000 });
    await page.waitForSelector("#probe-formats .format-row", { timeout: 20_000 });
    check((await page.locator("#probe-formats .format-row").count()) === 2, "DASH temsil satiri sayisi 2");
    check(
      await page.locator("#probe-formats .format-row").first().locator("input[type=radio]").isChecked(),
      "DASH'te ilk temsil (en yuksek bant) secili",
    );
    await page.locator(`#probe-formats .format-row input[value='${DASH_REP_360}']`).check();
    const beforeDashAdd = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.click("#probe-download");
    await page.waitForFunction(
      (before) => window.__hydraCalls.add.length > before,
      beforeDashAdd,
      { timeout: 10_000 },
    );
    const dashAdd = await page.evaluate(() => window.__hydraCalls.add.at(-1));
    check(dashAdd.url === DASH_URL, `DASH api.add dogru url ile cagrildi (${dashAdd.url})`);
    check(
      dashAdd.format === DASH_REP_360,
      `DASH secilen temsil kimligi format olarak gitti (${dashAdd.format})`,
    );
    check(dashAdd.media === undefined, "DASH api.add media bayragisiz cagrildi");
    await page.waitForSelector("#probe-sheet", { state: "hidden", timeout: 10_000 });
    ok("DASH temsil secimiyle indirme gonderildi");

    // --- 4b. Torrent: dosya listesi ve secim -------------------------------
    await page.fill("#url-input", TORRENT_URL);
    await page.click("#probe-btn");
    await page.waitForSelector("#probe-sheet:not([hidden])", { timeout: 20_000 });
    await page.waitForSelector("#probe-files .file-row", { timeout: 20_000 });

    const fileRows = page.locator("#probe-files .file-row");
    check((await fileRows.count()) === 3, `torrent dosya satiri sayisi 3 (${await fileRows.count()})`);
    const fileHead = (await page.locator("#probe-files .files-head").textContent()).replace(/\s+/g, " ").trim();
    check(fileHead.includes("3/3"), `dosya ozeti '3/3' diyor ('${fileHead}')`);
    check((await page.locator("#probe-files input:checked").count()) === 3, "baslangicta tum dosyalar secili");

    // Ortadaki dosyayi kapat -> ozet 2/3 olmali.
    await fileRows.nth(1).locator("input").uncheck();
    const fileHead2 = (await page.locator("#probe-files .files-head").textContent()).replace(/\s+/g, " ").trim();
    check(fileHead2.includes("2/3"), `kismi secim ozeti 2/3 ('${fileHead2}')`);
    check((await page.locator("#probe-files .file-row.on").count()) === 2, "secilmeyen satir isaretsiz");
    await shot("02b-probe-torrent-files.png");

    const beforeTorrentAdd = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.click("#probe-download");
    await page.waitForFunction(
      (before) => window.__hydraCalls.add.length > before,
      beforeTorrentAdd,
      { timeout: 10_000 },
    );
    const torrentAdd = await page.evaluate(() => window.__hydraCalls.add.at(-1));
    check(
      JSON.stringify(torrentAdd.files) === JSON.stringify([0, 2]),
      `api.add secilen dosyalari gonderdi (${JSON.stringify(torrentAdd.files)})`,
    );

    // "Tumu" dugmesi secimi geri alir.
    await page.waitForSelector("#probe-sheet", { state: "hidden", timeout: 10_000 });
    await page.fill("#url-input", TORRENT_URL);
    await page.click("#probe-btn");
    await page.waitForSelector("#probe-files .file-row", { timeout: 20_000 });
    await page.click("#probe-files [data-files='none']");
    const noneHead = (await page.locator("#probe-files .files-head").textContent()).replace(/\s+/g, " ").trim();
    check(noneHead.includes("0/3"), `'Hicbiri' tumunu kaldirdi ('${noneHead}')`);
    await page.click("#probe-files [data-files='all']");
    check((await page.locator("#probe-files input:checked").count()) === 3, "'Tumu' secimi geri getirdi");
    await page.keyboard.press("Escape");
    await page.waitForSelector("#probe-sheet", { state: "hidden", timeout: 10_000 });

    // --- 4b-race. Liste gelmeden Indir kapali (yaris) ----------------------
    // Mock liste 900 ms gecikir: panel acilisinda Indir disabled olmali ve
    // click/Enter denemesi bile `api.add` cagirmamali. Liste gelince secim
    // + Indir calismali (`files=undefined` yalniz loaded+hepsi seciliyken).
    await page.evaluate(() => {
      window.__hydraMock.torrentFiles = { delayMs: 900 };
    });
    const beforeRace = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.fill("#url-input", TORRENT_URL);
    await page.click("#probe-btn");
    await page.waitForSelector("#probe-sheet:not([hidden])", { timeout: 20_000 });
    check(await page.locator("#probe-download").isDisabled(), "liste yuklenirken Indir kapali");
    check(
      (await page.evaluate(() => document.activeElement?.id)) !== "probe-download",
      "odak Indir dugmesinde degil (data-autofocus kaldirildi)",
    );
    check(
      ((await page.locator("#probe-files").textContent()) ?? "").includes("okunuyor"),
      "yukleniyor aciklamasi gorunur",
    );
    // Disabled dugmeye JS click + odak denemesi + Enter: hicbiri indirmemeli.
    await page.evaluate(() => {
      document
        .querySelector("#probe-download")
        ?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    await page.locator("#probe-filename").focus();
    await page.keyboard.press("Enter");
    await page.waitForTimeout(250);
    check(
      (await page.evaluate(() => window.__hydraCalls.add.length)) === beforeRace,
      "liste gelmeden api.add cagrilmadi (click/odak/Enter denemesi)",
    );
    check(await page.locator("#probe-sheet").isVisible(), "panel hala acik (yanlislikla indirilmedi)");

    await page.waitForSelector("#probe-files .file-row", { timeout: 20_000 });
    check(await page.locator("#probe-download").isEnabled(), "liste gelince Indir acildi");
    await page.evaluate(() => {
      window.__hydraMock.torrentFiles = null;
    });
    await page.locator("#probe-files .file-row").nth(1).locator("input").uncheck();
    await page.click("#probe-download");
    await page.waitForFunction((before) => window.__hydraCalls.add.length > before, beforeRace, {
      timeout: 10_000,
    });
    const raceAdd = await page.evaluate(() => window.__hydraCalls.add.at(-1));
    check(
      JSON.stringify(raceAdd.files) === JSON.stringify([0, 2]),
      `liste sonrasi secimle indirildi (${JSON.stringify(raceAdd.files)})`,
    );
    await page.waitForSelector("#probe-sheet", { state: "hidden", timeout: 10_000 });

    // --- 4b-race-err. Liste hatasinda Indir kapali + aciklama ---------------
    await page.evaluate(() => {
      window.__hydraMock.torrentFiles = { error: true };
    });
    const beforeErr = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.fill("#url-input", TORRENT_URL);
    await page.click("#probe-btn");
    await page.waitForSelector("#probe-sheet:not([hidden])", { timeout: 20_000 });
    await page.waitForFunction(
      () =>
        (document.querySelector("#probe-files")?.textContent ?? "").includes(
          "Dosya listesi alınamadığı için İndir kapalı",
        ),
      null,
      { timeout: 20_000 },
    );
    check(await page.locator("#probe-download").isDisabled(), "liste hatasinda Indir kapali");
    check(
      ((await page.locator("#probe-files").textContent()) ?? "").includes("Dosya listesi alınamadı"),
      "hata aciklamasi gorunur",
    );
    await page.evaluate(() => {
      document
        .querySelector("#probe-download")
        ?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    await page.waitForTimeout(250);
    check(
      (await page.evaluate(() => window.__hydraCalls.add.length)) === beforeErr,
      "hata durumunda api.add cagrilmadi",
    );
    await page.evaluate(() => {
      window.__hydraMock.torrentFiles = null;
    });
    await page.keyboard.press("Escape");
    await page.waitForSelector("#probe-sheet", { state: "hidden", timeout: 10_000 });

    // --- 4b-race-empty. Bos listede Indir kapali + aciklama -----------------
    await page.evaluate(() => {
      window.__hydraMock.torrentFiles = { empty: true };
    });
    const beforeEmpty = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.fill("#url-input", TORRENT_URL);
    await page.click("#probe-btn");
    await page.waitForSelector("#probe-sheet:not([hidden])", { timeout: 20_000 });
    await page.waitForFunction(
      () =>
        (document.querySelector("#probe-files")?.textContent ?? "").includes(
          "indirilecek dosya bulunamadı",
        ),
      null,
      { timeout: 20_000 },
    );
    check(await page.locator("#probe-download").isDisabled(), "bos listede Indir kapali");
    await page.evaluate(() => {
      document
        .querySelector("#probe-download")
        ?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    await page.waitForTimeout(250);
    check(
      (await page.evaluate(() => window.__hydraCalls.add.length)) === beforeEmpty,
      "bos listede api.add cagrilmadi",
    );
    await page.evaluate(() => {
      window.__hydraMock.torrentFiles = null;
    });
    await page.keyboard.press("Escape");
    await page.waitForSelector("#probe-sheet", { state: "hidden", timeout: 10_000 });

    // --- 4b-direct. Dogrudan Ekle torrent'te Incele acar --------------------
    const beforeDirect = await page.evaluate(() => window.__hydraCalls.add.length);
    const beforeDirectProbe = await page.evaluate(() => window.__hydraCalls.probe.length);
    await page.fill("#url-input", TORRENT_URL);
    await page.click("#add-btn");
    await page.waitForSelector("#probe-sheet:not([hidden])", { timeout: 20_000 });
    check(
      (await page.evaluate(() => window.__hydraCalls.add.length)) === beforeDirect,
      "dogrudan Ekle (magnet) api.add cagirmadi",
    );
    check(
      (await page.evaluate(() => window.__hydraCalls.probe.length)) > beforeDirectProbe,
      "dogrudan Ekle probe/Incele yoluna gitti",
    );
    await page.waitForSelector("#probe-files .file-row", { timeout: 20_000 });
    check(
      (await page.locator("#url-input").inputValue()) === TORRENT_URL,
      "yonlendirmede girdi temizlenmedi",
    );
    await page.keyboard.press("Escape");
    await page.waitForSelector("#probe-sheet", { state: "hidden", timeout: 10_000 });

    await page.fill("#url-input", "https://ornek.test/arsiv.torrent");
    await page.click("#add-btn");
    await page.waitForSelector("#probe-sheet:not([hidden])", { timeout: 20_000 });
    check(
      (await page.evaluate(() => window.__hydraCalls.add.length)) === beforeDirect,
      "dogrudan Ekle (.torrent) api.add cagirmadi",
    );
    await page.keyboard.press("Escape");
    await page.waitForSelector("#probe-sheet", { state: "hidden", timeout: 10_000 });

    // --- 4b. Toplu ice aktarma --------------------------------------------
    const beforeBulk = await page.evaluate(() => window.__hydraCalls.add.length);
    // Toplu iceri aktarma Secenekler menusunde: once menuyu ac.
    await page.click("#options-btn");
    await page.waitForSelector("#options-pop:not([hidden])", { timeout: 5_000 });
    await page.click("#bulk-btn");
    await page.waitForSelector("#bulk-sheet:not([hidden])", { timeout: 10_000 });
    ok("toplu pencere acildi");
    check(
      (await page.getAttribute("#bulk-sheet", "role")) === "dialog" &&
        (await page.getAttribute("#bulk-sheet", "aria-modal")) === "true",
      "toplu ice aktarma penceresi de modal olarak isaretli",
    );
    check(
      await page.evaluate(() => document.activeElement?.closest("#bulk-sheet") !== null),
      "toplu pencerede odak iceride basladi",
    );

    await page.fill(
      "#bulk-text",
      [
        "https://ornek.test/a.zip",
        "<https://ornek.test/b.zip>,",
        "https://ornek.test/a.zip", // yinelenen
        "bu satir baglanti degil",
        "magnet:?xt=urn:btih:abc&dn=ornek",
      ].join("\n"),
    );
    await page.waitForFunction(
      () => (document.querySelector("#bulk-summary")?.textContent ?? "").includes("3 bağlantı hazır"),
      null,
      { timeout: 10_000 },
    );
    const bulkSummary = (await page.locator("#bulk-summary").textContent()) ?? "";
    check(bulkSummary.includes("1 yinelenen atlandı"), `yinelenen sayildi ('${bulkSummary.trim()}')`);
    check(await page.locator("#bulk-rejected").isVisible(), "baglanti olmayan satir uyarida gorunuyor");
    await shot("02b-bulk.png");

    await page.click("#bulk-add");
    await page.waitForFunction(
      (before) => window.__hydraCalls.add.length === before + 3,
      beforeBulk,
      { timeout: 30_000 },
    );
    const bulkCalls = await page.evaluate((before) => window.__hydraCalls.add.slice(before), beforeBulk);
    check(
      JSON.stringify(bulkCalls.map((call) => call.url)) ===
        JSON.stringify(["https://ornek.test/a.zip", "https://ornek.test/b.zip", "magnet:?xt=urn:btih:abc&dn=ornek"]),
      `3 baglanti sirayla mock'a gitti (${bulkCalls.map((c) => c.url).join(", ")})`,
    );
    await page.waitForSelector("#bulk-sheet", { state: "hidden", timeout: 10_000 });
    ok("toplu ekleme sonrasi pencere kapandi");
    check(
      (await page.evaluate(() => document.activeElement?.id)) === "options-btn",
      "toplu pencereden sonra odak '#options-btn' dugmesine dondu (bulk artik menude)",
    );

    // --- 4c. Ekleme cubugunda klasor secimi (Secenekler menusu) ------------
    // Secilen klasor API'ye `dir` olarak gitmeli; iptal edilince onceki secim
    // korunmali (bosaltilmamali). Tur/klasor artik menude: once onu ac.
    await page.evaluate(() => {
      globalThis.__hydraDialog = { open: "/tmp/ornek-klasor" };
    });
    await page.click("#options-btn");
    await page.waitForSelector("#options-pop:not([hidden])", { timeout: 5_000 });
    const fallbackDir = await page.locator("#target-dir-label").inputValue();
    check(fallbackDir.length > 0, `varsayilan klasor gorunuyor (${fallbackDir})`);
    await page.click("#target-dir-btn");
    await page.waitForFunction(
      () => (document.querySelector("#target-dir-label")?.value ?? "") === "/tmp/ornek-klasor",
      null,
      { timeout: 10_000 },
    );
    check(
      (await page.locator("#target-dir-label").inputValue()) === "/tmp/ornek-klasor",
      "secim alana yansidi",
    );
    check(
      (await page.locator("#options-label").textContent()) === "ornek-klasor",
      "secenekler dugmesi secilen klasorun adini gosteriyor",
    );
    await page.keyboard.press("Escape");
    await page.click("body", { position: { x: 5, y: 300 } });

    const beforeFormAdd = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.fill("#url-input", "https://ornek.test/a.zip");
    await page.click("#add-btn");
    await page.waitForFunction(
      (before) => window.__hydraCalls.add.length > before,
      beforeFormAdd,
      { timeout: 10_000 },
    );
    const sent = await page.evaluate(() => window.__hydraCalls.add.at(-1));
    check(sent.dir === "/tmp/ornek-klasor", `klasor API'ye gitti (${sent.dir})`);

    // Iptal: deger korunur.
    await page.evaluate(() => {
      globalThis.__hydraDialog = { open: null };
    });
    await page.click("#options-btn");
    await page.waitForSelector("#options-pop:not([hidden])", { timeout: 5_000 });
    await page.click("#target-dir-btn");
    await page.waitForTimeout(200);
    check(
      (await page.locator("#target-dir-label").inputValue()) === "/tmp/ornek-klasor",
      "iptal edilince secim korunur",
    );
    await page.click("body", { position: { x: 5, y: 300 } });

    // Inceleme paneli de ayni klasoru gostermeli ve gondermeli (alan artik yalan soylemiyor).
    await page.fill("#url-input", "https://ornek.test/b.zip");
    await page.click("#probe-btn");
    await page.waitForSelector("#probe-sheet:not([hidden])", { timeout: 20_000 });
    check(
      (await page.locator("#probe-dir").inputValue()) === "/tmp/ornek-klasor",
      "inceleme paneli secilen klasoru gosteriyor",
    );

    await page.evaluate(() => {
      globalThis.__hydraDialog = { open: "/tmp/ikinci-klasor" };
    });
    await page.click("#probe-dir-change");
    await page.waitForFunction(
      () => (document.querySelector("#probe-dir")?.value ?? "") === "/tmp/ikinci-klasor",
      null,
      { timeout: 10_000 },
    );
    check(
      (await page.locator("#target-dir-label").inputValue()) === "/tmp/ikinci-klasor",
      "inceleme panelinden degistirince secim guncellendi",
    );

    const beforeProbeAdd = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.click("#probe-download");
    await page.waitForFunction(
      (before) => window.__hydraCalls.add.length > before,
      beforeProbeAdd,
      { timeout: 10_000 },
    );
    const probeSent = await page.evaluate(() => window.__hydraCalls.add.at(-1));
    check(
      probeSent.dir === "/tmp/ikinci-klasor",
      `inceleme paneli klasoru API'ye gonderdi (${probeSent.dir})`,
    );
    await page.waitForSelector("#probe-sheet", { state: "hidden", timeout: 10_000 });

    // --- 4d. Indirme-basi secenekler (Secenekler popover'i) -----------------
    // Bos alan gonderilmez (kusursuzluk: kuresel ayar aynen kalir); dolu 6 alan
    // dogrudan Ekle'de de Incele uzerinden de `api.add` yukune gider; bozuk
    // baslik satiri gonderimi durdurur + toast gosterir (sessiz drop yok).
    const optKeys = ["speedLimitKbps", "connections", "startPaused", "notBefore", "headers", "proxyUrl"];

    // (b) Bos secenekler: hicbir alan yukte olmamali.
    const beforeOptEmpty = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.fill("#url-input", "https://ornek.test/bos.zip");
    await page.click("#add-btn");
    await page.waitForFunction(
      (before) => window.__hydraCalls.add.length > before,
      beforeOptEmpty,
      { timeout: 10_000 },
    );
    // Mock çağrıyı senkron kaydeder ama geç çözer (60ms); başarı sonrası
    // sıfırlama (U6) o çözümde olur. Sonraki doldurma yarışmasın diye
    // `busy` kalkana kadar bekle.
    await page.waitForFunction(
      () => !document.querySelector("#add-btn")?.classList.contains("busy"),
      null,
      { timeout: 10_000 },
    );
    const emptySent = await page.evaluate(() => window.__hydraCalls.add.at(-1));
    check(
      optKeys.every((key) => !(key in emptySent)),
      `bos secenekler yukte yok (${optKeys.filter((k) => k in emptySent).join(",") || "temiz"})`,
    );

    // (a) Altisi da dolu: hiz + baglanti + duraklat + zaman + ozel proxy + basliklar.
    await page.click("#options-btn");
    await page.waitForSelector("#options-pop:not([hidden])", { timeout: 5_000 });
    await page.fill("#opt-speed", "512");
    await page.fill("#opt-connections", "4");
    await page.locator("label.switch:has(#opt-start-paused)").click();
    await page.fill("#opt-not-before", "2026-12-20T02:00");
    await page.selectOption("#opt-proxy-mode", "custom");
    await page.fill("#opt-proxy", "http://127.0.0.1:8080");
    await page.fill("#opt-headers", "User-Agent: HydraTest/1.0\nX-Imza: a:b");
    check(await page.locator("#opt-start-paused").isChecked(), "duraklatma kutusu isaretli");
    await page.click("body", { position: { x: 5, y: 300 } });
    await page.waitForSelector("#options-pop", { state: "hidden", timeout: 5_000 });

    const beforeOpt = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.fill("#url-input", "https://ornek.test/opt.zip");
    await page.click("#add-btn");
    await page.waitForFunction(
      (before) => window.__hydraCalls.add.length > before,
      beforeOpt,
      { timeout: 10_000 },
    );
    await page.waitForFunction(
      () => !document.querySelector("#add-btn")?.classList.contains("busy"),
      null,
      { timeout: 10_000 },
    );
    const optSent = await page.evaluate(() => window.__hydraCalls.add.at(-1));
    const expectedNotBefore = await page.evaluate(() => new Date("2026-12-20T02:00").toISOString());
    check(optSent.speedLimitKbps === 512, `hiz limiti yukte (${optSent.speedLimitKbps})`);
    check(optSent.connections === 4, `baglanti sayisi yukte (${optSent.connections})`);
    check(optSent.startPaused === true, `duraklat baslat yukte (${optSent.startPaused})`);
    check(
      optSent.notBefore === expectedNotBefore,
      `baslangic zamani RFC3339 yukte (${optSent.notBefore})`,
    );
    check(
      optSent.proxyUrl === "http://127.0.0.1:8080",
      `ozel proxy yukte (${optSent.proxyUrl})`,
    );
    check(
      optSent.headers?.["User-Agent"] === "HydraTest/1.0" &&
        optSent.headers?.["X-Imza"] === "a:b",
      `ek basliklar cozumlenip yukte (${JSON.stringify(optSent.headers)})`,
    );
    await shot("02c-add-options.png");

    // (c) Gecersiz baslik satiri: basarili Ekle (a) sonrasi alanlar U6 ile
    // sifirlanmistir; yeniden doldurulur, bozuk satir `api.add` cagirmaz,
    // hata toast'ta gorunur ve degerler korunur (basarisiz yol sifirlamaz).
    await page.click("#options-btn");
    await page.waitForSelector("#options-pop:not([hidden])", { timeout: 5_000 });
    check(
      (await page.locator("#opt-speed").inputValue()) === "",
      "U6: basarili Ekle sonrasi hiz sifirlandi",
    );
    check(
      (await page.locator("#opt-connections").inputValue()) === "",
      "U6: basarili Ekle sonrasi baglanti sifirlandi",
    );
    check(
      !(await page.locator("#opt-start-paused").isChecked()),
      "U6: basarili Ekle sonrasi duraklatma sifirlandi",
    );
    check(
      (await page.locator("#opt-not-before").inputValue()) === "",
      "U6: basarili Ekle sonrasi baslama zamani sifirlandi",
    );
    check(
      (await page.locator("#opt-proxy-mode").inputValue()) === "global",
      "U6: basarili Ekle sonrasi proxy modu sifirlandi",
    );
    check(
      (await page.locator("#opt-proxy").inputValue()) === "",
      "U6: basarili Ekle sonrasi proxy metni sifirlandi",
    );
    check(
      (await page.locator("#opt-headers").inputValue()) === "",
      "U6: basarili Ekle sonrasi basliklar sifirlandi",
    );
    await page.fill("#opt-speed", "512");
    await page.fill("#opt-connections", "4");
    await page.locator("label.switch:has(#opt-start-paused)").click();
    await page.fill("#opt-not-before", "2026-12-20T02:00");
    await page.selectOption("#opt-proxy-mode", "custom");
    await page.fill("#opt-proxy", "http://127.0.0.1:8080");
    await page.fill("#opt-headers", "Basliksiz satir");
    await page.click("body", { position: { x: 5, y: 300 } });
    const beforeBadHeader = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.fill("#url-input", "https://ornek.test/opt2.zip");
    await page.click("#add-btn");
    await page.waitForTimeout(400);
    check(
      (await page.evaluate(() => window.__hydraCalls.add.length)) === beforeBadHeader,
      "gecersiz baslik satiri api.add cagirmadi (gonderim durdu)",
    );
    check(
      await page.evaluate(() =>
        [...document.querySelectorAll("#toasts > *")].some((el) =>
          (el.textContent ?? "").includes("Ek başlık satırı"),
        ),
      ),
      "gecersiz baslik hatasi toast'ta gorunuyor",
    );

    // (d) Incele uzerinden indirme de ayni secenekleri tasir; proxy modu bu
    // kez "Yok" -> `proxyUrl: ""` gider (bu indirmede proxy kapali).
    await page.click("#options-btn");
    await page.waitForSelector("#options-pop:not([hidden])", { timeout: 5_000 });
    await page.fill("#opt-headers", "User-Agent: HydraTest/1.0");
    await page.selectOption("#opt-proxy-mode", "none");
    await page.click("body", { position: { x: 5, y: 300 } });

    await page.fill("#url-input", PROBE_URL);
    await page.click("#probe-btn");
    await page.waitForSelector("#probe-sheet:not([hidden])", { timeout: 20_000 });
    await page.waitForSelector("#probe-formats .format-row", { timeout: 20_000 });
    const beforeInspectOpt = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.click("#probe-download");
    await page.waitForFunction(
      (before) => window.__hydraCalls.add.length > before,
      beforeInspectOpt,
      { timeout: 10_000 },
    );
    const inspectSent = await page.evaluate(() => window.__hydraCalls.add.at(-1));
    check(inspectSent.speedLimitKbps === 512, `incele: hiz limiti yukte (${inspectSent.speedLimitKbps})`);
    check(inspectSent.connections === 4, `incele: baglanti sayisi yukte (${inspectSent.connections})`);
    check(inspectSent.startPaused === true, `incele: duraklat baslat yukte (${inspectSent.startPaused})`);
    check(
      inspectSent.notBefore === expectedNotBefore,
      `incele: baslangic zamani yukte (${inspectSent.notBefore})`,
    );
    check(inspectSent.proxyUrl === "", `incele: proxy yok modu bos metin gitti (${JSON.stringify(inspectSent.proxyUrl)})`);
    check(
      inspectSent.headers?.["User-Agent"] === "HydraTest/1.0",
      `incele: ek basliklar yukte (${JSON.stringify(inspectSent.headers)})`,
    );
    await page.waitForSelector("#probe-sheet", { state: "hidden", timeout: 10_000 });

    // Temizlik: alanlari bosalt ki sonraki senaryolar etkilenmesin.
    await page.click("#options-btn");
    await page.waitForSelector("#options-pop:not([hidden])", { timeout: 5_000 });
    await page.fill("#opt-speed", "");
    await page.fill("#opt-connections", "");
    if (await page.locator("#opt-start-paused").isChecked()) {
      await page.locator("label.switch:has(#opt-start-paused)").click();
    }
    await page.fill("#opt-not-before", "");
    await page.selectOption("#opt-proxy-mode", "global");
    await page.fill("#opt-headers", "");
    if (await page.locator("#opt-keep").isChecked()) {
      await page.locator("label.switch:has(#opt-keep)").click();
    }
    await page.click("body", { position: { x: 5, y: 300 } });
    ok("indirme-basi secenek senaryolari temizlendi");

    // --- 4e. U6: basarili indirme sonrasi sifirlama / "koru" / hata yolu ----
    const readOptFields = () =>
      page.evaluate(() => ({
        speed: document.querySelector("#opt-speed")?.value ?? "",
        connections: document.querySelector("#opt-connections")?.value ?? "",
        startPaused: document.querySelector("#opt-start-paused")?.checked ?? false,
        notBefore: document.querySelector("#opt-not-before")?.value ?? "",
        proxyMode: document.querySelector("#opt-proxy-mode")?.value ?? "",
        proxy: document.querySelector("#opt-proxy")?.value ?? "",
        headers: document.querySelector("#opt-headers")?.value ?? "",
        keep: document.querySelector("#opt-keep")?.checked ?? false,
        kind: document.querySelector("#kind-select")?.value ?? "",
      }));
    const openOptionsPop = async () => {
      await page.click("#options-btn");
      await page.waitForSelector("#options-pop:not([hidden])", { timeout: 5_000 });
    };
    const closeOptionsPop = async () => {
      await page.click("body", { position: { x: 5, y: 300 } });
      await page.waitForSelector("#options-pop", { state: "hidden", timeout: 5_000 });
    };

    // (a) Secenekli basarili dogrudan Ekle: yuk secenekleri icerir, alanlar
    // sifirlanir; tur (kind) kalici oldugu icin korunur.
    await openOptionsPop();
    check(!(await page.locator("#opt-keep").isChecked()), "U6(a): 'Seçenekleri koru' varsayilan kapali");
    await page.fill("#opt-speed", "777");
    await page.fill("#opt-connections", "3");
    await page.locator("label.switch:has(#opt-start-paused)").click();
    await page.fill("#opt-not-before", "2026-12-20T02:00");
    await page.selectOption("#opt-proxy-mode", "none");
    await page.fill("#opt-headers", "X-A5: 1");
    await page.selectOption("#kind-select", "file");
    await closeOptionsPop();
    const beforeA5Reset = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.fill("#url-input", "https://ornek.test/a5-reset.zip");
    await page.click("#add-btn");
    await page.waitForFunction((b) => window.__hydraCalls.add.length > b, beforeA5Reset, { timeout: 10_000 });
    const a5Sent = await page.evaluate(() => window.__hydraCalls.add.at(-1));
    check(a5Sent.speedLimitKbps === 777, `U6(a): hiz yukteydi (${a5Sent.speedLimitKbps})`);
    check(a5Sent.headers?.["X-A5"] === "1", `U6(a): basliklar yukteydi (${JSON.stringify(a5Sent.headers)})`);
    check(a5Sent.proxyUrl === "", "U6(a): proxy yok modu yukteydi");
    await page.waitForTimeout(200);
    await openOptionsPop();
    const afterReset = await readOptFields();
    check(
      afterReset.speed === "" && afterReset.connections === "" && !afterReset.startPaused &&
        afterReset.notBefore === "" && afterReset.proxyMode === "global" && afterReset.proxy === "" &&
        afterReset.headers === "" && !afterReset.keep,
      `U6(a): basarili Ekle sonrasi tum alanlar sifirlandi (${JSON.stringify(afterReset)})`,
    );
    check(afterReset.kind === "file", "U6(a): tur secimi sifirlanmadi (kalici)");
    await page.selectOption("#kind-select", "auto");
    await closeOptionsPop();

    // (b) "Seçenekleri koru" acikken basarili Ekle: alanlar kalir.
    await openOptionsPop();
    await page.fill("#opt-speed", "888");
    await page.fill("#opt-headers", "X-Koru: evet");
    await page.locator("label.switch:has(#opt-keep)").click();
    check(await page.locator("#opt-keep").isChecked(), "U6(b): koru kutusu isaretlendi");
    await closeOptionsPop();
    const beforeA5Keep = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.fill("#url-input", "https://ornek.test/a5-keep.zip");
    await page.click("#add-btn");
    await page.waitForFunction((b) => window.__hydraCalls.add.length > b, beforeA5Keep, { timeout: 10_000 });
    const keepSent = await page.evaluate(() => window.__hydraCalls.add.at(-1));
    check(keepSent.speedLimitKbps === 888, `U6(b): hiz yukteydi (${keepSent.speedLimitKbps})`);
    await page.waitForTimeout(200);
    await openOptionsPop();
    const afterKeep = await readOptFields();
    check(
      afterKeep.speed === "888" && afterKeep.headers === "X-Koru: evet" && afterKeep.keep,
      `U6(b): koru acikken alanlar kaldi (${JSON.stringify(afterKeep)})`,
    );
    await page.locator("label.switch:has(#opt-keep)").click();
    await page.fill("#opt-speed", "");
    await page.fill("#opt-headers", "");
    await closeOptionsPop();

    // (c) Basarisiz add: alanlar + URL korunur (duzeltip tekrar deneme yolu).
    await openOptionsPop();
    await page.fill("#opt-speed", "999");
    await page.fill("#opt-headers", "X-Hata: kal");
    await closeOptionsPop();
    await page.evaluate(() => {
      window.__hydraMock.addError = true;
    });
    const beforeA5Fail = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.fill("#url-input", "https://ornek.test/a5-fail.zip");
    await page.click("#add-btn");
    await page.waitForFunction((b) => window.__hydraCalls.add.length > b, beforeA5Fail, { timeout: 10_000 });
    await page.waitForFunction(
      () => [...document.querySelectorAll("#toasts > *")].some((el) => (el.textContent ?? "").includes("mock ekleme hatası")),
      null,
      { timeout: 10_000 },
    );
    await page.evaluate(() => {
      window.__hydraMock.addError = false;
    });
    check(
      (await page.locator("#url-input").inputValue()) === "https://ornek.test/a5-fail.zip",
      "U6(c): basarisiz add URL'yi de korudu",
    );
    await openOptionsPop();
    const afterFail = await readOptFields();
    check(
      afterFail.speed === "999" && afterFail.headers === "X-Hata: kal",
      `U6(c): basarisiz add alanlari korudu (${JSON.stringify(afterFail)})`,
    );
    await page.fill("#opt-speed", "");
    await page.fill("#opt-headers", "");
    await closeOptionsPop();
    await page.fill("#url-input", "");

    // (d) Incele yoluyla basarili indirme: alanlar sifirlanir.
    await openOptionsPop();
    await page.fill("#opt-speed", "555");
    await page.fill("#opt-connections", "2");
    await page.fill("#opt-headers", "X-Incele: 1");
    await closeOptionsPop();
    await page.fill("#url-input", PROBE_URL);
    await page.click("#probe-btn");
    await page.waitForSelector("#probe-sheet:not([hidden])", { timeout: 20_000 });
    await page.waitForSelector("#probe-formats .format-row", { timeout: 20_000 });
    const beforeA5Inspect = await page.evaluate(() => window.__hydraCalls.add.length);
    await page.click("#probe-download");
    await page.waitForFunction((b) => window.__hydraCalls.add.length > b, beforeA5Inspect, { timeout: 10_000 });
    const inspectA5Sent = await page.evaluate(() => window.__hydraCalls.add.at(-1));
    check(inspectA5Sent.speedLimitKbps === 555, `U6(d): hiz incele yukundeydi (${inspectA5Sent.speedLimitKbps})`);
    check(inspectA5Sent.headers?.["X-Incele"] === "1", `U6(d): basliklar incele yukundeydi (${JSON.stringify(inspectA5Sent.headers)})`);
    await page.waitForSelector("#probe-sheet", { state: "hidden", timeout: 10_000 });
    await page.waitForTimeout(200);
    await openOptionsPop();
    const afterInspect = await readOptFields();
    check(
      afterInspect.speed === "" && afterInspect.connections === "" && afterInspect.headers === "",
      `U6(d): incele basarisi sonrasi alanlar sifirlandi (${JSON.stringify(afterInspect)})`,
    );
    await closeOptionsPop();
    ok("U6 senaryolari (a)-(d) tamam");

    // --- 5. Ayarlar --------------------------------------------------------
    await page.click("#settings-btn");
    await page.waitForSelector("#settings-drawer:not([hidden])", { timeout: 20_000 });
    await page.waitForFunction(
      () => {
        const input = document.querySelector("#set-dir");
        return input instanceof HTMLInputElement && input.value.trim().length > 0;
      },
      null,
      { timeout: 20_000 },
    );

    const expected = await page.evaluate(() => window.__hydraMock.settings);
    const dirValue = (await page.locator("#set-dir").inputValue()).trim();
    check(dirValue === expected.downloadDir, `#set-dir mock ayariyla dolu (${dirValue})`);
    check((await page.locator("#set-web").isChecked()) === expected.webEnabled, "#set-web mock ayariyla uyumlu");
    check(
      (await page.locator("#set-notify").isChecked()) === expected.notifyOnFinish,
      "#set-notify mock ayariyla uyumlu",
    );
    check(
      (await page.locator("#set-update-check").isChecked()) === true,
      "#set-update-check varsayilan acik",
    );
    check(
      (await page.locator("#set-clipboard-watch").isChecked()) === false,
      "#set-clipboard-watch varsayilan kapali",
    );
    check(
      (await page.locator("#set-schedule-start").inputValue()) === "",
      "#set-schedule-start bos geliyor (kisit yok)",
    );
    console.log(
      `[debug] after fill: start=${JSON.stringify(await page.locator("#set-schedule-start").inputValue())} end=${JSON.stringify(await page.locator("#set-schedule-end").inputValue())}`,
    );
    // Masaustu girdisi opacity:0/pointer-events:none; sarmalayan etiket tiklanir.
    await page.locator("label.switch:has(#set-update-check)").click();
    await page.locator("label.switch:has(#set-clipboard-watch)").click();
    check(
      (await page.locator("#set-update-check").isChecked()) === false,
      "#set-update-check etiketle kapatildi",
    );
    check(
      (await page.locator("#set-proxy").inputValue()) === expected.proxyUrl,
      "#set-proxy mock ayariyla uyumlu",
    );
    check(
      (await page.locator("#set-web-tls").isChecked()) === expected.webTls,
      "#set-web-tls mock ayariyla uyumlu (HTTPS kapali)",
    );
    check((await page.locator("#set-web-port").inputValue()) === String(expected.webPort), "#set-web-port mock ayariyla uyumlu");
    check(
      (await page.locator("#set-concurrent").inputValue()) === String(expected.maxConcurrent),
      "#set-concurrent mock ayariyla uyumlu",
    );
    await shot("03-settings.png");

    // --- H4: kosullu token uyarisi (web acik + token bos) ------------------
    check(
      !(await page.locator("#web-token-warning").isVisible()),
      "H4: token dolu + web acikken uyari gizli (mock token'i)",
    );
    await page.fill("#set-web-token", "");
    check(
      await page.locator("#web-token-warning").isVisible(),
      "H4: web acik + token bosken uyari gorunur",
    );
    check(
      ((await page.locator("#web-token-warning").textContent()) ?? "").includes("Token belirle"),
      "H4: uyari metni dogru",
    );
    await page.fill("#set-web-token", "ev2026");
    check(
      !(await page.locator("#web-token-warning").isVisible()),
      "H4: token dolunca uyari kaybolur",
    );
    await page.fill("#set-web-token", "");
    await page.locator("label.switch:has(#set-web)").click();
    check(
      !(await page.locator("#web-token-warning").isVisible()),
      "H4: web kapaliyken token bos olsa da uyari gizli",
    );
    await page.locator("label.switch:has(#set-web)").click();
    // G5: kapalı→açık geçişinde token boşsa güvenli anahtar üretilir
    // (32 hex karakter); uyarı bu yüzden geri gelmez, üretim bildirimi görünür.
    await page.waitForFunction(
      () => /^[0-9a-f]{32}$/.test(document.querySelector("#set-web-token")?.value ?? ""),
      null,
      { timeout: 10_000 },
    );
    const generatedToken = await page.locator("#set-web-token").inputValue();
    check(
      /^[0-9a-f]{32}$/.test(generatedToken),
      `G5: web tekrar acilinca 32 karakterlik token uretildi (${generatedToken.length} karakter)`,
    );
    check(
      !(await page.locator("#web-token-warning").isVisible()),
      "G5: uretilen token ile uyari gizli kalir",
    );
    check(
      await page.locator("#web-token-generated").isVisible(),
      "G5: token uretildigi bildirimi gorunur",
    );
    check(
      ((await page.locator("#web-token-generated").textContent()) ?? "").includes("token'ı üretildi"),
      "G5: uretim bildirimi metni dogru",
    );
    // Sonraki kaydetme akisi mock varsayilaniyla devam etmeli.
    await page.fill("#set-web-token", expected.webToken);

    // --- Dil: seçim anında uygulanır, sayfa yenilenmez ---------------------
    check(
      (await page.locator("#set-language").inputValue()) === expected.language,
      `#set-language mock ayariyla dolu (${expected.language})`,
    );
    const addTextTr = (await page.locator("#add-btn").textContent()) ?? "";
    check(addTextTr.includes("Ekle"), `Turkce modda ekle dugmesi Turkce ('${addTextTr.trim()}')`);
    await page.selectOption("#set-language", "en");
    await page.waitForFunction(
      () => document.documentElement.lang === "en",
      null,
      { timeout: 5000 },
    );
    const addTextEn = (await page.locator("#add-btn").textContent()) ?? "";
    check(addTextEn.includes("Add"), `Ingilizce modda ekle dugmesi cevrildi ('${addTextEn.trim()}')`);
    const placeholderEn = (await page.locator("#url-input").getAttribute("placeholder")) ?? "";
    check(
      placeholderEn.includes("Paste a link"),
      `placeholder cevrildi ('${placeholderEn}')`,
    );
    // Listeyi yeniden yuklemeden geri don: indirmeler korunur.
    const rowsBefore = await page.evaluate(() => window.__hydraCalls.list);
    await page.selectOption("#set-language", "tr");
    await page.waitForFunction(
      () => document.documentElement.lang === "tr",
      null,
      { timeout: 5000 },
    );
    const addTextBack = (await page.locator("#add-btn").textContent()) ?? "";
    check(addTextBack.includes("Ekle"), "Turkce'ye donunce metin geri geldi");
    check(
      (await page.evaluate(() => window.__hydraCalls.list)) === rowsBefore,
      "dil degisimi listeyi yeniden yuklemedi (SSE/indirmeler korunur)",
    );
    ok("dil secimi aninda uygulaniyor");

    console.log(
    );
    // Ayar formu asenkron dolar; gec gelen yanit alanlari sifirlamasin diye
    // istek sayaci sabitlenene kadar bekle, sonra doldur.
    await page.waitForFunction(
      () =>
        new Promise((resolve) => {
          const first = window.__hydraCalls.getSettings;
          setTimeout(() => resolve(window.__hydraCalls.getSettings === first), 400);
        }),
      null,
      { timeout: 15_000 },
    );
    await page.locator("#set-schedule-start").fill("02:00");
    await page.locator("#set-schedule-end").fill("06:00");
    await page.click("#save-settings");
    await page.waitForFunction(() => window.__hydraCalls.saveSettings.length > 0, null, { timeout: 10_000 });
    const saved = await page.evaluate(() => window.__hydraCalls.saveSettings[0]);
    check(saved.downloadDir === expected.downloadDir, "kaydetme dogru klasorle mock'a gitti");
    check(saved.webEnabled === expected.webEnabled, "kaydetme dogru web ayariyla mock'a gitti");
    check(saved.notifyOnFinish === expected.notifyOnFinish, "kaydetme bildirim ayarini korudu");
    check(saved.updateCheck === false, "kaydetme guncelleme kontrolunu kapali gonderdi");
    check(saved.clipboardWatch === true, "kaydetme pano izlemeyi acti");
    check(
      saved.scheduleStart === "02:00" && saved.scheduleEnd === "06:00",
      `kaydetme indirme saatlerini gonderdi (${saved.scheduleStart}-${saved.scheduleEnd})`,
    );
    check(saved.torrentEnabled === expected.torrentEnabled, "kaydetme torrent ayarini korudu");
    await page.waitForSelector("#settings-drawer", { state: "hidden", timeout: 10_000 });
    ok("ayarlar kaydedildikten sonra cekmece kapandi");

    // --- G10: pano izleme ayarı anında etkili (aç/kapa, oturum içinde) -----
    // Yukarıdaki kayıt pano izlemeyi açtı; sayfa yenilenmeden izleyici
    // başlamalı. `navigator.clipboard.readText` sayacıyla kanıtlanır:
    // açıkken okuma sürer, kapatıp kaydedince interval durur.
    await page.evaluate(() => {
      const url = document.querySelector("#url-input");
      if (url instanceof HTMLInputElement) url.value = "";
      document.activeElement?.blur?.();
      window.__clipReads = 0;
      navigator.clipboard.readText = async () => {
        window.__clipReads += 1;
        return "";
      };
    });
    await page.waitForFunction(() => window.__clipReads > 0, null, { timeout: 8_000 });
    check(true, "G10: pano izleme kaydedince aninda basladi (readText sayaci artti, yenilemesiz)");

    const savesBeforeOff = await page.evaluate(() => window.__hydraCalls.saveSettings.length);
    await page.click("#settings-btn");
    await page.waitForSelector("#settings-drawer:not([hidden])", { timeout: 10_000 });
    // GET tazelemesi otursun (mock varsayılanı: pano izleme kapalı) — formu
    // olduğu gibi kaydetmek tercihi kapatır.
    await page.waitForTimeout(700);
    await page.click("#save-settings");
    await page.waitForFunction((b) => window.__hydraCalls.saveSettings.length > b, savesBeforeOff, { timeout: 10_000 });
    const savedOff = await page.evaluate(() => window.__hydraCalls.saveSettings.at(-1));
    check(savedOff.clipboardWatch === false, "G10: ikinci kaydetme pano izlemeyi kapali gonderdi");
    await page.waitForSelector("#settings-drawer", { state: "hidden", timeout: 10_000 });
    const readsAtOff = await page.evaluate(() => window.__clipReads);
    await page.waitForTimeout(3400);
    check(
      (await page.evaluate(() => window.__clipReads)) === readsAtOff,
      `G10: kapatinca pano okumasi durdu (${readsAtOff} okuma sabit, iki interval gecti)`,
    );

    // Test bildirimi dugmesi api.notifyTest cagirmali.
    await page.click("#settings-btn");
    await page.waitForSelector("#settings-drawer:not([hidden])", { timeout: 20_000 });
    // Testin biraktigi durum varsayilan olmali. Cekmece yeniden acilinca form, kaydedilen
    // ayarlarla baglanir (updateCheck=false); mock GET varsayilani (true) ise tazeler.
    await page.waitForTimeout(500); // olasi GET tazelemesinin oturmasini bekle
    if (!(await page.locator("#set-update-check").isChecked())) {
      await page.locator("label.switch:has(#set-update-check)").click();
    }
    check(
      await page.locator("#set-update-check").isChecked(),
      "#set-update-check varsayilan duruma dondu",
    );
    await page.waitForSelector("#notify-test:visible", { timeout: 20_000 });
    await page.click("#notify-test");
    await page.waitForFunction(() => (window.__hydraCalls.notifyTest ?? 0) > 0, null, {
      timeout: 10_000,
    });
    ok("test bildirimi dugmesi api.notifyTest cagirdi");
    await page.keyboard.press("Escape");
    await page.waitForSelector("#settings-drawer", { state: "hidden", timeout: 10_000 });

    // --- 6. Indirme listesi ------------------------------------------------
    check(await page.evaluate(() => window.__hydraMock.pushList()), "mock 5 indirmeyi olay uzerinden gonderdi");
    await page.waitForFunction(() => document.querySelectorAll("#list .row").length === 5, null, { timeout: 10_000 });

    const rows = await page.evaluate(() =>
      [...document.querySelectorAll("#list .row")].map((row) => ({
        id: row.dataset.id ?? "",
        status: row.dataset.status ?? "",
        badge: row.querySelector(".badge")?.textContent?.trim() ?? "",
        name: row.querySelector(".name")?.textContent?.trim() ?? "",
        kind: row.querySelector(".type-icon")?.getAttribute("data-kind") ?? "",
      })),
    );
    for (const row of rows) {
      console.log(`..     satir ${row.id}: ${row.status} / ${row.badge} / ${row.name} (${row.kind})`);
    }
    check(rows.length === 5, `listede 5 indirme satiri var (${rows.length})`);
    check(
      ["downloading", "completed", "failed"].every((status) => rows.some((row) => row.status === status)),
      "downloading / completed / failed durumlarinin ucu de listelendi",
    );
    const expectedBadges = { downloading: "İndiriliyor", completed: "Tamamlandı", failed: "Hata" };
    for (const [status, label] of Object.entries(expectedBadges)) {
      const row = rows.find((item) => item.status === status);
      check(row?.badge === label, `${status} rozeti '${label}'`);
    }
    // U9: erişilebilir adlar dosyaya özgü olmalı.
    const a11y = await page.evaluate(() => {
      const row = document.querySelector('#list .row[data-id="dl-http-1"]');
      return {
        pick: row?.querySelector(".pick input")?.getAttribute("aria-label") ?? "",
        name: row?.querySelector(".name")?.getAttribute("aria-label") ?? "",
        pause: row?.querySelector('button[data-action="pause"]')?.getAttribute("aria-label") ?? "",
      };
    });
    check(a11y.pick.includes("belgesel-4k.mp4"), `U9: secim kutusu etiketi dosya adi iceriyor ('${a11y.pick}')`);
    check(a11y.name.includes("belgesel-4k.mp4"), `U9: ad etiketi dosya adi iceriyor ('${a11y.name}')`);
    check(a11y.pause.includes("belgesel-4k.mp4"), `U9: eylem etiketi dosya adi iceriyor ('${a11y.pause}')`);
    check(rows.some((row) => row.kind === "torrent"), "torrent kaydinin ikonu dogru");
    check((await page.locator("#count-all").textContent()).trim() === "5", "sayac 'Tumu' 5 gosteriyor");
    await page.waitForTimeout(300);
    await shot("04-list.png");

    // --- 6a. Yeniden deneme gostergesi ------------------------------------
    const retryRow = page.locator('#list .row[data-id="dl-retry-5"]');
    const retryText = (await retryRow.locator(".speed").textContent()).trim();
    check(
      /Yeniden deneniyor 3\/5/.test(retryText) && /4 sn/.test(retryText),
      `yeniden deneme metni: ${retryText}`,
    );
    check(
      (await retryRow.locator(".speed").getAttribute("class")).includes("is-retry"),
      "yeniden deneme satiri vurgulu",
    );
    // --- 6b. Satirdan torrent dosya secimini degistirme (sag detay paneli) --
    const torrentRow = page.locator('#list .row[data-id="dl-torrent-4"]');
    const torrentMeta = (await torrentRow.locator(".seg-info").textContent()).trim();
    check(torrentMeta.includes("2/3"), `satir '2/3 dosya' gosteriyor ('${torrentMeta}')`);
    // Tohum orani: uploaded/downloaded = 1.00
    check(torrentMeta.includes("↑ 1.00"), `tohum orani gosterildi ('${torrentMeta}')`);

    // Satira tiklamak paneli acar; dosya secimi yalniz buradadir.
    await torrentRow.locator(".name").click();
    await page.waitForSelector("#detail-panel:not([hidden])", { timeout: 10_000 });
    check((await page.locator("#detail-files .file-row").count()) === 3, "detay paneli 3 dosya satiri cizdi");
    check((await page.locator("#detail-files input:checked").count()) === 2, "mevcut secim (2 dosya) isaretli");
    // Gecis (translateX+opacity) bitmeden goruntu alinirsa panel yari saydam
    // ve kaymis gorunur; ekran goruntusu yaniltir.
    await page.waitForTimeout(300);
    await shot("02b-torrent-files.png");

    await page.locator("#detail-files .file-row").nth(2).locator("input").check();
    await page.click("#detail-apply");
    await page.waitForFunction(() => (window.__hydraCalls.setTorrentFiles?.length ?? 0) > 0, null, {
      timeout: 10_000,
    });
    const setCall = await page.evaluate(() => window.__hydraCalls.setTorrentFiles[0]);
    check(setCall.id === "dl-torrent-4", `setTorrentFiles dogru kayda gitti (${setCall.id})`);
    check(JSON.stringify(setCall.files) === JSON.stringify([0, 1, 2]), `setTorrentFiles tum dosyalari gonderdi (${JSON.stringify(setCall.files)})`);
    await page.waitForSelector("#detail-panel", { state: "hidden", timeout: 10_000 });
    check((await page.locator("#files-sheet").count()) === 0, "#files-sheet kaldirildi");

    // Esc paneli kapatir.
    await torrentRow.locator(".name").click();
    await page.waitForSelector("#detail-panel:not([hidden])", { timeout: 10_000 });
    await page.keyboard.press("Escape");
    await page.waitForSelector("#detail-panel", { state: "hidden", timeout: 10_000 });
    ok("Esc detay panelini kapatti");

    // Satir eylemi paneli acmamali (tiklanan sey buton).
    await torrentRow.locator('button[data-action="pause"]').click();
    await page.waitForTimeout(250);
    check(
      (await page.locator("#detail-panel").getAttribute("hidden")) !== null,
      "satir eylemi (buton) detay panelini acmadi",
    );

    // Detay paneli Ingilizce modda da cevrilir. Sessiz bozukluk: yeni metinler
    // sozluge eklenmezse EN modda Turkce kalir (audit artik bunu da yakaliyor).
    await page.evaluate(async () => {
      const mod = await import("/src/i18n.ts");
      mod.setLanguage("en");
    });
    await torrentRow.locator(".name").click();
    await page.waitForSelector("#detail-panel:not([hidden])", { timeout: 10_000 });
    const enLabels = await page.evaluate(() =>
      [...document.querySelectorAll("#detail-meta dt")].map((dt) => dt.textContent?.trim() ?? ""),
    );
    await page.keyboard.press("Escape");
    await page.waitForSelector("#detail-panel", { state: "hidden", timeout: 10_000 });
    await page.evaluate(async () => {
      const mod = await import("/src/i18n.ts");
      mod.setLanguage("tr");
    });
    check(
      enLabels.includes("Name") && enLabels.includes("Size"),
      `EN modda panel etiketleri cevrildi (${enLabels.join(",")})`,
    );
    const leftoverTr = enLabels.filter((label) =>
      ["Ad", "Kaynak", "Boyut", "Hız", "Kalan", "Konum"].includes(label),
    );
    check(leftoverTr.length === 0, `EN modda Turkce etiket kalmadi (${leftoverTr.join(",") || "yok"})`);

    // --- 6c. Gecmiste arama -------------------------------------------------
    await page.fill("#search-input", "ders");
    await page.waitForFunction(
      () => document.querySelectorAll("#list .row").length === 1,
      null,
      { timeout: 10_000 },
    );
    const searchRow = (await page.locator("#list .row .name").first().textContent()).trim();
    check(searchRow === "ders-12.mp4", `arama tek kaydi buldu (${searchRow})`);
    check(
      (await page.locator("#count-all").textContent()).trim() === "1",
      "arama acikken 'Tumu' sayaci daraldi",
    );

    // Buyuk/kucuk harf ve Turkce karakter eslesmeli (dosya adinda 'arsiv' var).
    await page.fill("#search-input", "ARSİV");
    await page.waitForFunction(
      () => document.querySelectorAll("#list .row").length === 2,
      null,
      { timeout: 10_000 },
    );
    ok("arama buyuk harf/Turkce karakter duyarsiz (ARSİV -> 2 kayit)");

    // Eslesmeyen arama bos durum metnini degistirmeli.
    await page.fill("#search-input", "zzzz-yok");
    await page.waitForSelector("#empty:not([hidden])", { timeout: 10_000 });
    const emptyTitle = (await page.locator("#empty h2").textContent()).trim();
    check(emptyTitle === "Aramanla eşleşen kayıt yok", `eslesmeyen aramada bos durum metni ('${emptyTitle}')`);

    // Escape aramayi temizler, liste geri gelir.
    await page.locator("#search-input").focus();
    await page.keyboard.press("Escape");
    await page.waitForFunction(
      () => document.querySelectorAll("#list .row").length === 5,
      null,
      { timeout: 10_000 },
    );
    check((await page.locator("#search-input").inputValue()) === "", "Esc aramayi temizledi");
    check(
      (await page.locator("#count-all").textContent()).trim() === "5",
      "arama temizlenince sayac 5'e dondu",
    );

    // --- 6d. Siralama -------------------------------------------------------
    await page.selectOption("#sort-select", "size");
    await page.waitForFunction(
      () =>
        document.querySelector("#list .row .name")?.textContent?.trim() === "koleksiyon",
      null,
      { timeout: 10_000 },
    );
    const bySize = await page.evaluate(() =>
      [...document.querySelectorAll("#list .row .name")].map((el) => el.textContent.trim()),
    );
    check(
      JSON.stringify(bySize) ===
        JSON.stringify([
          "koleksiyon",
          "arsiv-2026.tar.zst",
          "arsiv.iso",
          "belgesel-4k.mp4",
          "ders-12.mp4",
        ]),
      `boyut siralamasi dogru (${bySize.join(" > ")})`,
    );

    await page.selectOption("#sort-select", "name");
    const firstName = await page.evaluate(
      () => document.querySelector("#list .row .name")?.textContent?.trim() ?? "",
    );
    check(firstName.startsWith("arsiv"), `ad siralamasi ilk kaydi '${firstName}'`);
    await shot("04b-search-sort.png");

    // Siralama tercihi kalici: yeniden yukleyince korunur.
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForFunction(() => Boolean(window.__hydraCalls), null, { timeout: 20_000 });
    check(
      (await page.locator("#sort-select").inputValue()) === "name",
      "siralama tercihi yeniden yuklemede korundu",
    );
    await page.selectOption("#sort-select", "new");
    await page.waitForFunction(() => Boolean(window.__hydraCalls), null, { timeout: 20_000 });
    ok("varsayilan siralama 'Yeni -> eski' geri secildi");

    // --- 6e. Ayarlar aninda acilir (yavas appInfo arayuzu kilitlemez) -------
    await page.evaluate(() => {
      window.__hydraMock.delayMs = { appInfo: 1500 };
    });
    const openedAt = Date.now();
    await page.click("#settings-btn");
    await page.waitForSelector("#settings-drawer:not([hidden])", { timeout: 5000 });
    const openMs = Date.now() - openedAt;
    check(openMs < 500, `ayarlar ${openMs} ms'de acildi (1,5 sn'lik yavas api'ye ragmen)`);
    check(await page.locator("#save-settings").isDisabled(), "veri gelmeden kaydet dugmesi kilitli");
    // Alanlar önbellekten hemen dolabilir; asıl senkron işareti Kaydet'in
    // yeniden etkinleşmesi (appInfo gecikmesi bitince `finally` açar).
    await page.waitForFunction(
      () => {
        const btn = document.querySelector("#save-settings");
        return btn instanceof HTMLButtonElement && !btn.disabled;
      },
      null,
      { timeout: 10_000 },
    );
    check(await page.locator("#save-settings").isEnabled(), "veri gelince kaydet dugmesi acildi");

    // --- 6e-U5. Gec gelen ayar yaniti kirli alani ezmez ---------------------
    await page.keyboard.press("Escape");
    await page.waitForSelector("#settings-drawer", { state: "hidden", timeout: 10_000 });
    await page.evaluate(() => {
      window.__hydraMock.delayMs = { getSettings: 1200 };
    });
    await page.click("#settings-btn");
    await page.waitForSelector("#settings-drawer:not([hidden])", { timeout: 10_000 });
    await page.fill("#set-concurrent", "9");
    check((await page.locator("#set-concurrent").inputValue()) === "9", "U5: alan 9 yazildi (yanit gelmeden)");
    await page.waitForTimeout(1800);
    check(
      (await page.locator("#set-concurrent").inputValue()) === "9",
      "U5: gec gelen yanit kirli alani ezmedi (9 kaldi)",
    );
    check(
      (await page.locator("#set-connections").inputValue()) === "8",
      "U5: dokunulmamis alan yanittan geldi (8)",
    );
    await page.evaluate(() => {
      window.__hydraMock.delayMs = null;
    });

    // --- 6e2. yt-dlp güncelleme kontrolü ----------------------------------
    await page.click("#check-ytdlp");
    await page.waitForFunction(
      () => (window.__hydraCalls.checkYtdlpUpdate ?? 0) > 0,
      null,
      { timeout: 10_000 },
    );
    const updateText = (await page.locator("#ytdlp-update-status").textContent()) ?? "";
    check(updateText.includes("2026.11.01"), `guncelleme metni yeni surumu gosteriyor ('${updateText.trim()}')`);
    check(await page.locator("#update-ytdlp").isVisible(), "yeni surum varsa Guncelle dugmesi gorunur");
    check(
      ((await page.locator("#update-ytdlp").textContent()) ?? "").includes("2026.11.01"),
      "Guncelle dugmesi surumu yaziyor",
    );

    const installBefore = await page.evaluate(() => window.__hydraCalls.installYtdlp ?? 0);
    await page.click("#update-ytdlp");
    await page.waitForFunction(
      (before) => (window.__hydraCalls.installYtdlp ?? 0) > before,
      installBefore,
      { timeout: 15_000 },
    );
    ok("Guncelle dugmesi kurulum akisini tetikledi");

    // --- 6e3. Ayar disa/ice aktarma ---------------------------------------
    await page.evaluate(() => {
      globalThis.__hydraDialog = { save: "C:\\Users\\ornek\\yedek.json", open: "C:\\Users\\ornek\\yedek.json" };
    });
    await page.click("#export-settings");
    await page.waitForFunction(
      () => (window.__hydraCalls.exportSettingsTo ?? []).length > 0,
      null,
      { timeout: 10_000 },
    );
    const exported = await page.evaluate(() => window.__hydraCalls.exportSettingsTo[0]);
    check(
      exported?.path === "C:\\Users\\ornek\\yedek.json",
      `disa aktarma secilen yolu kullandi (${exported?.path})`,
    );
    check(exported?.includeToken === false, "token varsayilan olarak disa aktarilmadi");
    const exportMsg = (await page.locator("#backup-status").textContent()) ?? "";
    check(exportMsg.includes("Aktarıldı"), `disa aktarma geri bildirimi ('${exportMsg.trim()}')`);

    await page.click("#import-settings");
    await page.waitForFunction(
      () => (document.querySelector("#backup-status")?.textContent ?? "").includes("ayar güncellendi"),
      null,
      { timeout: 10_000 },
    );
    const importMsg = (await page.locator("#backup-status").textContent()) ?? "";
    check(
      importMsg.includes("2 ayar güncellendi"),
      `ice aktarma ozeti degisen sayiyi gosteriyor ('${importMsg.trim()}')`,
    );
    check(
      importMsg.includes("eşzamanlı indirme"),
      "degisen alan adi Turkce etiketle yazildi",
    );
    ok("ayar disa/ice aktarma akisi tamam");
    await shot("03b-yedekleme.png");

    await page.evaluate(() => {
      window.__hydraMock.delayMs = null;
    });
    await page.keyboard.press("Escape");
    await page.waitForSelector("#settings-drawer", { state: "hidden", timeout: 5000 });

    // --- 6f. Sanal liste: 300 kayitta DOM sinirli kalir --------------------
    await page.evaluate(() => window.__hydraMock.pushMany(300));
    await page.waitForFunction(
      () => (document.querySelector("#count-all")?.textContent ?? "") === "300",
      null,
      { timeout: 15_000 },
    );
    const domRows = await page.evaluate(() => document.querySelectorAll("#list .row").length);
    check(domRows > 0 && domRows < 60, `300 kayitta DOM'da ${domRows} satir (sinirli)`);
    check(
      await page.evaluate(() => document.querySelector("#list")?.classList.contains("virtual")),
      "liste sanal moda gecti",
    );
    const firstVisible = await page.evaluate(
      () => document.querySelector("#list .row")?.dataset.id ?? "",
    );
    check(firstVisible === "dl-many-0", `en ustteki kayit ilk sirada (${firstVisible})`);
    await shot("04b-virtual.png");

    // Sona kaydir: son kayit gorunur olmali (offset hesabi dogru).
    await page.evaluate(() => {
      const content = document.querySelector(".content");
      if (content) content.scrollTop = content.scrollHeight;
    });
    await page.waitForFunction(
      () => {
        const rows = [...document.querySelectorAll("#list .row")];
        return rows.some((row) => row.dataset.id === "dl-many-299");
      },
      null,
      { timeout: 15_000 },
    );
    ok("sona kaydirinca son kayit cizildi");
    const bottomRows = await page.evaluate(() => document.querySelectorAll("#list .row").length);
    check(bottomRows < 60, `kaydirmada da DOM sinirli (${bottomRows} satir)`);

    // Kaydırma sonrası satır içeriği doğru kalmalı (önbellekli yol).
    const lastName = await page.evaluate(
      () => document.querySelector('#list .row[data-id="dl-many-299"] .name')?.textContent ?? "",
    );
    check(lastName === "dosya-299.mp4", `son satirin adi dogru (${lastName})`);

    // Penceredeki satır küçük kaydırmada yeniden yazılmamalı: ikon SVG
    // düğümüne işaret koy, kaydır, aynı düğümün yerinde kaldığını gör.
    // (updateRow yeniden çalışsa innerHTML yeni SVG üretir, işaret uçar.)
    await page.evaluate(() => {
      const content = document.querySelector(".content");
      if (content) content.scrollTop = 0;
    });
    await page.waitForFunction(
      () => document.querySelector('#list .row[data-id="dl-many-0"]') !== null,
      null,
      { timeout: 15_000 },
    );
    const topBackName = await page.evaluate(
      () => document.querySelector('#list .row[data-id="dl-many-0"] .name')?.textContent ?? "",
    );
    check(topBackName === "dosya-000.mp4", `basa donunce ilk satir dogru (${topBackName})`);
    await page.evaluate(() => {
      const svg = document.querySelector('#list .row[data-id="dl-many-0"] .type-icon svg');
      if (svg) svg.__hydraMark = "keep";
      const content = document.querySelector(".content");
      if (content) content.scrollTop = 24;
    });
    await page.waitForTimeout(400);
    const iconKept = await page.evaluate(
      () => document.querySelector('#list .row[data-id="dl-many-0"] .type-icon svg')?.__hydraMark === "keep",
    );
    check(iconKept, "kaydirmada degismeyen satir yeniden yazilmadi (ikon dugumu kaldi)");
    await page.evaluate(() => {
      const content = document.querySelector(".content");
      if (content) content.scrollTop = 0;
    });
    await page.waitForTimeout(200);

    // --- 6g. Toplu secim --------------------------------------------------
    await page.evaluate(() => {
      const content = document.querySelector(".content");
      if (content) content.scrollTop = 0;
    });
    await page.waitForTimeout(200);
    await page.evaluate(() => {
      const boxes = [...document.querySelectorAll("#list .pick input")];
      for (const box of boxes.slice(0, 3)) box.click();
    });
    await page.waitForSelector("#selectbar:not([hidden])", { timeout: 5000 });
    const selectText = (await page.locator("#select-count").textContent()) ?? "";
    check(selectText.includes("3"), `secim cubugu 3 kayit gosteriyor ('${selectText.trim()}')`);
    check(
      (await page.locator("#selectbar button[data-bulk='pause']").isEnabled()) === true,
      "duraklat etkin (secimde aktif kayit var)",
    );
    await shot("04c-secim.png");

    const pauseBefore = await page.evaluate(() => window.__hydraCalls.pause.length);
    await page.click("#selectbar button[data-bulk='pause']");
    await page.waitForFunction(
      (before) => window.__hydraCalls.pause.length > before,
      pauseBefore,
      { timeout: 10_000 },
    );
    const paused = await page.evaluate((before) => window.__hydraCalls.pause.slice(before), pauseBefore);
    check(paused.includes("dl-many-0"), `secilen aktif kayit duraklatildi (${paused.join(", ")})`);

    await page.click("#selectbar button[data-bulk='clear']");
    await page.waitForSelector("#selectbar", { state: "hidden", timeout: 5000 });
    ok("secim temizlendi, cubuk kapandi");
    await page.evaluate(() => window.__hydraMock.pushList());
    await page.waitForFunction(
      () => document.querySelectorAll("#list .row").length === 5,
      null,
      { timeout: 10_000 },
    );
    ok("normal listeye donunce sanal mod kapandi");
    check(
      !(await page.evaluate(() => document.querySelector("#list")?.classList.contains("virtual"))),
      "liste artik sanal degil",
    );

    // --- 6i. Tür filtresi + çip aria-pressed -------------------------------
    check(
      (await page.getAttribute("#filters", "role")) === null,
      "filtre kabinda yarim tablist rolu yok",
    );
    check(
      (await page.getAttribute("#filters button[data-filter='all']", "aria-pressed")) === "true" &&
        (await page.getAttribute("#filters button[data-filter='done']", "aria-pressed")) === "false",
      "cipler aria-pressed ile isaretli",
    );
    check(
      ((await page.getAttribute("#url-input", "aria-label")) ?? "").length > 0,
      "#url-input aria-label tasiyor",
    );

    await page.selectOption("#kind-filter", "torrent");
    await page.waitForFunction(() => document.querySelectorAll("#list .row").length === 2, null, {
      timeout: 10_000,
    });
    ok("tur filtresi Torrent: yalniz 2 torrent kaydi");
    check((await page.locator("#count-all").textContent()).trim() === "2", "U7: tur filtresi 'Tumu' sayacini daraltti (2)");
    check((await page.locator("#count-active").textContent()).trim() === "1", "U7: tur filtresi 'Aktif' sayacini daraltti (1)");
    check((await page.locator("#count-done").textContent()).trim() === "1", "U7: tur filtresi 'Biten' sayacini daraltti (1)");
    await page.selectOption("#kind-filter", "media");
    await page.waitForFunction(() => document.querySelectorAll("#list .row").length === 1, null, {
      timeout: 10_000,
    });
    ok("tur filtresi Medya: yalniz medya kaydi");
    await page.selectOption("#kind-filter", "file");
    await page.waitForFunction(() => document.querySelectorAll("#list .row").length === 2, null, {
      timeout: 10_000,
    });
    ok("tur filtresi Dosya: yalniz http kayitlari");
    // Durum + tur birlikte uygulanir: Dosya + Biten -> bos.
    await page.click("#filters button[data-filter='done']");
    await page.waitForSelector("#empty:not([hidden])", { timeout: 10_000 });
    check(
      (await page.getAttribute("#filters button[data-filter='done']", "aria-pressed")) === "true",
      "durum cipi arka planda aria-pressed guncellendi",
    );
    await page.click("#filters button[data-filter='all']");
    await page.selectOption("#kind-filter", "all");
    await page.waitForFunction(() => document.querySelectorAll("#list .row").length === 5, null, {
      timeout: 10_000,
    });
    ok("tur+durum filtreleri sifirlaninca liste geri geldi");

    // --- 6i-torrent. .torrent dosya secici -> Incele -------------------------
    const probeCountBeforePick = await page.evaluate(() => window.__hydraCalls.probe.length);
    await page.evaluate(() => {
      globalThis.__hydraDialog = { open: "C:\\Users\\ornek\\ornek.torrent" };
    });
    await page.click("#torrent-btn");
    await page.waitForSelector("#probe-sheet:not([hidden])", { timeout: 20_000 });
    await page.waitForSelector("#probe-files .file-row", { timeout: 20_000 });
    check(
      (await page.locator("#url-input").inputValue()) === "C:\\Users\\ornek\\ornek.torrent",
      "secilen .torrent yolu URL alanina yazildi",
    );
    const pickProbe = await page.evaluate(() => window.__hydraCalls.probe.at(-1));
    check(
      pickProbe?.url === "C:\\Users\\ornek\\ornek.torrent",
      `secilen yol probe'a gitti (${pickProbe?.url})`,
    );
    check((await page.locator("#probe-files .file-row").count()) === 3, "Incele torrent dosya listesini acti");
    await page.keyboard.press("Escape");
    await page.waitForSelector("#probe-sheet", { state: "hidden", timeout: 10_000 });

    // Iptal sessizdir: yeni probe yok, panel acilmaz, alan korunur.
    await page.evaluate(() => {
      globalThis.__hydraDialog = { open: null };
    });
    await page.click("#torrent-btn");
    await page.waitForTimeout(400);
    check(
      (await page.evaluate(() => window.__hydraCalls.probe.length)) === probeCountBeforePick + 1,
      "iptalde ek probe cagrilmadi",
    );
    check(await page.locator("#probe-sheet").isHidden(), "iptalde Incele acilmadi");

    // --- 6j. Detay paneli: canli guncelleme + eylemler ----------------------
    page.on("dialog", async (dialog) => {
      await dialog.accept();
    });
    const httpRow = page.locator('#list .row[data-id="dl-http-1"]');
    await httpRow.locator(".name").click();
    await page.waitForSelector("#detail-panel:not([hidden])", { timeout: 10_000 });
    check(await page.locator("#detail-pause").isVisible(), "indirilen kayitta Duraklat gorunur");
    check(!(await page.locator("#detail-open").isVisible()), "bitmemis kayitta Dosyayi ac gizli");
    await shot("06-detail-live.png");

    // Canli: boyut + bu indirmeye ozel hiz limiti + baslama zamani + parca ozeti.
    await page.evaluate(() => {
      const items = window.__hydraMock.downloads.map((i) => ({ ...i }));
      const it = items.find((i) => i.id === "dl-http-1");
      it.downloadedBytes = 500000000;
      it.speedLimitKbps = 256;
      it.notBefore = "2027-01-15T08:00:00.000Z";
      window.__hydraMock.pushCustom(items);
    });
    await page.waitForFunction(
      () => (document.querySelector("#detail-meta")?.textContent ?? "").includes("256 KB/s"),
      null,
      { timeout: 10_000 },
    );
    const liveMeta = (await page.locator("#detail-meta").textContent()) ?? "";
    check(liveMeta.includes("2027"), `canli kayit baslama zamanini gosterdi`);
    check(liveMeta.includes("1/4"), `segment ozeti canli guncellendi ('${liveMeta.replace(/\s+/g, " ").slice(0, 120)}')`);
    check(liveMeta.includes("477 MB"), "boyut canli guncellendi (500.000.000 bayt = 477 MB)");

    // U8: `end` dahil — bir bayt eksik parça tamamlanmış sayılmaz.
    await page.evaluate(() => {
      const items = window.__hydraMock.downloads.map((i) => ({ ...i }));
      const it = items.find((i) => i.id === "dl-http-1");
      it.segments = it.segments.map((s, idx) =>
        idx === 0 ? { ...s, done: s.end - s.start } : s,
      );
      window.__hydraMock.pushCustom(items);
    });
    await page.waitForFunction(
      () => (document.querySelector("#detail-meta")?.textContent ?? "").includes("0/4"),
      null,
      { timeout: 10_000 },
    );
    check(true, "U8: bir bayt eksik parca tamam sayilmadi (0/4)");
    await page.evaluate(() => {
      window.__hydraMock.pushList();
    });
    await page.waitForFunction(
      () => (document.querySelector("#detail-meta")?.textContent ?? "").includes("1/4"),
      null,
      { timeout: 10_000 },
    );
    check(true, "U8: tam parca tamam sayildi (1/4)");

    // Durum completed olunca eylemler de canli degisir.
    await page.evaluate(() => {
      const items = window.__hydraMock.downloads.map((i) => ({ ...i }));
      const it = items.find((i) => i.id === "dl-http-1");
      it.status = "completed";
      it.filePath = `${it.dir}\\belgesel-4k.mp4`;
      window.__hydraMock.pushCustom(items);
    });
    await page.waitForFunction(
      () => document.querySelector("#detail-open")?.style.display !== "none",
      null,
      { timeout: 10_000 },
    );
    check(await page.locator("#detail-open").isVisible(), "completed olunca Dosyayi ac gorundu");
    check(!(await page.locator("#detail-pause").isVisible()), "completed olunca Duraklat gizlendi");
    check(
      ((await page.locator("#detail-remove").textContent()) ?? "").includes("Dosyayla birlikte sil"),
      "completed kayitta sil dugmesi dosya silmeyi oneriyor",
    );

    const openBefore = await page.evaluate(() => window.__hydraCalls.openDownload.length);
    await page.click("#detail-open");
    await page.waitForFunction((b) => window.__hydraCalls.openDownload.length > b, openBefore, {
      timeout: 10_000,
    });
    ok("detaydan Dosyayi ac cagrildi");
    const revealBefore = await page.evaluate(() => window.__hydraCalls.revealDownload.length);
    await page.click("#detail-reveal");
    await page.waitForFunction((b) => window.__hydraCalls.revealDownload.length > b, revealBefore, {
      timeout: 10_000,
    });
    ok("detaydan Klasorde goster cagrildi");

    // Kayit listeden dusunce panel kapanmadan eksik durumunu gosterir.
    await page.evaluate(() => {
      window.__hydraMock.pushCustom(window.__hydraMock.downloads.filter((i) => i.id !== "dl-http-1"));
    });
    await page.waitForFunction(
      () => (document.querySelector("#detail-title")?.textContent ?? "").includes("Kayıt bulunamadı"),
      null,
      { timeout: 10_000 },
    );
    check(await page.locator("#detail-panel").isVisible(), "kayit silinincede panel acik kaldi");
    check(!(await page.locator("#detail-copy").isVisible()), "eksik durumda eylemler gizli");

    await page.evaluate(() => window.__hydraMock.pushList());
    await page.waitForFunction(
      () => (document.querySelector("#detail-title")?.textContent ?? "") === "belgesel-4k.mp4",
      null,
      { timeout: 10_000 },
    );
    ok("kayit geri gelince panel yeniden boyaniyor");

    // Retry + swarm bilgi satirlari ve Duraklat eylemi.
    await page.keyboard.press("Escape");
    await page.waitForSelector("#detail-panel", { state: "hidden", timeout: 10_000 });
    const retryRow2 = page.locator('#list .row[data-id="dl-retry-5"]');
    await retryRow2.locator(".name").click();
    await page.waitForSelector("#detail-panel:not([hidden])", { timeout: 10_000 });
    const retryMeta = (await page.locator("#detail-meta").textContent()) ?? "";
    check(retryMeta.includes("Yeniden deneniyor 3/5"), `detay retry satirini gosterdi`);
    check(retryMeta.includes("0/2"), "detay segment ozetini gosterdi (hicbiri tam degil)");
    const pauseBeforeDetail = await page.evaluate(() => window.__hydraCalls.pause.length);
    await page.click("#detail-pause");
    await page.waitForFunction((b) => window.__hydraCalls.pause.length > b, pauseBeforeDetail, {
      timeout: 10_000,
    });
    ok("detaydan Duraklat cagrildi");

    // URL kopyalama (pano stub'i).
    await page.evaluate(() => {
      window.__hydraCopied = null;
      navigator.clipboard.writeText = async (txt) => {
        window.__hydraCopied = txt;
      };
    });
    await page.click("#detail-copy");
    await page.waitForFunction(() => window.__hydraCopied !== null, null, { timeout: 10_000 });
    check(
      (await page.evaluate(() => window.__hydraCopied)) === "https://yavas.example.com/arsiv.iso",
      "detaydan URL kopyalandi",
    );
    await page.keyboard.press("Escape");
    await page.waitForSelector("#detail-panel", { state: "hidden", timeout: 10_000 });

    // Swarm satiri (torrent kaydi).
    await torrentRow.locator(".name").click();
    await page.waitForSelector("#detail-panel:not([hidden])", { timeout: 10_000 });
    const swarmMeta = (await page.locator("#detail-meta").textContent()) ?? "";
    check(swarmMeta.includes("12 peer"), `detay swarm satirini gosterdi ('${swarmMeta.replace(/\s+/g, " ").slice(0, 140)}')`);
    await page.keyboard.press("Escape");
    await page.waitForSelector("#detail-panel", { state: "hidden", timeout: 10_000 });

    // Detaydan silme: completed'da onay + deleteFile=true deseni.
    const doneRow = page.locator('#list .row[data-id="dl-torrent-2"]');
    await doneRow.locator(".name").click();
    await page.waitForSelector("#detail-panel:not([hidden])", { timeout: 10_000 });
    const removeBefore = await page.evaluate(() => window.__hydraCalls.remove.length);
    await page.click("#detail-remove");
    await page.waitForFunction((b) => window.__hydraCalls.remove.length > b, removeBefore, {
      timeout: 10_000,
    });
    const removeCall = await page.evaluate(() => window.__hydraCalls.remove.at(-1));
    check(
      removeCall.id === "dl-torrent-2" && removeCall.deleteFile === true,
      `detaydan silme onayli dosya silme istedi (${JSON.stringify(removeCall)})`,
    );
    await page.waitForSelector("#detail-panel", { state: "hidden", timeout: 10_000 });
    ok("detaydan silince panel kapandi");

    // --- 6k. Detay klavye ile acilir + odak acana doner -----------------------
    const nameLocator = torrentRow.locator(".name");
    check((await nameLocator.getAttribute("tabindex")) === "0", "satir adi klavyeyle odaklanabilir");
    check((await nameLocator.getAttribute("role")) === "button", "satir adi button rolu tasiyor");
    await nameLocator.focus();
    await page.keyboard.press("Enter");
    await page.waitForSelector("#detail-panel:not([hidden])", { timeout: 10_000 });
    check(
      (await page.evaluate(() => document.activeElement?.id)) === "detail-close",
      "klavyeyle acilinca odak panel basligina gitti",
    );
    await page.keyboard.press("Escape");
    await page.waitForSelector("#detail-panel", { state: "hidden", timeout: 10_000 });
    const focusBack = await page.evaluate(() => {
      const a = document.activeElement;
      return { inRow: a?.closest?.(".row")?.dataset?.id ?? "", cls: a?.className ?? "" };
    });
    check(
      focusBack.inRow === "dl-torrent-4" && focusBack.cls.includes("name"),
      `kapaninca odak satir adina dondu (${focusBack.inRow}/${focusBack.cls})`,
    );
    await nameLocator.focus();
    await page.keyboard.press("Space");
    await page.waitForSelector("#detail-panel:not([hidden])", { timeout: 10_000 });
    ok("Space ile de detay aciliyor");
    await page.keyboard.press("Escape");
    await page.waitForSelector("#detail-panel", { state: "hidden", timeout: 10_000 });

    // --- 6l. Ayarlar gercek modal: odak tuzu + inert + odak donusu ------------
    await page.click("#settings-btn");
    await page.waitForSelector("#settings-drawer:not([hidden])", { timeout: 10_000 });
    check((await page.getAttribute("#settings-drawer", "role")) === "dialog", "ayarlar role=dialog");
    check((await page.getAttribute("#settings-drawer", "aria-modal")) === "true", "ayarlar aria-modal");
    check(
      (await page.getAttribute("#settings-drawer", "aria-labelledby")) === "settings-title",
      "ayarlar aria-labelledby ile bagli",
    );
    check(
      await page.evaluate(() => document.querySelector(".app")?.hasAttribute("inert") === true),
      "ayarlar acikken arka plan inert",
    );
    check(
      await page.evaluate(() => document.activeElement?.closest("#settings-drawer") !== null),
      "ayarlar acilinca odak iceride",
    );
    const drawerEdges = () =>
      page.evaluate(() => {
        const sheet = document.querySelector("#settings-drawer");
        const nodes = sheet
          ? [...sheet.querySelectorAll("button, input, select, textarea, summary, a[href]")].filter(
              (el) => el.getClientRects().length > 0 && !el.disabled,
            )
          : [];
        const active = document.activeElement;
        return {
          firstId: nodes[0]?.id ?? "",
          lastId: nodes.at(-1)?.id ?? "",
          activeIsFirst: nodes[0] !== null && active === nodes[0],
          activeIsLast: nodes.at(-1) !== null && active === nodes.at(-1),
        };
      });
    const dEdges = await drawerEdges();
    await page.evaluate(() => {
      const sheet = document.querySelector("#settings-drawer");
      const nodes = [...sheet.querySelectorAll("button, input, select, textarea, summary, a[href]")].filter(
        (el) => el.getClientRects().length > 0 && !el.disabled,
      );
      nodes.at(-1)?.focus();
    });
    await page.keyboard.press("Tab");
    check(
      (await drawerEdges()).activeIsFirst,
      `ayarlar Tab son ogeden (${dEdges.lastId}) ilk ogeye (${dEdges.firstId}) dolasti`,
    );
    await page.keyboard.press("Escape");
    await page.waitForSelector("#settings-drawer", { state: "hidden", timeout: 10_000 });
    check(
      (await page.evaluate(() => document.activeElement?.id)) === "settings-btn",
      "ayarlar kapaninca odak acan dugmeye dondu",
    );
    check(
      await page.evaluate(() => document.querySelector(".app")?.hasAttribute("inert") === false),
      "ayarlar kapaninca inert kalkti",
    );

    // --- 6m. Secenekler popover'i Esc ile kapanir + odak doner ----------------
    await page.click("#options-btn");
    await page.waitForSelector("#options-pop:not([hidden])", { timeout: 10_000 });
    await page.locator("#opt-speed").focus();
    await page.keyboard.press("Escape");
    await page.waitForSelector("#options-pop", { state: "hidden", timeout: 10_000 });
    check(
      (await page.evaluate(() => document.activeElement?.id)) === "options-btn",
      "popover Esc ile kapandi, odak tetik dugmesinde",
    );

    // --- 6h. Güncelleme şeridi ---------------------------------------------
    // Eklenti sahte; davranış `__hydraUpdater` (sayfa yenilemede localStorage
    // üzerinden taşınır). Kontrol açılıştan 3 sn sonra çalışır.
    const setUpdateMock = (state) =>
      page.evaluate((next) => {
        window.localStorage.setItem("__hydraUpdaterMock", JSON.stringify(next));
      }, state);

    /**
     * Açılış kontrolünün gerçekten koşmasını bekler (3 sn gecikme + pay).
     * Sayaç sıfırlanmışsa (az önce yenilendiyse) hemen okumak yanıltıcı olur.
     */
    const seenUpdaterCheck = () =>
      page
        .waitForFunction(() => (globalThis.__hydraUpdater?.checks ?? 0) > 0, null, {
          timeout: 8_000,
        })
        .then(() => true)
        .catch(() => false);

    // 1) Sürüm yok → şerit gizli, ama kontrol gerçekten çağrıldı.
    check(await page.locator("#update-strip").isHidden(), "surum yokken serit gizli");
    check(await seenUpdaterCheck(), "acilista guncelleme kontrolu cagrildi");
    check(await page.locator("#update-strip").isHidden(), "kontrol sonrasi serit hala gizli");

    // 2) Sürüm var → şerit görünür, metin sürümü içerir.
    await setUpdateMock({ available: true, version: "0.8.1" });
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector("#update-strip:not([hidden])", { timeout: 10_000 });
    const stripText = ((await page.locator("#update-text").textContent()) ?? "").trim();
    check(stripText.includes("0.8.1"), `serit surumu gosteriyor ('${stripText}')`);
    check(await page.locator("#update-install").isVisible(), "Guncelle dugmesi gorunur");
    check(await page.locator("#update-later").isVisible(), "Sonra dugmesi gorunur");
    // Şerit görünürken de satırlar kaymamalı (7. satır gerçekten ekleniyor).
    await checkLayoutPinned("serit gorunur");
    await shot("05-update-strip.png");

    // 3) "Sonra" → gizlenir ve aynı sürüm için hatırlanır.
    await page.click("#update-later");
    check(await page.locator("#update-strip").isHidden(), "Sonra seridi kapatti");
    // Kaynak bırakılmalı: aksi hâlde eklenti tarafında rid sızar.
    const closedAfterSkip = await page.evaluate(() => globalThis.__hydraUpdater?.closed ?? 0);
    check(closedAfterSkip > 0, `Sonra guncelleme kaynagini birakti (closed=${closedAfterSkip})`);
    await page.reload({ waitUntil: "domcontentloaded" });
    check(await seenUpdaterCheck(), "atlanan surumde kontrol yine calisti");
    check(await page.locator("#update-strip").isHidden(), "ayni surum icin tekrar sorulmadi");

    // 4) Yeni sürüm → "Güncelle" indirir; önce yüzde, sonra kurulum metni.
    await setUpdateMock({ available: true, version: "0.9.0" });
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector("#update-strip:not([hidden])", { timeout: 10_000 });
    await page.click("#update-install");
    // Yüzde metni gerçekten geçmeli: `Started` (0 byte) → `Progress` (40/100).
    // Yüzde bağlantısı ters çevrilse (downloaded/total yerine total/downloaded)
    // bu bekleme zaman aşımına düşer.
    const sawPercent = await page
      .waitForFunction(
        () => {
          const text = document.querySelector("#update-text")?.textContent ?? "";
          return text.includes("%") && text.includes("40");
        },
        null,
        { timeout: 10_000 },
      )
      .then(() => true)
      .catch(() => false);
    check(sawPercent, "indirme yuzdesi seritte gorundu (%40)");

    await page.waitForFunction(() => (globalThis.__hydraUpdater?.installed ?? 0) > 0, null, {
      timeout: 10_000,
    });
    await page.waitForFunction(
      () => (document.querySelector("#update-text")?.textContent ?? "").includes("Kuruluyor"),
      null,
      { timeout: 10_000 },
    );
    const installingText = ((await page.locator("#update-text").textContent()) ?? "").trim();
    check(installingText.includes("Kuruluyor"), `kurulum metni gosterildi ('${installingText}')`);
    check(await page.locator("#update-install").isHidden(), "kurulumda Guncelle dugmesi gizli");
    const pendingMarker = await page.evaluate(() => window.localStorage.getItem("hydra.update.pending"));
    check(pendingMarker === "0.9.0", `kurulum oncesi isaret yazildi (${pendingMarker})`);
    // Temiz kapanış: kurulumdan önce çalışanlar duraklatılıp durum kaydedilir
    // (Rust `pause_all_for_shutdown`). Çağrı yoksa yükseltme indirmeleri keser.
    const pauseCalls = await page.evaluate(() => window.__hydraCalls.pauseAllForShutdown ?? 0);
    check(pauseCalls > 0, `kurulum oncesi temiz kapanis istendi (${pauseCalls} cagri)`);
    // Sıra da doğru olmalı: `downloadAndInstall` **çağrıldığı anda** sayaç > 0.
    const pauseAtInstall = await page.evaluate(
      () => globalThis.__hydraUpdater?.pauseCallsAtInstall ?? -1,
    );
    check(
      pauseAtInstall > 0,
      `duraklatma kurulumdan once yapildi (kurulum aninda ${pauseAtInstall} cagri)`,
    );

    // 4b) Kurulum reddederse → hata metni + "Yeniden dene", pending silinir.
    await page.evaluate(() => window.localStorage.removeItem("hydra.update.pending"));
    await setUpdateMock({ available: true, version: "0.9.1", failWith: "agl hatasi" });
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector("#update-strip:not([hidden])", { timeout: 10_000 });
    await page.click("#update-install");
    await page.waitForFunction(
      () => (document.querySelector("#update-strip")?.getAttribute("class") ?? "").includes("error"),
      null,
      { timeout: 10_000 },
    );
    const errorText = ((await page.locator("#update-text").textContent()) ?? "").trim();
    check(
      errorText.includes("indirilemedi"),
      `basarisiz kurulum hatayi gosterdi ('${errorText}')`,
    );
    check(
      ((await page.locator("#update-install").textContent()) ?? "").trim() === "Yeniden dene",
      "basarisiz kurulumda dugme 'Yeniden dene' oldu",
    );
    // Başarısız yolda da sıra: indirme **denenirken** duraklatma çoktan olmuştu.
    const pauseAtFailedInstall = await page.evaluate(
      () => globalThis.__hydraUpdater?.pauseCallsAtInstall ?? -1,
    );
    check(
      pauseAtFailedInstall > 0,
      `basarisiz denemede bile once duraklatildi (kurulum aninda ${pauseAtFailedInstall} cagri)`,
    );
    // Kurtarma yolu: kurulum düşünce kapanış kilidi açılmalı, yoksa kuyruk
    // sonsuza dek durur ve kullanıcı "Güncelle"ye basmadan önceki hâline dönemez.
    const cancelCalls = await page.evaluate(() => window.__hydraCalls.cancelShutdown ?? 0);
    check(cancelCalls > 0, `basarisiz kurulumda kapanis geri alindi (${cancelCalls} cagri)`);
    const pendingAfterFailure = await page.evaluate(() =>
      window.localStorage.getItem("hydra.update.pending"),
    );
    check(pendingAfterFailure === null, `basarisiz kurulum isareti temizledi (${pendingAfterFailure})`);

    // 4c) "Yeniden dene" taze kaynak alır (ölü rid ile sonsuz döngü olmaz).
    const checksBeforeRetry = await page.evaluate(() => globalThis.__hydraUpdater?.checks ?? 0);
    // Bu kez başarılı olsun: sahte eklentinin canlı nesnesinden hatayı kaldır
    // (localStorage yalnız yenilemede okunuyor).
    await page.evaluate(() => {
      delete globalThis.__hydraUpdater.failWith;
    });
    await page.click("#update-install");
    await page.waitForFunction(
      (before) => (globalThis.__hydraUpdater?.checks ?? 0) > before,
      checksBeforeRetry,
      { timeout: 10_000 },
    );
    ok("Yeniden dene yeni bir check() cagirdi (taze kaynak)");
    await page.waitForFunction(
      () => (globalThis.__hydraUpdater?.installed ?? 0) >= 2,
      null,
      { timeout: 10_000 },
    );
    ok("Yeniden dene indirmeyi yeniden baslatti");

    // 5) Yarım kalan kurulum açılışta bildirilir (sürüm 0.2.0'da kaldı).
    //    Sahte eklenti sürüm sunmuyor ki 3 sn sonraki kontrol metni ezmesin.
    await setUpdateMock({ available: false });
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector("#update-strip:not([hidden])", { timeout: 10_000 });
    const failedText = ((await page.locator("#update-text").textContent()) ?? "").trim();
    check(
      failedText.includes("Güncelleme tamamlanmadı"),
      `yarim kurulum bildirildi ('${failedText}')`,
    );
    check(
      (await page.locator("#update-strip").getAttribute("class")).includes("error"),
      "yarim kurulum seridi hata tonunda",
    );

    // 5b) Bu durumda "Sonra" da kalıcı olmalı: aksi hâlde 3 sn sonraki
    //     kontrol şeridi aynı oturumda geri getirir.
    await setUpdateMock({ available: true, version: "0.9.1" });
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector("#update-strip:not([hidden])", { timeout: 10_000 });
    await page.click("#update-later");
    check(await page.locator("#update-strip").isHidden(), "yarim kurulumda Sonra kapatti");
    check(await seenUpdaterCheck(), "yarim kurulumdan sonra kontrol kostu");
    check(
      await page.locator("#update-strip").isHidden(),
      "yarim kurulumda Sonra kalici oldu (serit geri gelmedi)",
    );
    await page.evaluate(() => window.localStorage.removeItem("hydra.update.pending"));

    // 6) Ayar kapalı → kontrol hiç çağrılmaz (yeni sayfa: sayaç sıfırdan başlar).
    apiPatch = "\nSETTINGS.updateCheck = false;\n";
    await setUpdateMock({ available: true, version: "0.9.9" });
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForTimeout(3500);
    const disabledChecks = await page.evaluate(() => globalThis.__hydraUpdater?.checks ?? 0);
    check(disabledChecks === 0, `ayar kapaliyken kontrol cagrilmadi (${disabledChecks})`);
    check(await page.locator("#update-strip").isHidden(), "ayar kapaliyken serit gizli");

    // 6a) Manuel denetim: otomatik kapalıyken de düğme çalışır; son kontrol
    //     durumu ayarlarda görünür. Sayfa hâlâ updateCheck=false mock'unda.
    await page.evaluate(() => {
      globalThis.__hydraUpdater.available = false;
      delete globalThis.__hydraUpdater.checkError;
    });
    await page.click("#settings-btn");
    await page.waitForSelector("#settings-drawer:not([hidden])", { timeout: 10_000 });
    check(await page.locator("#check-update-now").isVisible(), "manuel denetle dugmesi gorunur");
    const manualChecksBefore = await page.evaluate(() => globalThis.__hydraUpdater?.checks ?? 0);
    await page.click("#check-update-now");
    await page.waitForFunction(
      (before) => (globalThis.__hydraUpdater?.checks ?? 0) > before,
      manualChecksBefore,
      { timeout: 10_000 },
    );
    await page.waitForFunction(
      () =>
        (document.querySelector("#update-check-status")?.textContent ?? "").includes("manuel denetim"),
      null,
      { timeout: 10_000 },
    );
    const manualNoneText = ((await page.locator("#update-check-status").textContent()) ?? "").trim();
    check(manualNoneText.includes("Son kontrol"), `manuel yok durumu yazildi ('${manualNoneText}')`);
    check(manualNoneText.includes("manuel denetim"), "durum metni manuel denetimi gosteriyor (otomatik kapali olsa da)");

    // Hata: şerit zorla açılmaz; durum metni hatayı gösterir.
    await page.evaluate(() => {
      globalThis.__hydraUpdater.checkError = "mock ag hatasi";
    });
    const errorChecksBefore = await page.evaluate(() => globalThis.__hydraUpdater?.checks ?? 0);
    await page.click("#check-update-now");
    await page.waitForFunction(
      (before) => (globalThis.__hydraUpdater?.checks ?? 0) > before,
      errorChecksBefore,
      { timeout: 10_000 },
    );
    await page.waitForFunction(
      () => (document.querySelector("#update-check-status")?.textContent ?? "").includes("mock ag hatasi"),
      null,
      { timeout: 10_000 },
    );
    const manualErrorText = ((await page.locator("#update-check-status").textContent()) ?? "").trim();
    check(manualErrorText.includes("hata"), `hata durumu metinde gorunur ('${manualErrorText}')`);
    check(await page.locator("#update-strip").isHidden(), "kontrol hatasinda serit zorla acilmadi");

    // Var: şerit çıkar, durum sürümü yazar; "Sonra"dan sonra atlanan satırı görünür.
    await page.evaluate(() => {
      delete globalThis.__hydraUpdater.checkError;
      globalThis.__hydraUpdater.available = true;
      globalThis.__hydraUpdater.version = "0.9.5";
    });
    const availChecksBefore = await page.evaluate(() => globalThis.__hydraUpdater?.checks ?? 0);
    await page.click("#check-update-now");
    await page.waitForFunction(
      (before) => (globalThis.__hydraUpdater?.checks ?? 0) > before,
      availChecksBefore,
      { timeout: 10_000 },
    );
    await page.waitForSelector("#update-strip:not([hidden])", { timeout: 10_000 });
    const stripText95 = ((await page.locator("#update-text").textContent()) ?? "").trim();
    check(stripText95.includes("0.9.5"), `manuel denetimde serit surumu gosterdi ('${stripText95}')`);
    await page.waitForFunction(
      () => (document.querySelector("#update-check-status")?.textContent ?? "").includes("0.9.5"),
      null,
      { timeout: 10_000 },
    );
    ok("manuel denetim durumu surumu yazdi");

    await page.keyboard.press("Escape");
    await page.waitForSelector("#settings-drawer", { state: "hidden", timeout: 10_000 });
    await page.click("#update-later");
    check(await page.locator("#update-strip").isHidden(), "manuel bulunan surumde Sonra seridi kapatti");

    await page.click("#settings-btn");
    await page.waitForSelector("#settings-drawer:not([hidden])", { timeout: 10_000 });
    await page.waitForFunction(
      () => !(document.querySelector("#skipped-row")?.hidden ?? true),
      null,
      { timeout: 10_000 },
    );
    const skippedText = ((await page.locator("#skipped-version").textContent()) ?? "").trim();
    check(skippedText.includes("0.9.5"), `atlanan surum satiri gorunur ('${skippedText}')`);
    await page.click("#show-skipped");
    await page.waitForFunction(() => document.querySelector("#skipped-row")?.hidden === true, null, {
      timeout: 10_000,
    });
    const skippedAfterShow = await page.evaluate(() =>
      window.localStorage.getItem("hydra.update.skipped"),
    );
    check(skippedAfterShow === null, `Goster atlanan kaydi temizledi (${skippedAfterShow})`);
    await page.keyboard.press("Escape");
    await page.waitForSelector("#settings-drawer", { state: "hidden", timeout: 10_000 });
    apiPatch = "";

    // --- 6a-B3. Acilis: yavas yt-dlp sorgusu listeyi/dili bekletmez ---------
    // Mock: `ytdlpStatus` 3 sn gecikir, dil "en" gelir. Liste + dil +
    // odak + capture gostergesi 2 sn icinde boyamali; surum metni arkadan
    // gelip ayarlardaki durumu yine de guncellemeli.
    apiPatch =
      '\nSETTINGS.language = "en";\nwindow.__hydraMock.delayMs = { ytdlpStatus: 3000 };\n';
    const bootStartedAt = Date.now();
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForSelector("#empty:not([hidden])", { timeout: 10_000 });
    const emptyMs = Date.now() - bootStartedAt;
    check(emptyMs < 2000, `B3: ilk liste 3 sn'lik yt-dlp sorgusuna ragmen hizli boyandi (${emptyMs} ms)`);
    await page.waitForFunction(() => document.documentElement.lang === "en", null, {
      timeout: 10_000,
    });
    const langMs = Date.now() - bootStartedAt;
    check(langMs < 2000, `B3: dil ayari paralel geldi (${langMs} ms, lang=en)`);
    check(
      ((await page.locator("#add-btn").textContent()) ?? "").includes("Add"),
      "B3: ekle dugmesi Ingilizce boyandi",
    );
    check(
      (await page.evaluate(() => document.activeElement?.id)) === "url-input",
      "B3: odak yt-dlp sorgusu beklenmeden adres alanina verildi",
    );
    await page.waitForFunction(
      () => (document.querySelector("#capture-label")?.textContent ?? "").includes("6712"),
      null,
      { timeout: 10_000 },
    );
    check(true, "B3: capture gostergesi hizli appInfo ile guncellendi");
    check(
      (await page.evaluate(() => window.__hydraCalls.ytdlpStatus ?? 0)) > 0,
      "B3: yt-dlp durumu arkadan sorgulandi",
    );
    await page.click("#settings-btn");
    await page.waitForSelector("#settings-drawer:not([hidden])", { timeout: 10_000 });
    await page.waitForFunction(
      () => (document.querySelector("#ytdlp-status")?.textContent ?? "").includes("2026.10.01"),
      null,
      { timeout: 15_000 },
    );
    check(true, "B3: geciken yt-dlp surumu ayarlardaki durumu arkadan guncelledi");
    await page.keyboard.press("Escape");
    await page.waitForSelector("#settings-drawer", { state: "hidden", timeout: 10_000 });
    apiPatch = "";

    // --- 6b. Tema: kontrast + odak halkasi + hareket tercihi --------------
    await page.reload({ waitUntil: "domcontentloaded" });
    await page.waitForFunction(() => Boolean(window.__hydraCalls), null, { timeout: 20_000 });

    const theme = await page.evaluate(() => {
      const luminance = (css) => {
        const nums = css.match(/[\d.]+/g);
        if (!nums || nums.length < 3) return null;
        const [r, g, b] = nums.slice(0, 3).map((v) => {
          const s = Number(v) / 255;
          return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
        });
        return 0.2126 * r + 0.7152 * g + 0.0722 * b;
      };
      const root = getComputedStyle(document.documentElement);
      const varName = (name) => root.getPropertyValue(name).trim();
      // Değişkeni gerçek bir öğeye uygula; tarayıcı color'a çevirsin.
      const resolve = (name) => {
        const probe = document.createElement("span");
        probe.style.color = `var(${name})`;
        document.body.appendChild(probe);
        const color = getComputedStyle(probe).color;
        probe.remove();
        return color;
      };
      const bg = luminance(resolve("--bg"));
      const ratio = (name) => {
        const fg = luminance(resolve(name));
        if (bg == null || fg == null) return 0;
        return (Math.max(bg, fg) + 0.05) / (Math.min(bg, fg) + 0.05);
      };
      const tokens = ["--ok", "--warn", "--danger", "--text", "--muted", "--accent"];
      const defined = tokens.filter((name) => varName(name).length > 0);
      return {
        defined,
        ratios: Object.fromEntries(tokens.map((name) => [name, Number(ratio(name).toFixed(2))])),
        fontFamily: getComputedStyle(document.body).fontFamily,
        fontSize: getComputedStyle(document.documentElement).fontSize,
      };
    });

    for (const token of theme.defined) {
      check(theme.ratios[token] >= 4.5, `${token} kontrasti AA (${theme.ratios[token]})`);
    }
    check(theme.defined.includes("--danger"), "--danger tanimli (hata rengi tek ad)");
    check(/Inter|Segoe UI Variable|system-ui/.test(theme.fontFamily), `govde yazi tipi (${theme.fontFamily.slice(0, 34)})`);

    // Kontrast yalniz `--bg`'ye karsi degil, metnin OTURDUGU yuzeye karsi
    // olmali. Panel/satir zemini `--panel-solid`, ince metinler orada duruyor.
    const onPanel = await page.evaluate(() => {
      const luminance = (css) => {
        const nums = css.match(/[\d.]+/g);
        if (!nums || nums.length < 3) return null;
        const [r, g, b] = nums.slice(0, 3).map((v) => {
          const s = Number(v) / 255;
          return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
        });
        return 0.2126 * r + 0.7152 * g + 0.0722 * b;
      };
      const resolve = (name) => {
        const probe = document.createElement("span");
        probe.style.color = `var(${name})`;
        document.body.appendChild(probe);
        const color = getComputedStyle(probe).color;
        probe.remove();
        return color;
      };
      const surface = luminance(resolve("--panel-solid"));
      const ratio = (name) => {
        const fg = luminance(resolve(name));
        if (surface == null || fg == null) return 0;
        return Number(((Math.max(surface, fg) + 0.05) / (Math.min(surface, fg) + 0.05)).toFixed(2));
      };
      // Kucuk metin tokeni: ikincil bilgi (boyut, kalan sure, yer tutucu).
      return { muted: ratio("--muted"), muted2: ratio("--muted-2"), text: ratio("--text") };
    });
    check(onPanel.text >= 4.5, `panel zemininde --text AA (${onPanel.text})`);
    check(onPanel.muted >= 4.5, `panel zemininde --muted AA (${onPanel.muted})`);
    // `--muted-2` ikincil metinde kullaniliyor (boyut, kalan sure, ipucu,
    // yer tutucu): o da AA'yi gecmeli. Eskiden 3.83 idi ve test bunu
    // kaciriyordu (yalniz --bg'ye karsi olcuyordu).
    check(onPanel.muted2 >= 4.5, `panel zemininde --muted-2 AA (${onPanel.muted2})`);

    // Odak halkasi klavyeyle gorunur olmali.
    const ring = await page.evaluate(() => {
      const btn = document.querySelector("#add-btn");
      if (!btn) return null;
      btn.focus();
      const cs = getComputedStyle(btn);
      return { outline: cs.outlineStyle, width: cs.outlineWidth, shadow: cs.boxShadow };
    });
    check(
      ring && (ring.outline !== "none" || ring.shadow !== "none"),
      `odak halkasi var (outline=${ring?.outline}, shadow=${ring?.shadow !== "none"})`,
    );

    // Hareket azaltma tercihi gecisleri kapatmali.
    const reduced = await page.evaluate(() => {
      const style = [...document.styleSheets]
        .flatMap((sheet) => {
          try {
            return [...sheet.cssRules];
          } catch {
            return [];
          }
        })
        .map((rule) => rule.cssText ?? "");
      return style.some((text) => text.includes("prefers-reduced-motion"));
    });
    check(reduced, "prefers-reduced-motion kurali var");

    // --- 7a. Klavye erisilebilirligi -------------------------------------
    // Etkilesim ogeleri klavyeyle erisilebilir olmali (tabIndex >= 0) ve
    // hicbir kontrol tabindex=-1 ile klavyeden kacirilmamali.
    const kb = await page.evaluate(() => {
      const nodes = [...document.querySelectorAll(
        "#add-form input, #add-form select, #add-form button, #filters button, #list .row button",
      )].filter((el) => !el.disabled && el.getClientRects().length > 0);
      const unreachable = nodes.filter((el) => el.tabIndex < 0).map((el) => el.id || el.textContent?.trim().slice(0, 18));
      // Canli bolge: okuma ekranlari durum degisimini duysun.
      const liveRegions = document.querySelectorAll('[aria-live], [role="status"], [role="alert"]').length;
      // Her dugmenin erisilebilir adi olmali (aria-label ya da metin).
      const unlabeled = [...document.querySelectorAll("button")].filter((el) => {
        if (el.getClientRects().length === 0) return false;
        const label = (el.getAttribute("aria-label") ?? "").trim() || (el.textContent ?? "").trim() || (el.getAttribute("title") ?? "").trim();
        return label.length === 0;
      }).length;
      return { total: nodes.length, unreachable, liveRegions, unlabeled };
    });
    check(kb.unreachable.length === 0, `tum kontroller klavyeyle erisilebilir (${kb.total} oge, kacan: ${kb.unreachable.join(",") || "yok"})`);
    check(kb.unlabeled === 0, `her dugmenin erisilebilir adi var (adsiz: ${kb.unlabeled})`);
    check(kb.liveRegions > 0, `canli bolge var (${kb.liveRegions})`);

    // --- 7. Konsol ---------------------------------------------------------
    if (consoleErrors.length === 0) {
      ok("konsol hatasi yok");
    } else {
      fail(`konsolda ${consoleErrors.length} hata var`);
      for (const message of consoleErrors) console.error(`     ${message}`);
    }
  } finally {
    if (browser) await browser.close().catch(() => {});
    if (child?.pid) {
      spawnSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], { stdio: "ignore", windowsHide: true });
    }
    if (failures > 0) {
      const tail = output.join("").trim();
      if (tail) {
        console.error("---- Vite cikti kuyrugu ----");
        console.error(tail.split(/\r?\n/).slice(-25).join("\n"));
      }
    }
  }

  if (failures > 0) {
    console.error(`\nSONUC: FAIL (${failures} sorun)`);
    return 1;
  }
  console.log("\nSONUC: PASS");
  return 0;
}

// Cikis kodu: main() 0/1 doner; hata olursa 1.
let code;
try {
  code = await main();
} catch (err) {
  console.error(`FAIL ${err instanceof Error ? err.message : String(err)}`);
  code = 1;
}
process.exit(code ?? 1);
