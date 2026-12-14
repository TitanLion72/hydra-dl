import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type Status =
  | "queued"
  | "downloading"
  | "paused"
  | "completed"
  | "failed"
  | "cancelled";

export type Kind = "http" | "media" | "hls" | "dash" | "torrent";

export interface Segment {
  index: number;
  start: number;
  end: number | null;
  done: number;
}

export interface Swarm {
  peers: number;
  seeders: number;
  /** Toplam gönderilen bayt (tohumlama). Eski kayıtlarda 0. */
  uploaded?: number;
  /** İndirilen bayt; oranın paydası. Eski kayıtlarda 0. */
  downloaded?: number;
}

/** Tohum oranı: gönderilen / indirilen. İndirilen 0 ise `null` (bilinmiyor). */
export function seedRatio(swarm: Swarm | null | undefined): number | null {
  const downloaded = swarm?.downloaded ?? 0;
  if (!swarm || downloaded <= 0) return null;
  return (swarm.uploaded ?? 0) / downloaded;
}

/** Oranı `↑ 1.25` biçiminde gösterir; bilinmiyorsa boş dize. */
export function seedRatioLabel(swarm: Swarm | null | undefined): string {
  const ratio = seedRatio(swarm);
  return ratio === null ? "" : `↑ ${ratio.toFixed(2)}`;
}

/** Geçici hatadan sonra yeniden deneme durumu. */
export interface RetryInfo {
  attempt: number;
  max: number;
  waitMs: number;
}

/** Torrent icindeki tek dosya. */
export interface TorrentFile {
  index: number;
  path: string;
  length: number;
  included: boolean;
}

export interface TorrentListing {
  name: string;
  infoHash: string;
  totalBytes: number;
  files: TorrentFile[];
}

export interface Download {
  id: string;
  url: string;
  filename: string;
  dir: string;
  kind: Kind;
  status: Status;
  totalBytes: number | null;
  downloadedBytes: number;
  segments: Segment[];
  resumable: boolean;
  speedBps: number;
  progress: number | null;
  error: string | null;
  createdAt: number;
  finishedAt: number | null;
  connections: number;
  /** Bu indirme için özel hız limiti (KB/s); `null` = küresel ayar. `0` = sınırsız. */
  speedLimitKbps: number | null;
  /** Bu indirmeden önce indirme başlamaz (RFC 3339); `null` = kısıt yok. */
  notBefore: string | null;
  referer: string | null;
  mime: string | null;
  filePath: string | null;
  format: string | null;
  swarm: Swarm | null;
  source: string | null;
  torrentFiles?: TorrentFile[] | null;
  retry?: RetryInfo | null;
}

export interface Settings {
  downloadDir: string;
  maxConcurrent: number;
  connections: number;
  speedLimitKbps: number;
  captureEnabled: boolean;
  capturePort: number;
  ytdlpPath: string;
  autoResume: boolean;
  askOnDownload: boolean;
  hunterEnabled: boolean;
  webEnabled: boolean;
  webPort: number;
  webBind: string;
  webToken: string;
  /** Web arayüzü HTTPS (kendinden imzalı) ile servis edilsin mi? */
  webTls: boolean;
  torrentEnabled: boolean;
  notifyOnFinish: boolean;
  proxyUrl: string;
  /** Arayüz dili: "tr" | "en". */
  language: string;
  /** Açılışta otomatik güncelleme kontrolü. */
  updateCheck: boolean;
  /** Panodaki bağlantıyı adres alanına otomatik doldur (varsayılan kapalı). */
  clipboardWatch: boolean;
  /** Zamanlanmış indirme başlangıcı `"HH:MM"` (boş = kısıt yok). */
  scheduleStart: string;
  /** Zamanlanmış indirme bitişi `"HH:MM"` (boş = kısıt yok). */
  scheduleEnd: string;
}

export interface CaptureStatus {
  enabled: boolean;
  running: boolean;
  port: number;
  url: string | null;
}

export interface WebStatus {
  enabled: boolean;
  running: boolean;
  port: number;
  bind: string;
  url: string | null;
  lanUrls: string[];
  tokenRequired: boolean;
  /** Sunucu HTTPS mi? */
  tls: boolean;
}

export interface YtdlpStatus {
  available: boolean;
  path: string | null;
  version: string | null;
}

/** yt-dlp güncelleme kontrolü (`check_ytdlp_update`). */
export interface YtdlpUpdateCheck {
  current: string | null;
  latest: string | null;
  updateAvailable: boolean;
  error?: string;
}

/** Ayar içe aktarma sonucu (`import_settings_from` / `POST /settings/import`). */
export interface ImportReport {
  settings: Settings;
  /** Değişen alan adları (camelCase). */
  changed: string[];
  /** Uygulanamayan istekler (ör. klasör oluşturulamadı). */
  warnings: string[];
}

export interface AppInfo {
  version: string;
  downloadDir: string;
  statePath: string;
  capture: CaptureStatus;
  web: WebStatus;
  webQr: string | null;
  ytdlp: YtdlpStatus;
  uptimeSecs: number;
}

export interface Notice {
  message: string;
  level: "success" | "error" | "info";
}

export interface FormatOption {
  id: string;
  label: string;
  ext?: string;
  height?: number;
  filesize?: number;
  vcodec?: string;
  acodec?: string;
  note?: string;
}

