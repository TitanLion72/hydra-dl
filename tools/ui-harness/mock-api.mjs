// Sahte `src/api.ts` modülü.
//
// run.mjs bu dosyanın *kaynağını* `/src/api.ts` isteğine olduğu gibi servis eder;
// böylece arayüz Tauri olmadan gerçek tarayıcıda çalışır. Burada yalnız arayüzün
// `./api` üzerinden kullandığı üç dışa aktarım (api, onDownloads, onNotice) vardır.
//
// Çağrı kayıtları `window.__hydraCalls`, hazır veriler `window.__hydraMock` altında.

const NOW = Date.now();

const DOWNLOAD_DIR = "C:\\Users\\ornek\\Downloads\\Hydra";

const SETTINGS = {
  downloadDir: DOWNLOAD_DIR,
  maxConcurrent: 3,
  connections: 8,
  speedLimitKbps: 0,
  captureEnabled: true,
  capturePort: 6712,
  ytdlpPath: "",
  autoResume: true,
  askOnDownload: false,
  hunterEnabled: false,
  webEnabled: true,
  webPort: 6790,
  webBind: "0.0.0.0",
  webToken: "ev2026",
  webTls: false,
  torrentEnabled: true,
  notifyOnFinish: true,
  updateCheck: true,
  clipboardWatch: false,
  scheduleStart: "",
  scheduleEnd: "",
  proxyUrl: "",
  language: "tr",
};

const APP_INFO = {
  version: "0.2.0",
  downloadDir: DOWNLOAD_DIR,
  statePath: "C:\\Users\\ornek\\AppData\\Roaming\\hydra-dl\\downloads.json",
  capture: {
    enabled: true,
    running: true,
    port: 6712,
    url: "http://127.0.0.1:6712",
  },
  web: {
    enabled: true,
    running: true,
    port: 6790,
    bind: "0.0.0.0",
    url: "http://127.0.0.1:6790",
    lanUrls: ["http://192.168.1.42:6790"],
    tokenRequired: true,
    tls: false,
  },
  webQr: null,
  // Gerçek backend ile aynı sözleşme: `appInfo` ucuzdur, sürüm gelmez;
  // sürüm `ytdlpStatus` ile arkadan alınır (B3 ayrımı).
  ytdlp: {
    available: true,
    path: "C:\\tools\\yt-dlp.exe",
    version: null,
  },
  uptimeSecs: 3720,
};

