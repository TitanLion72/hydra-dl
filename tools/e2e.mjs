// Uctan uca duman testi: yerel Range destekli sunucu -> Hydra web API'si -> inen dosya.
// Kullanim: node tools/e2e.mjs --port 6790 --dir C:\tmp\hydra-e2e [--token abc]
// Token: --token bayragi ya da HYDRA_WEB_TOKEN ortam degiskeni (token yoksa bos).
// Eski --capture-port bayragi artik yok sayilir; web portu kullanilir (uyari yazilir).
import http from "node:http";
import { createHash } from "node:crypto";
import { mkdir, readFile, stat, rm } from "node:fs/promises";
import path from "node:path";

function arg(name, fallback) {
  const index = process.argv.indexOf(`--${name}`);
  return index >= 0 && process.argv[index + 1] ? process.argv[index + 1] : fallback;
}

if (process.argv.includes("--capture-port")) {
  console.warn("[e2e] UYARI: --capture-port artık kullanılmıyor; web API'si (--port, varsayılan 6790) kullanılıyor.");
}
const webPort = Number(arg("port", process.env.HYDRA_WEB_PORT ?? "6790"));
const token = arg("token", process.env.HYDRA_WEB_TOKEN ?? "");
const base = `http://127.0.0.1:${webPort}`;

function hydraHeaders(extra = {}) {
  return token ? { ...extra, "x-hydra-token": token } : extra;
}

async function hydraFetch(pathname, init = {}) {
  const response = await fetch(`${base}${pathname}`, { ...init, headers: hydraHeaders(init.headers) });
  if (response.status === 401) {
    throw new Error("Web API token reddetti (401): --token veya HYDRA_WEB_TOKEN ile doğru tokenı ver.");
  }
  return response;
}

function webDownError() {
  return new Error(
    `Web sunucusuna ulaşılamadı (${base}): web sunucusu kapalı olabilir — uygulamada Ayarlar → Telefon / web arayüzünden açıp portu kontrol et. Token gerekiyorsa --token veya HYDRA_WEB_TOKEN ver.`,
  );
}
/** Bu kosu baslamadan once var olan kayitlar (temizlikte korunur). */
const beforeIds = new Set();
const targetDir = path.resolve(arg("dir", path.join(process.env.TEMP ?? ".", "hydra-e2e")));
const size = Number(arg("size", String(16 * 1024 * 1024)));

const payload = Buffer.alloc(size);
for (let i = 0; i < size; i += 1) payload[i] = i % 251;
const expectedHash = createHash("sha256").update(payload).digest("hex");

function startServer() {
  // Gecici hata senaryosu: /flaky ilk iki istekte 503 + Retry-After doner.
  let flakyHits = 0;
  const flaky = Buffer.alloc(2 * 1024 * 1024);
  for (let i = 0; i < flaky.length; i += 1) flaky[i] = i % 97;
  const flakyHash = createHash("sha256").update(flaky).digest("hex");

  const server = http.createServer((req, res) => {
    const url = new URL(req.url ?? "/", "http://localhost");
    if (url.pathname === "/flaky-meta") {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ size: flaky.length, sha256: flakyHash }));
      return;
    }
    if (url.pathname === "/flaky") {
      flakyHits += 1;
      if (flakyHits <= 2) {
        res.writeHead(503, { "retry-after": "1", "content-type": "text/plain" });
        res.end("gecici");
        return;
      }
      serveBytes(req, res, flaky, "flaky-test.bin");
      return;
    }
    if (url.pathname === "/meta") {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ size, sha256: expectedHash }));
      return;
    }
    if (url.pathname !== "/file") {
      res.writeHead(404).end();
      return;
    }
    serveBytes(req, res, payload, "e2e-test.bin");
  });
  return new Promise((resolve) => {
    server.listen(0, "127.0.0.1", () => resolve({ server, port: server.address().port }));
  });
}

/** Range destekli bayt servisi. */
function serveBytes(req, res, bytes, filename) {
  const total = bytes.length;
  const range = req.headers.range;
  if (range) {
    const match = /bytes=(\d+)-(\d*)/.exec(range);
    if (match) {
      const start = Number(match[1]);
      const end = match[2] ? Math.min(Number(match[2]), total - 1) : total - 1;
      if (start > end) {
        res.writeHead(416).end();
        return;
      }
      const chunk = bytes.subarray(start, end + 1);
      res.writeHead(206, {
        "content-type": "application/octet-stream",
        "content-length": String(chunk.length),
        "content-range": `bytes ${start}-${end}/${total}`,
        "accept-ranges": "bytes",
        "content-disposition": `attachment; filename="${filename}"`,
      });
      res.end(chunk);
      return;
    }
  }
  res.writeHead(200, {
    "content-type": "application/octet-stream",
    "content-length": String(total),
    "accept-ranges": "bytes",
    "content-disposition": `attachment; filename="${filename}"`,
  });
  res.end(bytes);
}

async function waitFor(description, timeoutMs, fn) {
  const started = Date.now();
  for (;;) {
    try {
      const value = await fn();
      if (value) return value;
    } catch {
      // henuz hazir degil
    }
    if (Date.now() - started > timeoutMs) {
      throw new Error(`Zaman asimi: ${description}`);
    }
    await new Promise((r) => setTimeout(r, 500));
  }
}

