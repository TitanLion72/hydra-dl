/* Biçimlendirme yardımcıları — boyut, süre ve tür etiketi metinleri. */
import { t } from "../i18n";

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes == null || !Number.isFinite(bytes)) return "—";
  if (bytes < 1024) return `${bytes} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 100 ? value.toFixed(0) : value.toFixed(1)} ${units[unit]}`;
}

export function formatEta(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return "az kaldı";
  if (seconds < 60) return `${Math.ceil(seconds)} sn`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes} dk`;
  const hours = Math.floor(minutes / 60);
  return `${hours} sa ${minutes % 60} dk`;
}

export function kindLabel(kind: string): string {
  switch (kind) {
    case "file":
      return t("dosya");
    case "media":
      return t("medya");
    case "torrent":
      return "torrent";
    case "hls":
      return t("HLS akışı");
    case "dash":
      return t("DASH akışı");
    case "page":
      return t("sayfa");
    default:
      return kind;
  }
}

export function formatDuration(seconds: number): string {
  const total = Math.round(seconds);
  const minutes = Math.floor(total / 60);
  const rest = total % 60;
  return `${minutes}:${String(rest).padStart(2, "0")}`;
}

export function shortenUrl(url: string): string {
  try {
    const parsed = new URL(url);
    const name = parsed.pathname.split("/").filter(Boolean).pop() ?? parsed.hostname;
    return `${parsed.hostname}/…/${name}`.slice(0, 64);
  } catch {
    return url.slice(0, 64);
  }
}

export function formatUptime(seconds: number): string {
  if (seconds < 60) return `${seconds} sn`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes} dk`;
  return `${Math.floor(minutes / 60)} sa ${minutes % 60} dk`;
}