const DOWNLOADS = [
  {
    id: "dl-http-1",
    url: "https://cdn.example.com/belgesel-4k.mp4",
    filename: "belgesel-4k.mp4",
    dir: DOWNLOAD_DIR,
    kind: "http",
    status: "downloading",
    totalBytes: 734003200,
    downloadedBytes: 268435456,
    segments: [
      { index: 0, start: 0, end: 183500799, done: 183500800 },
      { index: 1, start: 183500800, end: 367001599, done: 84934656 },
      { index: 2, start: 367001600, end: 550502399, done: 0 },
      { index: 3, start: 550502400, end: 734003199, done: 0 },
    ],
    resumable: true,
    speedBps: 5242880,
    progress: 0.3657,
    error: null,
    createdAt: NOW - 60000,
    finishedAt: null,
    connections: 8,
    referer: null,
    mime: "video/mp4",
    filePath: null,
    format: null,
    swarm: null,
    source: "web",
  },
  {
    id: "dl-torrent-2",
    url: "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=arsiv-2026",
    filename: "arsiv-2026.tar.zst",
    dir: DOWNLOAD_DIR,
    kind: "torrent",
    status: "completed",
    totalBytes: 2147483648,
    downloadedBytes: 2147483648,
    segments: [],
    resumable: true,
    speedBps: 0,
    progress: 1,
    error: null,
    createdAt: NOW - 3600000,
    finishedAt: NOW - 600000,
    connections: 0,
    referer: null,
    mime: null,
    filePath: `${DOWNLOAD_DIR}\\arsiv-2026.tar.zst`,
    format: null,
    swarm: { peers: 0, seeders: 0 },
    source: "extension",
  },
  {
    id: "dl-media-3",
    url: "https://video.example.net/ders-12.mp4",
    filename: "ders-12.mp4",
    dir: DOWNLOAD_DIR,
    kind: "media",
    status: "failed",
    totalBytes: null,
    downloadedBytes: 1048576,
    segments: [],
    resumable: false,
    speedBps: 0,
    progress: null,
    error: "Bağlantı zaman aşımına uğradı (HTTP 504)",
    createdAt: NOW - 900000,
    finishedAt: NOW - 880000,
    connections: 1,
    referer: "https://video.example.net/izle/12",
    mime: "video/mp4",
    filePath: `${DOWNLOAD_DIR}\\ders-12.mp4.hydra-tmp`,
    format: "137+140",
    swarm: null,
    source: null,
  },
  {
    id: "dl-torrent-4",
    url: "magnet:?xt=urn:btih:fedcba9876543210fedcba9876543210fedcba98&dn=koleksiyon",
    filename: "koleksiyon",
    dir: DOWNLOAD_DIR,
    kind: "torrent",
    status: "downloading",
    totalBytes: 3145728000,
    downloadedBytes: 943718400,
    segments: [],
    resumable: true,
    speedBps: 3145728,
    progress: 0.3,
    error: null,
    createdAt: NOW - 120000,
    finishedAt: null,
    connections: 0,
    referer: null,
    mime: null,
    filePath: null,
    format: null,
    swarm: { peers: 12, seeders: 12, uploaded: 943718400, downloaded: 943718400 },
    source: "magnet",
    torrentFiles: [
      { index: 0, path: "bolum-01.mkv", length: 1572864000, included: true },
      { index: 1, path: "bolum-02.mkv", length: 1572864000, included: true },
      { index: 2, path: "afis.jpg", length: 524288, included: false },
    ],
  },
  {
    id: "dl-retry-5",
    url: "https://yavas.example.com/arsiv.iso",
    filename: "arsiv.iso",
    dir: DOWNLOAD_DIR,
    kind: "http",
    status: "downloading",
    totalBytes: 1073741824,
    downloadedBytes: 268435456,
    segments: [
      { index: 0, start: 0, end: 536870911, done: 268435456 },
      { index: 1, start: 536870912, end: 1073741823, done: 0 },
    ],
    resumable: true,
    speedBps: 0,
    progress: 0.25,
    error: null,
    createdAt: NOW - 300000,
    finishedAt: null,
    connections: 2,
    referer: null,
    mime: "application/octet-stream",
    filePath: null,
    format: null,
    swarm: null,
    source: null,
    retry: { attempt: 3, max: 5, waitMs: 4000 },
  },
];

const PROBE_RESULT = {
  ok: true,
  url: "https://example.com/video.mp4",
  finalUrl: "https://cdn.example.com/video.mp4",
  kind: "media",
  title: "Örnek video — 4K belgesel",
  filename: "ornek-video.mp4",
  size: 734003200,
  mime: "video/mp4",
  durationSecs: 754,
  resumable: true,
  needsYtdlp: true,
  formats: [
    {
      id: "direct",
      label: "Doğrudan dosya (mp4)",
      ext: "mp4",
      filesize: 734003200,
      note: "en iyi tek dosya",
    },
    {
      id: "137",
      label: "1080p · mp4",
      ext: "mp4",
      height: 1080,
      filesize: 524288000,
      vcodec: "avc1.640028",
      acodec: "none",
    },
    {
      id: "140",
      label: "Ses · m4a",
      ext: "m4a",
      filesize: 18874368,
      vcodec: "none",
      acodec: "mp4a.40.2",
      note: "video ile birleştirilir",
    },
  ],
  candidates: [
    {
      url: "https://cdn.example.com/video.mp4",
      kind: "media",
      label: "Ana kaynak",
      size: 734003200,
    },
    {
      url: "https://yedek.example.org/video.mp4",
      kind: "media",
      label: "Yedek kaynak",
      size: 734003200,
    },
  ],
  warnings: ["Bu sayfada 2 reklam bağlantısı atlandı."],
};

const TORRENT_PROBE_RESULT = {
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
};

