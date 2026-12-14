// Web (telefon) arayüzü QA: gerçek webapp dosyalarını statik sunucuyla servis eder,
// API'yi Playwright route mock'larıyla karşılar. Uygulamanın çalışması gerekmez.
//
// Kapsam: ayarlar ekranı, yt-dlp durumu ve tek tıkla kurulum akışı (mutlu yol + hata).
//
// Kullanım: `node tools/web-ui-check.mjs`
//
// Playwright `tools/ui-harness` bağımlılığından çözülür; ayrı kurulum gerekmez.

import { createRequire } from "node:module";
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "..");
const webappDir = path.join(repoRoot, "webapp");
const requireHarness = createRequire(path.join(here, "ui-harness", "package.json"));
const { chromium } = requireHarness("playwright");

const PORT = Number(process.env.HYDRA_WEBUI_PORT || 6791);
const BASE = `http://127.0.0.1:${PORT}`;
const SHOTS = process.env.TEMP || process.env.TMP || ".";
const TORRENT_URL =
  "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=arsiv-2026";

const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".webmanifest": "application/manifest+json",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".ico": "image/x-icon",
};

let failures = 0;
const ok = (message) => console.log(`OK   ${message}`);
const fail = (message) => {
  failures += 1;
  console.error(`FAIL ${message}`);
};
const check = (condition, message) => (condition ? ok(message) : fail(message));

const JSON_OK = { status: 200, contentType: "application/json" };

/** `webapp/` klasörünü kökten servis eden minimal sunucu (SPA yönlendirmesi yok). */
function startStaticServer() {
  const server = createServer(async (request, response) => {
    const url = new URL(request.url || "/", BASE);
    const file = url.pathname === "/" ? "/index.html" : url.pathname;
    const full = path.join(webappDir, path.normalize(file).replace(/^([/\\])+/, ""));
    if (!full.startsWith(webappDir)) {
      response.writeHead(403).end();
      return;
    }
    try {
      const body = await readFile(full);
      response.writeHead(200, {
        "content-type": TYPES[path.extname(full)] || "application/octet-stream",
      });
      response.end(body);
    } catch {
      response.writeHead(404, { "content-type": "text/plain; charset=utf-8" });
      response.end("bulunamadi");
    }
  });
  return new Promise((resolve) => {
    server.listen(PORT, "127.0.0.1", () => resolve(server));
  });
}

/** Ayarlar sekmesini açar ve formun yüklenmesini bekler. */
async function openSettings(page) {
  await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
  await page.click('.tab[data-view="settings"]');
  await page.waitForSelector("#view-settings:not([hidden])");
  await page.waitForSelector("#settingsForm:not([hidden])", { timeout: 15000 });
}

/** API uçlarını mock'lar; `installError` verilirse kurulum 502 döner.
 *  `statusDelay` ile `/ytdlp` yanıtı geciktirilir (yavaş `--version` taklidi). */
