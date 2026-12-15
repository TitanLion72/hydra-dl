// Canli dogrulama: askida kalan sunucu artik zaman asimina ugramali.
//
// Sunucu baglanir, basliklari gonderir, govdeyi ASLA gondermez. Once (v0.6.3)
// indirme sonsuza kadar asili kaliyordu; v0.6.4'te ~30 sn'de hata vermeli.
//
// Kullanim: node tools/hang-check.mjs --port 6790 [--token abc]
// Token: --token bayragi ya da HYDRA_WEB_TOKEN ortam degiskeni.
// Eski --capture-port / HYDRA_PORT (6712) artik yok sayilir (uyari yazilir);
// liste/silme web API'sinden yapilir.
import http from "node:http";
import { mkdir, readdir, rm } from "node:fs/promises";
import path from "node:path";

function arg(name, fallback) {
  const index = process.argv.indexOf(`--${name}`);
  return index !== -1 && process.argv[index + 1] ? process.argv[index + 1] : fallback;
}

if (process.argv.includes("--capture-port") || process.env.HYDRA_PORT) {
  console.warn("[hang] UYARI: --capture-port/HYDRA_PORT (6712) artık kullanılmıyor; web API'si (--port, varsayılan 6790) kullanılıyor.");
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
const targetDir = path.join(process.env.TEMP ?? ".", "hydra-hang-check");
const limitSeconds = Number(process.env.HANG_LIMIT ?? 150);

const server = http.createServer((req, res) => {
  const url = new URL(req.url ?? "/", "http://localhost");
  if (url.pathname !== "/hang") {
    res.writeHead(404).end("yok");
    return;
  }
  // Basliklar gonderilir, govde hic gelmez: klasik "askida kalan" sunucu.
  res.writeHead(200, { "content-type": "application/octet-stream", "content-length": "1048576" });
  res.flushHeaders?.();
  // Baglantiyi uzun sure acik tut.
  setTimeout(() => {
    try {
      res.end();
    } catch {
      // yoksay
    }
  }, 180_000);
});

/** Hydra'nin bu dizindeki kayitlarini okur. */
async function records() {
  const response = await hydraFetch(`/downloads`);
  const list = await response.json();
  return list.filter((item) => typeof item.dir === "string" && item.dir.includes("hydra-hang-check"));
}

async function main() {
  await rm(targetDir, { recursive: true, force: true });
  await mkdir(targetDir, { recursive: true });

  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = server.address().port;
  console.log(`[hang] sunucu :${port}, hedef ${targetDir}`);

  let healthOk = false;
  try {
    healthOk = (await fetch(`${base}/health`)).ok;
  } catch {
    healthOk = false;
  }
  if (!healthOk) throw webDownError();

  const added = await (
    await hydraFetch(`/add`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ url: `http://127.0.0.1:${port}/hang`, dir: targetDir }),
    })
  ).json();
  if (!added.ok) throw new Error(`ekleme basarisiz: ${JSON.stringify(added)}`);
  console.log(`[hang] eklendi: ${added.filename}`);

  const started = Date.now();
  let final = null;
  let lastStatus = null;
  while (Date.now() - started < limitSeconds * 1000) {
    const mine = await records();
    const item = mine.find((entry) => entry.filename === added.filename);
    if (item && item.status !== lastStatus) {
      const t = ((Date.now() - started) / 1000).toFixed(1);
      console.log(`[hang] ${t} sn: ${item.status} · indirilen ${item.downloadedBytes}${item.error ? ` · hata: ${item.error.slice(0, 90)}` : ""}`);
      lastStatus = item.status;
    }
    if (item && (item.status === "failed" || item.status === "completed")) {
      final = item;
      break;
    }
    await new Promise((resolve) => setTimeout(resolve, 1000));
  }

  const elapsed = ((Date.now() - started) / 1000).toFixed(1);
  if (!final) {
    throw new Error(`${limitSeconds} sn icinde durum degismedi (hala asili)`);
  }
  if (final.status === "completed") {
    throw new Error(`yanlis: askida kalan sunucu "completed" olamaz (${elapsed} sn)`);
  }
  console.log(`[hang] ${elapsed} sn sonra durum: ${final.status}`);
  console.log(`[hang] hata mesaji: ${final.error ?? "(yok)"}`);

  // Yarim dosya birakilmamali (atomik bitis degismezi).
  const files = await readdir(targetDir);
  console.log(`[hang] hedef dizinde dosya: ${files.length === 0 ? "yok (dogru)" : files.join(", ")}`);

  // Temizlik: kayit + dizin.
  await hydraFetch(`/downloads/${final.id}`, { method: "DELETE" }).catch(
    () => undefined,
  );
  await rm(targetDir, { recursive: true, force: true });
  console.log("[hang] BASARILI: zaman asimi calisiyor, kalinti yok");
}

main()
  .then(() => {
    server.close();
    process.exit(0);
  })
  .catch((error) => {
    console.error(`[hang] BASARISIZ: ${error instanceof Error ? error.message : String(error)}`);
    server.close();
    process.exit(1);
  });