// HLS master probe'u: formats varyant adresleridir, en yüksek bant önce gelir.
const HLS_PROBE_RESULT = {
  ok: true,
  url: "https://cdn.example.com/master.m3u8",
  finalUrl: "https://cdn.example.com/master.m3u8",
  kind: "hls",
  title: null,
  filename: "master.ts",
  size: null,
  mime: null,
  resumable: true,
  needsYtdlp: false,
  formats: [
    {
      id: "https://cdn.example.com/1080/index.m3u8",
      label: "1080p · 5,0 Mbps",
      ext: "m3u8",
      height: 1080,
      note: "HLS varyantı",
    },
    {
      id: "https://cdn.example.com/720/index.m3u8",
      label: "720p · 1,2 Mbps",
      ext: "m3u8",
      height: 720,
      note: "HLS varyantı",
    },
  ],
  candidates: [],
  warnings: [],
};

// DASH probe'u: formats `dash:{adaptation}/{repId}` kimlikleridir, en yüksek bant önce gelir.
const DASH_PROBE_RESULT = {
  ok: true,
  url: "https://cdn.example.com/manifest.mpd",
  finalUrl: "https://cdn.example.com/manifest.mpd",
  kind: "dash",
  title: null,
  filename: "manifest.mp4",
  size: null,
  mime: null,
  resumable: true,
  needsYtdlp: false,
  formats: [
    {
      id: "dash:0/v1080",
      label: "1080p · 3,0 Mbps · AVC",
      ext: "mpd",
      height: 1080,
      vcodec: "avc1.640028",
      note: "DASH temsili",
    },
    {
      id: "dash:0/v360",
      label: "360p · 0,5 Mbps · AVC",
      ext: "mpd",
      height: 360,
      vcodec: "avc1.4d401e",
      note: "DASH temsili",
    },
  ],
  candidates: [],
  warnings: [],
};

const TORRENT_LISTING = {
  name: "arsiv-2026",
  infoHash: "0123456789abcdef0123456789abcdef01234567",
  totalBytes: 3145728000,
  files: [
    { index: 0, path: "bolum-01.mkv", length: 1572864000, included: true },
    { index: 1, path: "bolum-02.mkv", length: 1572864000, included: true },
    { index: 2, path: "afis.jpg", length: 524288, included: true },
  ],
};

const calls = {
  list: 0,
  add: [],
  probe: [],
  pause: [],
  resume: [],
  cancel: [],
  remove: [],
  clearFinished: [],
  getSettings: 0,
  saveSettings: [],
  appInfo: 0,
  captureStatus: 0,
  webStatus: 0,
  openDownload: [],
  revealDownload: [],
};

let listHandler = null;

const wait = () => new Promise((resolve) => setTimeout(resolve, 60));