async function mockApi(
  page,
  {
    available,
    version = "2099.01.01",
    installError = null,
    statusDelay = 0,
    sseDownloads = null,
    sseDelayMs = 0,
    torrentFilesDelayMs = 250,
    torrentFilesMode = "ok",
    settingsUnauthorized = false,
    settingsDelayMs = 0,
    probeMode = "torrent",
  },
) {
  let installed = available;
  const torrentSources = [];
  const setTorrentFilesCalls = [];
  const addCalls = [];
  const torrentUploads = [];
  const latestChecks = [];
  const importCalls = [];
  const savedSettings = [];
  page.__calls = {
    torrentSources,
    setTorrentFilesCalls,
    addCalls,
    torrentUploads,
    latestChecks,
    importCalls,
    savedSettings,
  };
  // Gerçek sunucu gibi adlandırılmış SSE olayı üret (`event: downloads`).
  // `downloadsBody`, /downloads mock'u çalışınca dolar; SSE ondan önce
  // gelirse bir kez daha beklenip aynı gövdeyle yanıtlanır (aşağıda).
  let downloadsBody = "[]";
  await page.route("**/events", async (route) => {
    if (sseDelayMs) await new Promise((resolve) => setTimeout(resolve, sseDelayMs));
    const payload = sseDownloads ? JSON.stringify(sseDownloads) : downloadsBody;
    await route.fulfill({
      status: 200,
      contentType: "text/event-stream",
      body: `event: downloads\ndata: ${payload}\n\n`,
    });
  });
  await page.route("**/health", (route) =>
    route.fulfill({
      ...JSON_OK,
      body: JSON.stringify({
        app: "hydra-dl",
        version: "0.2.2",
        uptimeSecs: 90,
        downloads: 0,
      }),
    }),
  );
  await page.route("**/downloads", (route) => {
    downloadsBody = JSON.stringify([
        {
          id: "dl-retry-1",
          url: "https://yavas.example.com/arsiv.iso",
          filename: "arsiv.iso",
          dir: "C:\\Users\\test\\Downloads",
          kind: "http",
          status: "downloading",
          totalBytes: 1073741824,
          downloadedBytes: 268435456,
          segments: [{ index: 0, start: 0, end: 1073741823, done: 268435456 }],
          resumable: true,
          speedBps: 0,
          progress: 0.25,
          error: null,
          createdAt: Date.now() - 60000,
          finishedAt: null,
          connections: 4,
          referer: null,
          mime: "application/octet-stream",
          filePath: null,
          format: null,
          swarm: null,
          source: null,
          retry: { attempt: 2, max: 5, waitMs: 2000 },
        },
        {
          id: "dl-eski-2",
          url: "https://cdn.example.com/belgesel-4k.mp4",
          filename: "belgesel-4k.mp4",
          dir: "C:\\Users\\test\\Downloads",
          kind: "http",
          status: "completed",
          totalBytes: 734003200,
          downloadedBytes: 734003200,
          segments: [],
          resumable: true,
          speedBps: 0,
          progress: 1,
          error: null,
          createdAt: Date.now() - 3600000,
          finishedAt: Date.now() - 3000000,
          connections: 8,
          referer: null,
          mime: "video/mp4",
          filePath: "C:\\Users\\test\\Downloads\\belgesel-4k.mp4",
          format: null,
          swarm: null,
          source: "extension",
        },
    ]);
    return route.fulfill({ ...JSON_OK, body: downloadsBody });
  });
  await page.route("**/probe", (route) =>
    route.fulfill({
      ...JSON_OK,
      body: JSON.stringify(
        probeMode === "hls"
          ? {
              ok: true,
              url: "https://cdn.example.com/master.m3u8",
              finalUrl: "https://cdn.example.com/master.m3u8",
              kind: "hls",
              title: "master",
              filename: "master.mp4",
              resumable: true,
              needsYtdlp: false,
              formats: [
                { id: "https://cdn.example.com/1080/index.m3u8", label: "1080p", ext: "m3u8" },
                { id: "https://cdn.example.com/720/index.m3u8", label: "720p", ext: "m3u8" },
              ],
              candidates: [],
              warnings: [],
            }
          : {
              ok: true,
              url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=arsiv-2026",
              finalUrl: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=arsiv-2026",
              kind: "torrent",
              title: "arsiv-2026",
              filename: "arsiv-2026",
              resumable: true,
              needsYtdlp: false,
              formats: [],
              candidates: [],
              warnings: [],
            },
      ),
    }),
  );
  await page.route("**/add", async (route) => {
    addCalls.push(JSON.parse(route.request().postData() || "{}"));
    await route.fulfill({
      ...JSON_OK,
      body: JSON.stringify({ ok: true, id: "dl-yeni", filename: "arsiv-2026" }),
    });
  });
  await page.route("**/torrent/upload", async (route) => {
    const body = JSON.parse(route.request().postData() || "{}");
    torrentUploads.push({ filename: body.filename, size: (body.data || "").length });
    // Gerçek .torrent doğrulaması sunucuda; burada yalnız akışı taklit ediyoruz.
    if (!body.data || body.data.length < 16) {
      await route.fulfill({
        status: 400,
        contentType: "application/json",
        body: JSON.stringify({ ok: false, error: "data gerekli" }),
      });
      return;
    }
    await route.fulfill({
      ...JSON_OK,
      body: JSON.stringify({
        ok: true,
        id: "dl-torrent-yeni",
        filename: "arsiv-2026",
        torrent: true,
      }),
    });
  });
  await page.route("**/torrent/files", async (route) => {
    await new Promise((resolve) => setTimeout(resolve, torrentFilesDelayMs)); // metadata taklidi
    const body = JSON.parse(route.request().postData() || "{}");
    if (!body.files && torrentFilesMode === "error") {
      await route.fulfill({
        status: 500,
        contentType: "application/json",
        body: JSON.stringify({ ok: false, error: "metadata gelmedi" }),
      });
      return;
    }
    if (!body.files && torrentFilesMode === "empty") {
      await route.fulfill({
        ...JSON_OK,
        body: JSON.stringify({ name: "arsiv-2026", infoHash: "x", totalBytes: 0, files: [] }),
      });
      return;
    }
    if (body.files) {
      const updated = body.files;
      setTorrentFilesCalls.push({ id: body.id, files: updated });
      await route.fulfill({ ...JSON_OK, body: JSON.stringify({ ok: true }) });
      return;
    }
    torrentSources.push(body.source);
    await route.fulfill({
      ...JSON_OK,
      body: JSON.stringify({
        name: "arsiv-2026",
        infoHash: "0123456789abcdef0123456789abcdef01234567",
        totalBytes: 3145728000,
        files: [
          { index: 0, path: "bolum-01.mkv", length: 1572864000, included: true },
          { index: 1, path: "bolum-02.mkv", length: 1572864000, included: true },
          { index: 2, path: "afis.jpg", length: 524288, included: true },
        ],
      }),
    });
  });
  await page.route("**/settings", async (route) => {
    if (settingsDelayMs && route.request().method() === "GET") {
      await new Promise((resolve) => setTimeout(resolve, settingsDelayMs));
    }
    if (settingsUnauthorized && route.request().method() === "GET") {
      await route.fulfill({
        status: 401,
        contentType: "application/json",
        body: JSON.stringify({ ok: false, error: "token gecersiz" }),
      });
      return;
    }
    if (route.request().method() === "PUT") {
      const body = JSON.parse(route.request().postData() || "{}");
      savedSettings.push(body);
      await route.fulfill({ ...JSON_OK, body: JSON.stringify(body) });
      return;
    }
    await route.fulfill({
      ...JSON_OK,
      body: JSON.stringify({
        downloadDir: "C:\\Users\\test\\Downloads",
        maxConcurrent: 3,
        connections: 8,
        speedLimitKbps: 0,
        captureEnabled: true,
        capturePort: 6712,
        ytdlpPath: "",
        autoResume: true,
        notifyOnFinish: true,
        updateCheck: true,
        clipboardWatch: false,
        scheduleStart: "",
        scheduleEnd: "",
        proxyUrl: "",
        webToken: "sunucu-tokeni",
        webTls: false,
        language: "tr",
      }),
    });
  });
  await page.route("**/ytdlp/install", async (route) => {
    if (installError) {
      await route.fulfill({
        status: 502,
        contentType: "application/json",
        body: JSON.stringify({ ok: false, error: installError }),
      });
      return;
    }
    await new Promise((resolve) => setTimeout(resolve, 400)); // indirme taklidi
    installed = true;
    await route.fulfill({
      ...JSON_OK,
      body: JSON.stringify({ ok: true, path: "C:\\fake\\bin\\yt-dlp.exe" }),
    });
  });
  await page.route("**/settings/import", async (route) => {
    importCalls.push(JSON.parse(route.request().postData() || "{}"));
    await route.fulfill({
      ...JSON_OK,
      body: JSON.stringify({
        settings: {},
        changed: ["maxConcurrent", "proxyUrl"],
        warnings: [],
      }),
    });
  });
  await page.route("**/ytdlp/latest", async (route) => {
    latestChecks.push(true);
    await route.fulfill({
      ...JSON_OK,
      body: JSON.stringify(
        installed
          ? { current: version, latest: "2026.12.01", updateAvailable: true }
          : { current: null, latest: "2026.12.01", updateAvailable: false },
      ),
    });
  });
  await page.route("**/ytdlp", async (route) => {
    if (statusDelay) await new Promise((resolve) => setTimeout(resolve, statusDelay));
    await route.fulfill({
      ...JSON_OK,
      body: JSON.stringify(
        installed
          ? { available: true, path: "C:\\fake\\bin\\yt-dlp.exe", version }
          : { available: false, path: null, version: null },
      ),
    });
  });
}