export interface Candidate {
  url: string;
  kind: string;
  label: string;
  size?: number;
}

export interface ProbeResult {
  ok: boolean;
  url: string;
  finalUrl: string;
  kind: "file" | "media" | "torrent" | "hls" | "dash" | "page" | "unknown" | string;
  title?: string;
  filename?: string;
  size?: number;
  mime?: string;
  durationSecs?: number;
  resumable: boolean;
  needsYtdlp: boolean;
  formats: FormatOption[];
  candidates: Candidate[];
  warnings: string[];
}

/**
 * İndirme başına seçenekler (docs/API.md §"İndirme başına seçenekler").
 * Alan yoksa küresel ayar geçerli; dolu değer yalnız bu indirmeyi etkiler.
 * Tauri komutu alan adlarıyla birebir: Rust `snake_case` → JS `camelCase`
 * (`speed_limit_kbps` → `speedLimitKbps`, `start_paused` → `startPaused`, …).
 */
export interface AddOptionsInput {
  /** KB/s; `0` = sınırsız (küresel limiti de ezer). Aralık 0..=10_000_000. */
  speedLimitKbps?: number;
  /** Parçalı indirmede eşzamanlı bağlantı sayısı. Aralık 1..=16. */
  connections?: number;
  /** `true` ise kayıt duraklatılmış başlar. */
  startPaused?: boolean;
  /** RFC 3339; bu zamandan önce indirme başlamaz. */
  notBefore?: string;
  /** Ek HTTP başlıkları (en fazla 32). */
  headers?: Record<string, string>;
  /** Bu indirme için proxy; `""` = bu indirmede proxy yok. */
  proxyUrl?: string;
}

/** Ekleme çubuğu seçeneklerinin okunması: ya seçenekler ya da tek hata metni. */
export interface AddOptionsResult {
  options?: AddOptionsInput;
  error?: string;
}

export interface AddArgs extends AddOptionsInput {
  url: string;
  dir?: string;
  filename?: string;
  media?: boolean;
  referer?: string;
  format?: string;
  /** Torrent'te indirilecek dosya indeksleri. */
  files?: number[];
}

export const api = {
  list: () => invoke<Download[]>("list_downloads"),
  add: (args: AddArgs) => invoke<Download>("add_download", { ...args }),
  probe: (url: string, media?: boolean) =>
    invoke<ProbeResult>("probe_url", { url, media }),
  listTorrentFiles: (source: string) =>
    invoke<TorrentListing>("list_torrent_files", { source }),
  setTorrentFiles: (id: string, files: number[]) =>
    invoke<void>("set_torrent_files", { id, files }),
  pause: (id: string) => invoke<void>("pause_download", { id }),
  /** Kurulumdan önce: çalışanları kuyruğa al + durumu kaydet (iptal değil). */
  pauseAllForShutdown: () => invoke<void>("pause_all_for_shutdown"),
  /** Kurulumdan vazgeçildi: kapanış kilidini aç, kuyruğu ve torrent'leri geri aç. */
  cancelShutdown: () => invoke<void>("cancel_shutdown"),
  resume: (id: string) => invoke<void>("resume_download", { id }),
  cancel: (id: string) => invoke<void>("cancel_download", { id }),
  remove: (id: string, deleteFile = false) =>
    invoke<void>("remove_download", { id, deleteFile }),
  clearFinished: (deleteFiles = false) =>
    invoke<void>("clear_finished", { deleteFiles }),
  getSettings: () => invoke<Settings>("get_settings"),
  saveSettings: (settings: Settings) =>
    invoke<Settings>("save_settings", { settings }),
  appInfo: () => invoke<AppInfo>("get_app_info"),
  /** Tam yt-dlp durumu (sürüm dahil); açılış kritik yolundan ayrı, arkadan çağrılır. */
  ytdlpStatus: () => invoke<YtdlpStatus>("get_ytdlp_status"),
  captureStatus: () => invoke<CaptureStatus>("get_capture_status"),
  webStatus: () => invoke<WebStatus>("get_web_status"),
  openDownload: (id: string) => invoke<void>("open_download", { id }),
  revealDownload: (id: string) => invoke<void>("reveal_download", { id }),
  installYtdlp: () => invoke<YtdlpStatus>("install_ytdlp"),
  checkYtdlpUpdate: () => invoke<YtdlpUpdateCheck>("check_ytdlp_update"),
  exportSettingsTo: (path: string, includeToken: boolean) =>
    invoke<string>("export_settings_to", { path, includeToken }),
  importSettingsFrom: (path: string) =>
    invoke<ImportReport>("import_settings_from", { path }),
  notifyTest: () => invoke<void>("test_notification"),
};

export function onDownloads(handler: (items: Download[]) => void): Promise<UnlistenFn> {
  return listen<Download[]>("downloads:changed", (event) => handler(event.payload));
}

export function onNotice(handler: (notice: Notice) => void): Promise<UnlistenFn> {
  return listen<Notice>("hydra:notice", (event) => handler(event.payload));
}

export interface InstallProgress {
  stage: "downloading" | "verifying" | "done" | "failed" | string;
  downloaded: number;
  total: number | null;
  error?: string;
}

export function onYtdlpInstall(
  handler: (progress: InstallProgress) => void,
): Promise<UnlistenFn> {
  return listen<InstallProgress>("ytdlp:install", (event) => handler(event.payload));
}