export const api = {
  list: async () => {
    calls.list += 1;
    await wait();
    return [];
  },
  add: async (args) => {
    calls.add.push({ ...args });
    await wait();
    // Senaryo parametresi: `window.__hydraMock.addError = true` başarısız
    // eklemeyi taklit eder (U6: hata yolunda seçenekler korunmalı).
    if (window.__hydraMock?.addError) throw new Error("mock ekleme hatası");
    return { ...DOWNLOADS[0], id: `dl-added-${calls.add.length}`, url: args.url };
  },
  listTorrentFiles: async (source) => {
    calls.listTorrentFiles = (calls.listTorrentFiles ?? 0) + 1;
    calls.torrentSources = calls.torrentSources ?? [];
    calls.torrentSources.push(source);
    await wait();
    // Senaryo parametreleri: `window.__hydraMock.torrentFiles =`
    // `{ delayMs, error, empty }`. Gecikme, İncele panelinin "liste
    // gelmeden İndir kapalı mı?" yarışını kanıtlamak içindir.
    const cfg = window.__hydraMock?.torrentFiles ?? {};
    if (cfg.delayMs > 0) await new Promise((resolve) => setTimeout(resolve, cfg.delayMs));
    if (cfg.error) {
      throw new Error(cfg.error === true ? "mock torrent liste hatası" : String(cfg.error));
    }
    if (cfg.empty) return { ...TORRENT_LISTING, files: [] };
    return {
      ...TORRENT_LISTING,
      files: TORRENT_LISTING.files.map((file) => ({ ...file })),
    };
  },
  setTorrentFiles: async (id, files) => {
    calls.setTorrentFiles = calls.setTorrentFiles ?? [];
    calls.setTorrentFiles.push({ id, files });
    await wait();
  },
  probe: async (url, media) => {
    calls.probe.push({ url, media });
    await wait();
    if (/^magnet:|\.torrent($|\?)/i.test(url)) {
      return { ...TORRENT_PROBE_RESULT, url, finalUrl: url };
    }
    if (/\.m3u8($|\?)/i.test(url)) {
      return { ...HLS_PROBE_RESULT, url, finalUrl: url };
    }
    if (/\.mpd($|\?)/i.test(url)) {
      return { ...DASH_PROBE_RESULT, url, finalUrl: url };
    }
    // Yedek aday: panelin yeniden probe ile güncellendiği ayırt edilsin.
    if (url.startsWith("https://yedek.example.org/")) {
      return {
        ...PROBE_RESULT,
        url,
        finalUrl: url,
        title: "Yedek kaynak — belgesel",
        filename: "yedek-video.mp4",
      };
    }
    return { ...PROBE_RESULT, url, finalUrl: PROBE_RESULT.finalUrl };
  },
  pause: async (id) => {
    calls.pause.push(id);
  },
  // Kurulumdan önce arayüz bunu çağırır; hızlı dönmeli (senaryo beklemesin).
  pauseAllForShutdown: async () => {
    calls.pauseAllForShutdown = (calls.pauseAllForShutdown ?? 0) + 1;
  },
  // Kurulum başarısız olunca kurtarma yolu: kilit açılır, kuyruk devam eder.
  cancelShutdown: async () => {
    calls.cancelShutdown = (calls.cancelShutdown ?? 0) + 1;
  },
  resume: async (id) => {
    calls.resume.push(id);
  },
  cancel: async (id) => {
    calls.cancel.push(id);
  },
  remove: async (id, deleteFile) => {
    calls.remove.push({ id, deleteFile });
  },
  clearFinished: async (deleteFiles) => {
    calls.clearFinished.push({ deleteFiles });
  },
  getSettings: async () => {
    calls.getSettings += 1;
    await wait();
    // U5: `window.__hydraMock.delayMs.getSettings` gecikmesiyle geç gelen
    // yanıtın kirli alanı ezmediği denenir.
    const extra = window.__hydraMock?.delayMs?.getSettings ?? 0;
    if (extra > 0) await new Promise((resolve) => setTimeout(resolve, extra));
    return { ...SETTINGS };
  },
  saveSettings: async (settings) => {
    calls.saveSettings.push({ ...settings });
    await wait();
    return { ...settings };
  },
  appInfo: async () => {
    calls.appInfo += 1;
    await wait();
    // Gecikme taklidi: `window.__hydraMock.delayMs.appInfo` (arayüz bloklamamalı).
    const extra = window.__hydraMock?.delayMs?.appInfo ?? 0;
    if (extra > 0) await new Promise((resolve) => setTimeout(resolve, extra));
    return { ...APP_INFO };
  },
  ytdlpStatus: async () => {
    calls.ytdlpStatus = (calls.ytdlpStatus ?? 0) + 1;
    await wait();
    // Gecikme taklidi: `window.__hydraMock.delayMs.ytdlpStatus`
    // (soğuk `--version` sorgusu; açılış bunu beklememeli).
    const extra = window.__hydraMock?.delayMs?.ytdlpStatus ?? 0;
    if (extra > 0) await new Promise((resolve) => setTimeout(resolve, extra));
    return { ...APP_INFO.ytdlp, version: "2026.10.01" };
  },
  captureStatus: async () => {
    calls.captureStatus += 1;
    return { ...APP_INFO.capture };
  },
  webStatus: async () => {
    calls.webStatus += 1;
    return { ...APP_INFO.web };
  },
  openDownload: async (id) => {
    calls.openDownload.push(id);
  },
  revealDownload: async (id) => {
    calls.revealDownload.push(id);
  },
  installYtdlp: async () => {
    calls.installYtdlp = (calls.installYtdlp ?? 0) + 1;
    return { available: true, path: "C:/mock/bin/yt-dlp.exe", version: "2026.10.21" };
  },
  exportSettingsTo: async (path, includeToken) => {
    calls.exportSettingsTo = calls.exportSettingsTo ?? [];
    calls.exportSettingsTo.push({ path, includeToken });
    return path;
  },
  importSettingsFrom: async (path) => {
    calls.importSettingsFrom = calls.importSettingsFrom ?? [];
    calls.importSettingsFrom.push(path);
    return {
      settings: { ...SETTINGS, maxConcurrent: 6 },
      changed: ["maxConcurrent", "webPort"],
      warnings: [],
    };
  },
  checkYtdlpUpdate: async () => {
    calls.checkYtdlpUpdate = (calls.checkYtdlpUpdate ?? 0) + 1;
    return {
      current: "2026.10.21",
      latest: "2026.11.01",
      updateAvailable: true,
    };
  },
  notifyTest: async () => {
    calls.notifyTest = (calls.notifyTest ?? 0) + 1;
  },
};