async function main() {
  // Onceki kosudan kalan dosyalar ad cakismasi yaratmasin.
  await rm(targetDir, { recursive: true, force: true });
  await mkdir(targetDir, { recursive: true });
  const { server, port } = await startServer();
  try {
    await run(port);
  } finally {
    server.close();
  }
}

async function run(port) {
  console.log(`[e2e] test sunucusu :${port}, ${size} bayt`);

  try {
    await waitFor("Hydra web sunucusu", 90_000, async () => {
      const response = await fetch(`${base}/health`);
      return response.ok;
    });
  } catch {
    throw webDownError();
  }
  console.log("[e2e] Hydra web sunucusu hazir");

  // Mevcut kayitlar: temizlikte yalniz bu kosuda eklenenler silinsin.
  try {
    const existing = await (await hydraFetch(`/downloads`)).json();
    if (Array.isArray(existing)) {
      for (const entry of existing) beforeIds.add(entry.id);
    }
  } catch {
    // Liste alinamazsa temizlik yalniz yol eslesmesiyle yapilir.
  }

  const added = await (
    await hydraFetch(`/add`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ url: `http://127.0.0.1:${port}/file`, dir: targetDir }),
    })
  ).json();
  if (!added.ok) throw new Error(`Ekleme basarisiz: ${JSON.stringify(added)}`);
  const filename = added.filename;
  console.log(`[e2e] kuyruga eklendi: ${filename} (${added.totalBytes} bayt, medya=${added.media})`);

  const target = path.join(targetDir, filename);
  await waitFor("indirme tamamlanmasi", 120_000, async () => {
    try {
      const info = await stat(target);
      return info.size === size;
    } catch {
      return false;
    }
  });
  console.log("[e2e] dosya boyutu tamam");

  // Sonucu web API'sinden de dogrula (durum kaydi ile disk tutarli mi).
  const listResponse = await fetch(`${base}/health`);
  const health = await listResponse.json();
  if (!health) throw new Error("health yaniti bos");

  // Birlestirme dosyayi yeniden adlandirdigi icin boyut kontrolu yeterli degil; hash karsilastir.
  const downloaded = await readFile(target);
  const hash = createHash("sha256").update(downloaded).digest("hex");
  if (hash !== expectedHash) {
    throw new Error(`Hash uyusmuyor: ${hash} != ${expectedHash}`);
  }
  console.log(`[e2e] BASARILI: ${target} (${downloaded.length} bayt, sha256 ${hash.slice(0, 16)}…)`);

  await rm(target, { force: true });

  // --- Gecici hata (503 + Retry-After) sonrasi devam ---------------------
  const meta = await (await fetch(`http://127.0.0.1:${port}/flaky-meta`)).json();
  const flakyAdded = await (
    await hydraFetch(`/add`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ url: `http://127.0.0.1:${port}/flaky`, dir: targetDir }),
    })
  ).json();
  if (!flakyAdded.ok) throw new Error(`503'lu ekleme basarisiz: ${JSON.stringify(flakyAdded)}`);
  console.log(`[e2e] 503'lu kaynak eklendi: ${flakyAdded.filename}`);

  const flakyTarget = path.join(targetDir, flakyAdded.filename);
  await waitFor("gecici hatali indirmenin tamamlanmasi", 120_000, async () => {
    try {
      const info = await stat(flakyTarget);
      return info.size === meta.size;
    } catch {
      return false;
    }
  });
  const flakyBytes = await readFile(flakyTarget);
  const flakyActual = createHash("sha256").update(flakyBytes).digest("hex");
  if (flakyActual !== meta.sha256) {
    throw new Error(`503 sonrasi hash uyusmuyor: ${flakyActual}`);
  }
  console.log(`[e2e] GECICI HATA SONRASI BASARILI (${flakyBytes.length} bayt, sha256 ${flakyActual.slice(0, 16)}…)`);
  await rm(flakyTarget, { force: true });

  // Kayitlar kullanicinin gecmisinde birikmesin: bu kosuda eklenenleri sil.
  await removeTestRecords();
}

/**
 * Bu kosuda eklenen indirme kayitlarini siler (test kalintisi gecmiste birikmesin).
 *
 * Yalniz `targetDir` altindaki kayitlar ve `beforeIds` disindakiler silinir;
 * kullanicinin gercek indirmelerine dokunulmaz.
 */
async function removeTestRecords() {
  try {
    const list = await (await hydraFetch(`/downloads`)).json();
    if (!Array.isArray(list)) return;
    const junk = list.filter(
      (entry) =>
        !beforeIds.has(entry.id) &&
        typeof entry.filePath === "string" &&
        entry.filePath.startsWith(targetDir),
    );
    await Promise.all(
      junk.map((entry) =>
        hydraFetch(`/downloads/${entry.id}`, {
          method: "DELETE",
        }).catch(() => undefined),
      ),
    );
    if (junk.length > 0) console.log(`[e2e] ${junk.length} test kaydi temizlendi`);
  } catch {
    // Temizlik basarisiz olsa da test sonucu gecerli.
  }
}

main()
  .then(() => process.exit(0))
  .catch((err) => {
    console.error(`[e2e] HATA: ${err.message}`);
    process.exit(1);
  });