const server = await startStaticServer();
const browser = await chromium.launch();
try {
  // 1) yt-dlp kurulu: sürüm görünür, kurulum düğmesi gizli.
  {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await mockApi(page, { available: true });
    await openSettings(page);
    await page.waitForTimeout(700);
    const fact = (await page.textContent("#setYtdlp")).trim();
    check(fact.includes("2099.01.01"), `kurulu sürüm gösterildi: ${fact}`);
    check(await page.locator("#installYtdlp").isHidden(), "kurulu iken düğme gizli");
    check(await page.locator("#ytdlpHelp").isHidden(), "kurulu iken yardım metni gizli");
    check(await page.locator("#setNotify").isChecked(), "bildirim anahtarı açık geliyor");
    check(await page.locator("#setUpdateCheck").isChecked(), "telefonda güncelleme kontrolü açık geliyor");
    await page.locator("#setUpdateCheck").uncheck();
    await page.click("#settingsSave");
    let savedSettingsBody = null;
    for (let i = 0; i < 50 && !savedSettingsBody; i += 1) {
      await page.waitForTimeout(100);
      savedSettingsBody = page.__calls?.savedSettings?.[0] ?? null;
    }
    check(savedSettingsBody?.updateCheck === false, "kaydetme güncelleme kontrolünü kapalı gönderdi");
    check((await page.locator("#setProxy").inputValue()) === "", "proxy alanı boş geliyor");

    // Dil: TR varsayılan, EN'e geçince metinler çevrilir, geri dönünce Türkçe.
    check(
      (await page.locator("#setLanguage").inputValue()) === "tr",
      "#setLanguage varsayılan tr",
    );
    const tabSelector = '.tab[data-view="downloads"]';
    const tabTrBefore = (await page.locator(tabSelector).textContent()) ?? "";
    await page.selectOption("#setLanguage", "en");
    await page.waitForFunction(() => document.documentElement.lang === "en", null, {
      timeout: 5000,
    });
    const tabEn = (await page.locator(tabSelector).textContent()) ?? "";
    check(/Downloads/.test(tabEn), `EN dilinde sekme çevrildi ('${tabEn.trim()}')`);
    const proxyLabelEn = (await page.locator('.field-label[for="setProxy"]').textContent()) ?? "";
    check(/Proxy/.test(proxyLabelEn), "EN dilinde ayar etiketi korunuyor");
    await page.selectOption("#setLanguage", "tr");
    await page.waitForFunction(() => document.documentElement.lang === "tr", null, {
      timeout: 5000,
    });
    const tabTrAfter = (await page.locator(tabSelector).textContent()) ?? "";
    check(tabTrAfter === tabTrBefore, `TR'ye dönünce metin geri geldi ('${tabTrAfter.trim()}')`);

    // Güncelleme kontrolü: yeni sürüm varsa "Güncelle" düğmesi çıkar.
    check(await page.locator("#ytdlpUpdateRow").isVisible(), "kurulu iken güncelleme satırı görünür");
    await page.click("#checkYtdlp");
    await page.waitForFunction(
      () => (document.querySelector("#ytdlpStatus")?.textContent ?? "").includes("2026.12.01"),
      null,
      { timeout: 10000 },
    );
    const updateText = (await page.textContent("#ytdlpStatus")).trim();
    check(updateText.includes("Yeni sürüm"), `telefonda yeni sürüm bildirildi ('${updateText}')`);
    check(await page.locator("#updateYtdlp").isVisible(), "telefonda Güncelle düğmesi görünür");
    check(
      ((await page.textContent("#updateYtdlp")) || "").includes("2026.12.01"),
      "telefonda Güncelle düğmesi sürümü yazıyor",
    );
    check((page.__calls?.latestChecks ?? []).length >= 1, "GET /ytdlp/latest çağrısı gitti");
    await page.screenshot({ path: path.join(SHOTS, "hydra-webui-ytdlp-guncelle.png") });
    check(errors.length === 0, `konsol hatası yok (${errors.join(" | ")})`);
    await page.screenshot({ path: path.join(SHOTS, "hydra-webui-ytdlp-kurulu.png") });

    // Ayarlardan çıkıp geri dönünce durum tazelenmeli (önbellekteki ayarlarla yetinilmez).
    await page.click('.tab[data-view="downloads"]');
    await page.waitForSelector("#view-downloads:not([hidden])");
    await page.click('.tab[data-view="settings"]');
    await page.waitForSelector("#settingsForm:not([hidden])");
    await page.waitForTimeout(500);
    const factAgain = (await page.textContent("#setYtdlp")).trim();
    check(factAgain.includes("2099.01.01"), `geri dönünce durum korundu: ${factAgain}`);
    check(await page.locator("#installYtdlp").isHidden(), "geri dönünce düğme hâlâ gizli");
    await page.close();
  }

  // 2) yt-dlp yok: düğme görünür → tıkla → kuruldu → düğme gizlenir, sürüm tazelenir.
  {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await mockApi(page, { available: false });
    await openSettings(page);
    await page.waitForTimeout(700);
    const fact = (await page.textContent("#setYtdlp")).trim();
    check(fact === "bulunamadı", `durum metni: ${fact}`);
    check(await page.locator("#installYtdlp").isVisible(), "yokken kur düğmesi görünür");
    check(await page.locator("#ytdlpHelp").isVisible(), "yokken yardım metni görünür");
    await page.screenshot({ path: path.join(SHOTS, "hydra-webui-ytdlp-yok.png") });

    await page.click("#installYtdlp");
    const busy = (await page.textContent("#installYtdlp")).trim();
    check(/Kuruluyor/.test(busy), `tıklayınca düğme metni: ${busy}`);

    await page.waitForFunction(
      () => /Kuruldu/.test(document.querySelector("#ytdlpStatus")?.textContent || ""),
      { timeout: 20000 },
    );
    const status = (await page.textContent("#ytdlpStatus")).trim();
    check(status.includes("Kuruldu"), `kurulum mesajı: ${status}`);
    await page.waitForTimeout(800);
    const factAfter = (await page.textContent("#setYtdlp")).trim();
    check(factAfter.includes("2099.01.01"), `sürüm tazelendi: ${factAfter}`);
    check(await page.locator("#installYtdlp").isHidden(), "kurulumdan sonra düğme gizli");
    check(errors.length === 0, `konsol hatası yok (${errors.join(" | ")})`);
    await page.screenshot({ path: path.join(SHOTS, "hydra-webui-ytdlp-kuruldu.png") });
    await page.close();
  }

  // 3) Kurulum hatası: mesaj gösterilir, düğme yeniden denenebilir kalır.
  {
    const page = await browser.newPage();
    await mockApi(page, { available: false, installError: "GitHub'a ulaşılamadı" });
    await openSettings(page);
    await page.waitForTimeout(700);
    await page.click("#installYtdlp");
    await page.waitForFunction(
      () => /ulaşılamadı/.test(document.querySelector("#ytdlpStatus")?.textContent || ""),
      { timeout: 15000 },
    );
    const status = (await page.textContent("#ytdlpStatus")).trim();
    check(status.includes("ulaşılamadı"), `hata mesajı gösterildi: ${status}`);
    check(await page.locator("#installYtdlp").isEnabled(), "hatadan sonra düğme etkin");
    const label = (await page.textContent("#installYtdlp")).trim();
    check(/kur/i.test(label) && !/Kuruluyor/.test(label), `düğme metni geri döndü: ${label}`);
    await page.close();
  }

  // 4) Torrent: probe → dosya listesi → kısmi seçim → POST /add files ile.
  {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await mockApi(page, { available: true });
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.fill("#pasteUrl", TORRENT_URL);
    await page.press("#pasteUrl", "Enter");
    await page.waitForSelector("#sheet:not([hidden])");
    await page.waitForSelector("#fileGroup:not([hidden])", { timeout: 20000 });
    await page.waitForSelector("#fileList .file-opt", { timeout: 20000 });

    const rowCount = await page.locator("#fileList .file-opt").count();
    check(rowCount === 3, `telefonda 3 dosya satırı (${rowCount})`);
    const summary = (await page.textContent("#fileSummary")).trim();
    check(summary.includes("3 dosya") && summary.includes("tümü"), `özet: ${summary}`);

    // Ortadaki dosyayı kapat → 2/3.
    await page.locator("#fileList .file-opt").nth(1).locator("input").uncheck();
    const summary2 = (await page.textContent("#fileSummary")).trim();
    check(summary2.includes("2/3"), `kısmi seçim özeti: ${summary2}`);

    // U10: değişim listeyi yeniden üretmez — aynı düğümde odak korunur.
    await page.locator("#fileList .file-opt").nth(1).locator("input").evaluate((el) => {
      el.__hydraMark = "keep";
      el.focus();
    });
    await page.keyboard.press("Space");
    const focusKept = await page.evaluate(() => {
      const active = document.activeElement;
      return Boolean(active && active.__hydraMark === "keep" && active.isConnected);
    });
    check(focusKept, "U10: seçim değişiminde odak aynı checkbox'ta kaldı");
    const summaryAll = (await page.textContent("#fileSummary")).trim();
    check(summaryAll.includes("tümü"), `U10: özet yine doğru: ${summaryAll}`);
    await page.keyboard.press("Space"); // geri al: 2/3
    const summaryBack = (await page.textContent("#fileSummary")).trim();
    check(summaryBack.includes("2/3"), `U10: geri alınınca özet 2/3: ${summaryBack}`);
    await page.screenshot({ path: path.join(SHOTS, "hydra-webui-torrent-dosyalar.png") });

    await page.click("#sheetAdd");
    let addCall = null;
    for (let i = 0; i < 40 && !addCall; i += 1) {
      await page.waitForTimeout(100);
      const calls = page.__calls?.addCalls ?? [];
      addCall = calls[0] ?? null;
    }
    check(!!addCall, "POST /add çağrısı gitti");
    check(
      JSON.stringify(addCall?.files) === JSON.stringify([0, 2]),
      `seçilen dosyalar gönderildi (${JSON.stringify(addCall?.files)})`,
    );
    check((page.__calls?.torrentSources ?? []).length === 1, "GET dosya listesi bir kez istendi");

    // "Hiçbiri" → uyarı, istek gitmez.
    await page.fill("#pasteUrl", TORRENT_URL);
    await page.press("#pasteUrl", "Enter");
    await page.waitForSelector("#fileList .file-opt", { timeout: 20000 });
    await page.click("#filesNone");
    const noneSummary = (await page.textContent("#fileSummary")).trim();
    check(noneSummary.includes("0/3"), `'Hiçbiri' seçimi kaldırdı: ${noneSummary}`);
    await page.click("#sheetAdd");
    await page.waitForTimeout(600);
    check((page.__calls?.addCalls ?? []).length === 1, "boş seçimde /add çağrısı gitmedi");
    const toast = (await page.textContent("#toast")).trim();
    check(/En az bir dosya/.test(toast), `uyarı gösterildi: ${toast}`);
    check(errors.length === 0, `konsol hatası yok (${errors.join(" | ")})`);
    await page.close();
  }

  // 4) Yavaş /ytdlp (sunucu `--version` çalıştırıyor): beklerken düğme kilitli,
  //    satır "kontrol ediliyor…" der; yanıt gelince düğme gizlenir.
  {
    const page = await browser.newPage();
    await mockApi(page, { available: true, statusDelay: 1500 });
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.click('.tab[data-view="settings"]');
    await page.waitForSelector("#settingsForm:not([hidden])", { timeout: 15000 });
    const waiting = (await page.textContent("#setYtdlp")).trim();
    check(waiting.startsWith("kontrol ediliyor"), `beklerken satır: ${waiting}`);
    check(await page.locator("#installYtdlp").isDisabled(), "beklerken kur düğmesi kilitli");
    await page.waitForFunction(
      () => /2099\.01\.01/.test(document.querySelector("#setYtdlp")?.textContent || ""),
      { timeout: 15000 },
    );
    check(await page.locator("#installYtdlp").isHidden(), "yanıt gelince düğme gizli");
    await page.close();
  }
  // 5) Telefon listesinde yeniden deneme göstergesi.
  {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await mockApi(page, { available: true });
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.waitForSelector("#list .card", { timeout: 15000 });
    const speed = (await page.textContent('#list .card [data-ref="speed"]')).trim();
    check(
      /Yeniden deneniyor 2\/5/.test(speed) && /2 sn/.test(speed),
      `telefonda yeniden deneme metni: ${speed}`,
    );
    const cls = await page.getAttribute('#list .card [data-ref="speed"]', "class");
    check((cls || "").includes("is-retry"), "telefonda retry vurgusu");
    check(errors.length === 0, `konsol hatası yok (${errors.join(" | ")})`);
    await page.screenshot({ path: path.join(SHOTS, "hydra-webui-retry.png") });
    await page.close();
  }

  // 5) Arama: sayaçlar daralır, eşleşmeyen aramada bilgi metni çıkar.
  {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await mockApi(page, { available: true });
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.waitForFunction(
      () => document.querySelectorAll("#list .card").length === 2,
      null,
      { timeout: 15000 },
    );

    const visibleCount = () =>
      page.evaluate(
        () => [...document.querySelectorAll("#list .card")].filter((el) => !el.hidden).length,
      );

    await page.fill("#searchInput", "belgesel");
    check((await visibleCount()) === 1, "aramada tek kart kaldı");
    check(
      (await page.textContent('[data-count="all"]')).trim() === "1",
      "arama sayaçları daralttı",
    );

    await page.fill("#searchInput", "zzzz-yok");
    check((await visibleCount()) === 0, "eşleşmeyen aramada kart kalmadı");
    check(await page.locator("#filterEmpty").isVisible(), "eşleşmeyen aramada bilgi metni göründü");
    check(
      (await page.textContent("#filterEmpty")).includes("zzzz-yok"),
      "bilgi metni aramayı gösteriyor",
    );

    await page.fill("#searchInput", "");
    check((await visibleCount()) === 2, "arama temizlenince iki kart geri geldi");
    check(errors.length === 0, `konsol hatası yok (${errors.join(" | ")})`);
    await page.screenshot({ path: path.join(SHOTS, "hydra-webui-arama.png") });
    await page.close();
  }

  // 6) Telefondan .torrent yükleme
  {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await mockApi(page, { available: true });
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.waitForSelector("#torrentInput", { state: "attached", timeout: 15000 });

    // Dosya seçicisini programla doldur (gerçek kullanıcı akışıyla aynı olay).
    await page.setInputFiles("#torrentInput", {
      name: "arsiv-2026.torrent",
      mimeType: "application/x-bittorrent",
      buffer: Buffer.from("d4:infod4:name7:arsiv-2026ee", "utf8"),
    });

    // Yükleme isteği Node tarafındaki mock kaydına düşer.
    let upload = null;
    for (let i = 0; i < 60 && !upload; i += 1) {
      await page.waitForTimeout(100);
      upload = page.__calls?.torrentUploads?.[0] ?? null;
    }
    check(!!upload, "POST /torrent/upload çağrısı gitti");
    check(upload?.filename === "arsiv-2026.torrent", `dosya adı gönderildi (${upload?.filename})`);
    check(
      typeof upload?.size === "number" && upload.size > 16,
      `base64 veri gönderildi (${upload?.size} karakter)`,
    );

    await page.waitForFunction(
      () => {
        const hint = document.querySelector("#torrentUploadHint");
        return hint && !hint.hidden && /Eklendi/.test(hint.textContent || "");
      },
      null,
      { timeout: 10000 },
    );
    const hint = (await page.textContent("#torrentUploadHint")).trim();
    check(hint.includes("arsiv-2026"), `başarı ipucu gösterildi ('${hint}')`);
    check(
      (await page.getAttribute("#torrentUploadHint", "class"))?.includes("is-success"),
      "ipucu başarı stilinde",
    );
    check(errors.length === 0, `konsol hatası yok (${errors.join(" | ")})`);
    await page.screenshot({ path: path.join(SHOTS, "hydra-webui-torrent-yukle.png") });
    await page.close();
  }

  // 7) Telefonda toplu içe aktarma: sayaç, yinelenen, sıralı /add çağrıları.
  {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await mockApi(page, { available: true });
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.waitForSelector("#bulkBox", { state: "attached", timeout: 15000 });

    await page.click("#bulkBox summary");
    await page.fill(
      "#bulkText",
      [
        "https://ornek.test/a.zip",
        "https://ornek.test/b.zip,",
        "https://ornek.test/a.zip",
        "bu satır bağlantı değil",
      ].join("\n"),
    );

    await page.waitForFunction(
      () => (document.querySelector("#bulkHint")?.textContent ?? "").includes("2 bağlantı hazır"),
      null,
      { timeout: 10000 },
    );
    const hint = (await page.textContent("#bulkHint")).trim();
    check(hint.includes("1 yinelenen atlandı"), `telefonda yinelenen sayıldı ('${hint}')`);
    check(hint.includes("1 satır bağlantı değil"), "telefonda bağlantı olmayan satır bildirildi");
    check(!(await page.locator("#bulkAdd").isDisabled()), "telefonda 'Tümünü ekle' etkinleşti");

    await page.click("#bulkAdd");
    let bulkCalls = [];
    for (let i = 0; i < 60; i += 1) {
      await page.waitForTimeout(100);
      bulkCalls = page.__calls?.addCalls ?? [];
      if (bulkCalls.length >= 2) break;
    }
    check(bulkCalls.length === 2, `telefonda 2 /add çağrısı gitti (${bulkCalls.length})`);
    check(
      JSON.stringify(bulkCalls.map((call) => call.url)) ===
        JSON.stringify(["https://ornek.test/a.zip", "https://ornek.test/b.zip"]),
      `telefonda bağlantılar sırayla gönderildi (${bulkCalls.map((c) => c.url).join(", ")})`,
    );
    check((await page.locator("#bulkText").inputValue()) === "", "başarıda kutu temizlendi");
    check(errors.length === 0, `konsol hatası yok (${errors.join(" | ")})`);
    await page.screenshot({ path: path.join(SHOTS, "hydra-webui-toplu.png") });
    await page.close();
  }
  // 8) Telefonda ayar yedekleme: dışa aktarma bağlantısı + içe aktarma
  {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await mockApi(page, { available: true });
    // Telefon token'ı localStorage'da tutar; dışa aktarma bağlantısı onu taşır.
    await page.addInitScript(() => localStorage.setItem("hydra.token", "testtoken123"));
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.click('.tab[data-view="settings"]');
    await page.waitForSelector("#settingsForm:not([hidden])", { timeout: 15000 });

    check(await page.locator("#exportSettings").isVisible(), "telefonda 'Ayarları indir' görünür");
    check(
      await page.locator("#importSettingsInput").count() === 1,
      "telefonda ayar dosyası seçici var",
    );

    // Dışa aktarma: indirme bağlantısı token'ı sorguda taşımalı.
    const href = await page.evaluate(() => {
      // Butona basmadan önce bağlantı kurulumunu gözlemlemek için DOM'a
      // geçici bir dinleyici koyuyoruz.
      window.__lastAnchor = null;
      const observer = new MutationObserver((records) => {
        for (const record of records) {
          for (const node of record.addedNodes) {
            if (node instanceof HTMLAnchorElement) window.__lastAnchor = node.href;
          }
        }
      });
      observer.observe(document.body, { childList: true });
      window.__anchorObserver = observer;
      return true;
    });
    check(href === true, "bağlantı gözlemcisi kuruldu");
    await page.click("#exportSettings");
    const link = await page.evaluate(() => {
      window.__anchorObserver?.disconnect();
      return window.__lastAnchor;
    });
    check(
      typeof link === "string" && link.includes("/settings/export") && link.includes("token="),
      `dışa aktarma bağlantısı token taşıyor (${link})`,
    );
    const statusText = (await page.textContent("#backupStatus")).trim();
    check(statusText.includes("İndirme başladı"), `telefonda dışa aktarma bildirimi ('${statusText}')`);

    // İçe aktarma: seçilen JSON sunucuya gider ve özet gösterilir.
    await page.setInputFiles("#importSettingsInput", {
      name: "hydra-ayarlar.json",
      mimeType: "application/json",
      buffer: Buffer.from(
        JSON.stringify({ format: "hydra-dl-settings", version: 1, settings: { maxConcurrent: 6 } }),
        "utf8",
      ),
    });
    let importCall = null;
    for (let i = 0; i < 50 && !importCall; i += 1) {
      await page.waitForTimeout(100);
      importCall = page.__calls?.importCalls?.[0] ?? null;
    }
    check(!!importCall, "POST /settings/import çağrısı gitti");
    check(importCall?.format === "hydra-dl-settings", `gönderilen gövde ayar dosyası (${importCall?.format})`);
    await page.waitForFunction(
      () => (document.querySelector("#backupStatus")?.textContent ?? "").includes("ayar güncellendi"),
      null,
      { timeout: 10000 },
    );
    const importText = (await page.textContent("#backupStatus")).trim();
    check(importText.includes("2 ayar güncellendi"), `telefonda içe aktarma özeti ('${importText}')`);
    check(importText.includes("eşzamanlı indirme"), "telefonda alan adı Türkçe etiketle yazıldı");
    check(errors.length === 0, `konsol hatası yok (${errors.join(" | ")})`);
    await page.screenshot({ path: path.join(SHOTS, "hydra-webui-yedekleme.png") });
    await page.close();
  }

  // 9) U1: adlandırılmış `downloads` SSE olayı canlı DOM'u günceller.
  {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await mockApi(page, {
      available: true,
      sseDelayMs: 800,
      sseDownloads: [
        {
          id: "dl-canli-1",
          url: "https://ornek.test/canli-guncelleme.iso",
          filename: "canli-guncelleme.iso",
          dir: "C:\\Users\\test\\Downloads",
          kind: "http",
          status: "downloading",
          totalBytes: 104857600,
          downloadedBytes: 52428800,
          segments: [],
          resumable: true,
          speedBps: 1024,
          progress: 0.5,
          error: null,
          createdAt: Date.now() - 1000,
          finishedAt: null,
          connections: 4,
          referer: null,
          mime: "application/octet-stream",
          filePath: null,
          format: null,
          swarm: null,
          source: null,
        },
      ],
    });
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.waitForSelector("#list .card", { timeout: 15000 });
    const initialText = (await page.textContent("#list")) ?? "";
    check(initialText.includes("arsiv.iso"), "SSE öncesi ilk liste HTTP'den geldi");
    await page.waitForFunction(
      () => (document.querySelector("#list")?.textContent ?? "").includes("canli-guncelleme.iso"),
      null,
      { timeout: 15000 },
    );
    check(true, "event: downloads canlı DOM'u güncelledi");
    check(errors.length === 0, `konsol hatası yok (${errors.join(" | ")})`);
    await page.close();
  }

  // 10) U2: torrent listesi yüklenirken İndir kapalı, yüklenince açık.
  {
    const page = await browser.newPage();
    await mockApi(page, { available: true, torrentFilesDelayMs: 3000 });
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.fill("#pasteUrl", TORRENT_URL);
    await page.press("#pasteUrl", "Enter");
    await page.waitForSelector("#fileGroup:not([hidden])", { timeout: 20000 });
    check(await page.locator("#sheetAdd").isDisabled(), "liste yüklenmeden İndir kapalı");
    const loadingText = (await page.textContent("#fileSummary")) ?? "";
    check(loadingText.includes("okunuyor"), `yükleniyor açıklaması: ${loadingText.trim()}`);
    await page.waitForFunction(
      () => !document.querySelector("#sheetAdd")?.disabled,
      null,
      { timeout: 15000 },
    );
    check(true, "liste loaded olunca İndir açıldı");
    await page.close();
  }

  // 11) U2: liste hatası → açıklama + İndir kapalı; zorla tıklansa da /add gitmez.
  {
    const page = await browser.newPage();
    await mockApi(page, { available: true, torrentFilesMode: "error", torrentFilesDelayMs: 50 });
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.fill("#pasteUrl", TORRENT_URL);
    await page.press("#pasteUrl", "Enter");
    await page.waitForFunction(
      () => (document.querySelector("#fileSummary")?.textContent ?? "").includes("alınamadı"),
      null,
      { timeout: 15000 },
    );
    check(await page.locator("#sheetAdd").isDisabled(), "liste hatasında İndir kapalı");
    await page.evaluate(() => {
      const btn = document.querySelector("#sheetAdd");
      btn.disabled = false;
      btn.click();
    });
    await page.waitForTimeout(500);
    check((page.__calls?.addCalls ?? []).length === 0, "hata durumunda /add çağrısı gitmedi (handler koruması)");
    const toast = (await page.textContent("#toast")).trim();
    check(/yüklenmeden/.test(toast), `handler uyarısı: ${toast}`);
    await page.close();
  }

  // 12) U2: boş liste → açıklama + İndir kapalı.
  {
    const page = await browser.newPage();
    await mockApi(page, { available: true, torrentFilesMode: "empty", torrentFilesDelayMs: 50 });
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.fill("#pasteUrl", TORRENT_URL);
    await page.press("#pasteUrl", "Enter");
    await page.waitForFunction(
      () => (document.querySelector("#fileSummary")?.textContent ?? "").includes("bulunamadı"),
      null,
      { timeout: 15000 },
    );
    check(await page.locator("#sheetAdd").isDisabled(), "boş listede İndir kapalı");
    const summary = (await page.textContent("#fileSummary")) ?? "";
    check(summary.includes("İndir kapalı"), `boş liste açıklaması: ${summary.trim()}`);
    await page.close();
  }

  // 13) G1: cihaz anahtarı sunucu `webToken` ayarını değiştirmez.
  {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await mockApi(page, { available: true });
    await page.addInitScript(() => localStorage.setItem("hydra.token", "cihaz-tokeni"));
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.click('.tab[data-view="settings"]');
    await page.waitForSelector("#settingsForm:not([hidden])", { timeout: 15000 });
    check(
      (await page.locator("#deviceToken").inputValue()) === "cihaz-tokeni",
      "cihaz alanı localStorage değerini gösteriyor",
    );
    check(
      (await page.locator("#setToken").inputValue()) === "sunucu-tokeni",
      "sunucu alanı webToken değerini gösteriyor",
    );
    // Cihaz alanını temizleyip kaydet → PUT yok, sunucu politikası değişmez.
    await page.fill("#deviceToken", "");
    await page.click("#deviceSave");
    await page.waitForTimeout(700);
    const storedAfterClear = await page.evaluate(() => localStorage.getItem("hydra.token"));
    check(!storedAfterClear, "cihaz anahtarı temizlenince localStorage boşaldı");
    check(
      (page.__calls?.savedSettings ?? []).length === 0,
      "cihaz kaydı ayarlar PUT'u göndermedi (webToken değişmedi)",
    );
    // Cihaz alanına başka değer yazıp ayarları kaydet → PUT'ta webToken hâlâ sunucu değeri.
    await page.fill("#deviceToken", "baska-cihaz-tokeni");
    await page.click("#settingsSave");
    let putBody = null;
    for (let i = 0; i < 50 && !putBody; i += 1) {
      await page.waitForTimeout(100);
      putBody = page.__calls?.savedSettings?.[0] ?? null;
    }
    check(putBody?.webToken === "sunucu-tokeni", `ayar PUT'u cihaz değerini değil webToken'ı gönderdi (${putBody?.webToken})`);
    const storedAfterSettings = await page.evaluate(() => localStorage.getItem("hydra.token"));
    check(!storedAfterSettings, "ayar kaydı cihaz anahtarını localStorage'a yazmadı");
    check(errors.length === 0, `konsol hatası yok (${errors.join(" | ")})`);
    await page.close();
  }

  // 14) U12: ayarlar 401 olsa bile cihaz bağlantı girişi görünür ve kullanılabilir.
  {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await mockApi(page, { available: true, settingsUnauthorized: true });
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.click('.tab[data-view="settings"]');
    await page.waitForSelector("#devicePanel:not([hidden])", { timeout: 15000 });
    check(await page.locator("#devicePanel").isVisible(), "401'de cihaz paneli görünür");
    check(await page.locator("#deviceToken").isEnabled(), "401'de cihaz alanı kullanılabilir");
    await page.fill("#deviceToken", "kurtarma-tokeni");
    await page.click("#deviceSave");
    await page.waitForFunction(() => localStorage.getItem("hydra.token") === "kurtarma-tokeni", null, {
      timeout: 10000,
    });
    check(true, "401'de cihaz anahtarı kaydedildi");
    check(
      (page.__calls?.savedSettings ?? []).length === 0,
      "cihaz kaydı sunucu ayarı PUT'u göndermedi",
    );
    check(await page.locator("#devicePanel").isVisible(), "kayıt sonrası cihaz paneli hâlâ görünür");
    await page.close();
  }

  // 15) B3: ayarlar 3 sn gecikse de ilk liste bekletmeden boyanır.
  {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await mockApi(page, { available: true, settingsDelayMs: 3000 });
    const startedAt = Date.now();
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.waitForSelector("#list .card", { timeout: 15000 });
    const firstPaintMs = Date.now() - startedAt;
    check(
      firstPaintMs < 2000,
      `B3 mobil: ilk liste 3 sn'lik ayarlar gecikmesine rağmen hızlı boyandı (${firstPaintMs} ms)`,
    );
    check((await page.locator("#list .card").count()) === 2, "B3 mobil: iki kart göründü");
    // Ayarlar arkadan gelir: sekmeye gidince form sonunda yüklenir.
    await page.click('.tab[data-view="settings"]');
    await page.waitForSelector("#settingsForm:not([hidden])", { timeout: 15000 });
    check(true, "B3 mobil: geciken ayarlar arkadan yüklendi");
    check(errors.length === 0, `B3 mobil konsol hatası yok (${errors.join(" | ")})`);
    await page.close();
  }

  // 16) U3: web HLS varyantı `format` olarak gider, `media` bayrağı gitmez.
  {
    const page = await browser.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await mockApi(page, { available: true, probeMode: "hls" });
    await page.goto(`${BASE}/`, { waitUntil: "domcontentloaded" });
    await page.fill("#pasteUrl", "https://cdn.example.com/master.m3u8");
    await page.press("#pasteUrl", "Enter");
    await page.waitForSelector("#sheet:not([hidden])");
    await page.waitForSelector("#formatList .opt", { timeout: 20000 });
    const variant = page.locator(
      '#formatList input[value="https://cdn.example.com/720/index.m3u8"]',
    );
    await page
      .locator('#formatList .opt:has(input[value="https://cdn.example.com/720/index.m3u8"])')
      .click();
    check(await variant.isChecked(), "U3 web: 720p varyantı seçildi");
    await page.click("#sheetAdd");
    let addCall = null;
    for (let i = 0; i < 40 && !addCall; i += 1) {
      await page.waitForTimeout(100);
      addCall = page.__calls?.addCalls?.[0] ?? null;
    }
    check(!!addCall, "U3 web: POST /add çağrısı gitti");
    check(
      addCall?.format === "https://cdn.example.com/720/index.m3u8",
      `U3 web: varyant adresi format olarak gitti (${addCall?.format})`,
    );
    check(!("media" in (addCall ?? {})), "U3 web: media bayrağı gönderilmedi");
    check(errors.length === 0, `U3 web konsol hatası yok (${errors.join(" | ")})`);
    await page.close();
  }
} finally {
  await browser.close();
  server.close();
}

console.log(failures === 0 ? "\nSONUC: PASS" : `\nSONUC: FAIL (${failures})`);
process.exit(failures === 0 ? 0 : 1);