/** `src/api.ts` ile aynı yardımcı: tohum oranı etiketi. */
export function seedRatioLabel(swarm) {
  const downloaded = swarm?.downloaded ?? 0;
  if (!swarm || downloaded <= 0) return "";
  const ratio = (swarm.uploaded ?? 0) / downloaded;
  return `↑ ${ratio.toFixed(2)}`;
}

export function onDownloads(handler) {
  listHandler = handler;
  // Anlık durum: kuyruk henüz boş, 3 kayıt `pushList()` ile olay üzerinden gelir.
  handler([]);
  return Promise.resolve(() => {
    listHandler = null;
  });
}

export function onNotice(handler) {
  return Promise.resolve(() => {});
}

// `src/api.ts` her `on*` dinleyicisi için export verir; mock aynı yüzeyi
// sağlamalı, yoksa arayüz import aşamasında patlar.
export function onYtdlpInstall(handler) {
  return Promise.resolve(() => {});
}

window.__hydraCalls = calls;
window.__hydraMock = {
  settings: SETTINGS,
  appInfo: APP_INFO,
  downloads: DOWNLOADS,
  probe: PROBE_RESULT,
  pushList: () => {
    if (!listHandler) return false;
    // Yeni alanlar gerçek backend'de her kayıtta var (`null` = küresel ayar).
    listHandler(DOWNLOADS.map((item) => ({ speedLimitKbps: null, notBefore: null, ...item })));
    return true;
  },
  /** Senaryonun ürettiği listeyi olay üzerinden gönderir (canlı detay testi). */
  pushCustom: (items) => {
    if (!listHandler) return false;
    listHandler(items.map((item) => ({ speedLimitKbps: null, notBefore: null, ...item })));
    return true;
  },
  /**
   * Sanal liste testi: `count` kayıt gönderir (200+ senaryosu).
   * Durumlar karışık ki toplu işlem uygunluğu da denenebilsin.
   */
  pushMany: (count = 300) => {
    if (!listHandler) return false;
    const template = DOWNLOADS[0];
    const items = Array.from({ length: count }, (_, index) => ({
      ...template,
      id: `dl-many-${index}`,
      url: `https://cdn.example.com/dosya-${index}.mp4`,
      filename: `dosya-${String(index).padStart(3, "0")}.mp4`,
      status: index === 0 ? "downloading" : index === 1 ? "paused" : "completed",
      progress: index <= 1 ? 0.42 : 1,
      // Tutarlı olsun: gerçek sunucu baytları ilerlemeyle uyumlu gönderir.
      downloadedBytes: Math.round(template.totalBytes * (index <= 1 ? 0.42 : 1)),
      speedBps: index === 0 ? 1048576 : 0,
      error: null,
      createdAt: NOW - index * 1000,
      finishedAt: index > 1 ? NOW - index * 1000 : null,
      segments: [],
    }));
    listHandler(items);
    return true;
  },
};
