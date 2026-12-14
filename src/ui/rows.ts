/* Indirme satiri: olusturma ve guncelleme. `main.ts`'ten ayrildi (davranis ayni). */
import type { Download, Status } from "../api";
import { seedRatioLabel } from "../api";
import { getLanguage, t, tt } from "../i18n";
import { formatBytes, formatEta } from "./format";

export interface RowRefs {
  root: HTMLLIElement;
  pick: HTMLInputElement;
  icon: HTMLDivElement;
  name: HTMLElement;
  badge: HTMLElement;
  host: HTMLElement;
  amount: HTMLElement;
  eta: HTMLElement;
  segInfo: HTMLElement;
  fill: HTMLElement;
  speed: HTMLElement;
  error: HTMLElement;
  actions: HTMLElement;
  actionsKey: string;
  /**
   * Son yazılan kaydın kimliği (nesne başvurusu) + seçim + dil durumu.
   * Üçü de aynıysa satırı yeniden yazmak SVG/eylem üretimi dahil boşa
   * DOM işi çıkarır; özellikle kaydırma karelerinde atlanır. Alanların
   * içerik bazlı karşılaştırması yerine başvuru+dil anahtarı bilinçli:
   * veri olayları yeni nesnelerle gelir (güncelleme yine çalışır),
   * dil değişimi anahtarı bozar.
   */
  lastItem: Download | null;
  lastPicked: boolean;
  lastLang: string;
}

const ICONS: Record<string, string> = {
  video: '<path d="m10 8 6 4-6 4V8Z"/><rect x="3" y="4" width="18" height="16" rx="3"/>',
  audio:
    '<path d="M9 18V6l10-2v12"/><circle cx="6" cy="18" r="3"/><circle cx="16" cy="16" r="3"/>',
  image:
    '<rect x="3" y="4" width="18" height="16" rx="3"/><circle cx="9" cy="9" r="1.5"/><path d="m4 17 5-5 4 4 3-3 4 4"/>',
  archive: '<path d="M4 7h16v13H4z"/><path d="M2 4h20v3H2zM10 11h4v3h-4z"/>',
  app: '<path d="M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z"/>',
  disk: '<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="2.5"/>',
  pdf: '<path d="M6 3h8l4 4v14H6z"/><path d="M14 3v4h4"/><path d="M9 13h6M9 17h6"/>',
  text: '<path d="M6 3h8l4 4v14H6z"/><path d="M14 3v4h4M9 12h6M9 16h6"/>',
  file: '<path d="M6 3h8l4 4v14H6z"/><path d="M14 3v4h4"/>',
  media: '<path d="M4 6h16v12H4z"/><path d="M10 9.5v5l4-2.5-4-2.5Z"/>',
  torrent:
    '<circle cx="12" cy="12" r="9"/><path d="M12 7v6m0 0-2.5-2.5M12 13l2.5-2.5"/><path d="M7.5 16.5a6 6 0 0 0 9 0"/>',
  hls: '<path d="M4 6h16v12H4z"/><path d="M8 10v4M12 10v4M16 10v4"/>',
};

export const STATUS_TEXT: Record<Status, string> = {
  queued: "Bekliyor",
  downloading: "İndiriliyor",
  paused: "Duraklatıldı",
  completed: "Tamamlandı",
  failed: "Hata",
  cancelled: "İptal",
};

export interface Action {
  action: string;
  title: string;
  icon: string;
  tone?: "danger" | "accent";
}

const ACTION_ICONS = {
  pause: '<path d="M9 6v12M15 6v12"/>',
  play: '<path d="m8 5 11 7-11 7V5Z"/>',
  cancel: '<path d="M6 6l12 12M18 6 6 18"/>',
  retry: '<path d="M4 12a8 8 0 1 0 3-6.2"/><path d="M4 4v5h5"/>',
  open: '<path d="M14 4h6v6"/><path d="M20 4 10 14"/><path d="M19 14v5H5V5h5"/>',
  reveal: '<path d="M3 7h6l2 2h10v10H3z"/>',
  remove: '<path d="M5 5l14 14M19 5 5 19"/>',
  trash: '<path d="M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13"/>',
  files: '<path d="M8 6h13M8 12h13M8 18h13"/><path d="M3.5 6h.01M3.5 12h.01M3.5 18h.01"/>',
};

/** Torrent'te secilebilir dosya listesi var mi? */
function hasFileSelection(item: Download): boolean {
  return item.kind === "torrent" && (item.torrentFiles?.length ?? 0) > 1;
}

export function actionsFor(item: Download): Action[] {
  let actions: Action[];
  switch (item.status) {
    case "downloading":
    case "queued":
      actions = [
        { action: "pause", title: "Duraklat", icon: ACTION_ICONS.pause },
        { action: "cancel", title: "İptal et", icon: ACTION_ICONS.cancel, tone: "danger" },
        { action: "remove", title: "Listeden çıkar", icon: ACTION_ICONS.remove },
      ];
      break;
    case "paused":
    case "cancelled":
      actions = [
        { action: "resume", title: "Devam et", icon: ACTION_ICONS.play, tone: "accent" },
        { action: "remove", title: "Listeden çıkar", icon: ACTION_ICONS.remove },
      ];
      break;
    case "failed":
      actions = [
        { action: "resume", title: "Yeniden dene", icon: ACTION_ICONS.retry, tone: "accent" },
        { action: "reveal", title: "Klasörü aç", icon: ACTION_ICONS.reveal },
        { action: "remove", title: "Listeden çıkar", icon: ACTION_ICONS.remove },
      ];
      break;
    case "completed":
      actions = [
        { action: "open", title: "Dosyayı aç", icon: ACTION_ICONS.open, tone: "accent" },
        { action: "reveal", title: "Klasörde göster", icon: ACTION_ICONS.reveal },
        { action: "delete", title: "Dosyayla birlikte sil", icon: ACTION_ICONS.trash, tone: "danger" },
      ];
      break;
  }
  if (hasFileSelection(item) && item.status !== "completed") {
    actions.unshift({ action: "files", title: "Dosyaları seç", icon: ACTION_ICONS.files });
  }
  return actions;
}

export function hostOf(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, "");
  } catch {
    return url.slice(0, 40);
  }
}

export function clampFraction(item: Download): number {
  if (item.totalBytes && item.totalBytes > 0) {
    return Math.min(1, Math.max(0, item.downloadedBytes / item.totalBytes));
  }
  if (item.status === "completed") return 1;
  return Math.min(1, Math.max(0, item.progress ?? 0));
}

/** Satiri olusturur; icerigi `updateRow` doldurur. */
export function createRow(item: Download, selection: ReadonlySet<string>): RowRefs {
  const root = document.createElement("li");
  root.className = "row";
  root.dataset.id = item.id;
  root.innerHTML = `
    <label class="pick" title="Seç">
      <input type="checkbox" aria-label="Kaydı seç" />
    </label>
    <div class="type-icon"></div>
    <div class="row-main">
      <div class="row-top">
        <span class="name" tabindex="0" role="button" aria-label="Ayrıntıları göster"></span>
        <span class="badge"></span>
      </div>
      <div class="row-sub">
        <span class="host"></span>
        <span class="sep"></span>
        <span class="amount"></span>
        <span class="eta"></span>
        <span class="seg-info"></span>
      </div>
      <div class="bar"><div class="fill"></div></div>
      <div class="row-error"></div>
    </div>
    <div class="row-side">
      <span class="speed"></span>
      <div class="actions"></div>
    </div>`;

  // Klavye: ad odaklanabilir; Enter/Space liste tıklamasını tetikler (aynı yol).
  const nameEl = root.querySelector(".name") as HTMLElement;
  nameEl.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" && event.key !== " ") return;
    event.preventDefault();
    nameEl.click();
  });

  const refs: RowRefs = {
    root,
    pick: root.querySelector(".pick input") as HTMLInputElement,
    icon: root.querySelector(".type-icon") as HTMLDivElement,
    name: root.querySelector(".name") as HTMLElement,
    badge: root.querySelector(".badge") as HTMLElement,
    host: root.querySelector(".host") as HTMLElement,
    amount: root.querySelector(".amount") as HTMLElement,
    eta: root.querySelector(".eta") as HTMLElement,
    segInfo: root.querySelector(".seg-info") as HTMLElement,
    fill: root.querySelector(".fill") as HTMLElement,
    speed: root.querySelector(".speed") as HTMLElement,
    error: root.querySelector(".row-error") as HTMLElement,
    actions: root.querySelector(".actions") as HTMLElement,
    actionsKey: "",
    lastItem: null,
    lastPicked: false,
    lastLang: "",
  };
  updateRow(refs, item, selection);
  return refs;
}

/** Satirin gorunen alanlarini kayda gore tazeler (sanal listede her turda). */
export function updateRow(refs: RowRefs, item: Download, selection: ReadonlySet<string>) {
  const picked = selection.has(item.id);
  const lang = getLanguage();
  // Değişmeyen satırı yeniden yazma (P4): aynı kayıt başvurusu + seçim +
  // dil aynıysa görünür içerik aynıdır; kaydırma kareleri bu yoldan geçer.
  if (refs.lastItem === item && refs.lastPicked === picked && refs.lastLang === lang) return;
  const frac = clampFraction(item);
  refs.root.dataset.status = item.status;
  refs.root.classList.toggle("selected", picked);
  refs.pick.checked = picked;
  refs.pick.setAttribute("aria-label", tt`Kaydı seç: ${item.filename}`);
  refs.name.textContent = item.filename;
  refs.name.title = item.filename;
  refs.name.setAttribute("aria-label", tt`Ayrıntıları göster: ${item.filename}`);

  const mime =
    item.kind === "torrent"
      ? "torrent"
      : item.kind === "media"
        ? "media"
        : item.kind === "hls"
          ? "video"
          : item.kind === "dash"
            ? "video"
            : (item.mime ?? "file");
  const iconKey = ICONS[mime] ? mime : mime.split("/")[0];
  refs.icon.innerHTML = `<svg viewBox="0 0 24 24">${ICONS[iconKey] ?? ICONS.file}</svg>`;
  refs.icon.dataset.kind = iconKey;

  refs.badge.textContent = t(STATUS_TEXT[item.status]);
  refs.badge.className = `badge b-${item.status}`;
  refs.host.textContent = hostOf(item.url);
  refs.host.title = item.url;

  const total = item.totalBytes;
  const parts = total
    ? `${formatBytes(item.downloadedBytes)} / ${formatBytes(total)}`
    : formatBytes(item.downloadedBytes);
  refs.amount.textContent = total ? `${parts} · %${Math.round(frac * 100)}` : parts;

  if (item.status === "downloading" && item.speedBps > 0 && total) {
    const remaining = Math.max(0, total - item.downloadedBytes);
    refs.eta.textContent = tt`${formatEta(remaining / item.speedBps)} kaldı`;
    refs.eta.hidden = false;
  } else {
    refs.eta.hidden = true;
  }

  const segCount = item.segments.length;
  if (item.kind === "torrent" && item.torrentFiles?.length) {
    const files = item.torrentFiles;
    const included = files.filter((f) => f.included).length;
    const peers = item.swarm?.peers ?? 0;
    const ratio = seedRatioLabel(item.swarm);
    const tail = `· ${peers} peer${ratio ? ` · ${ratio}` : ""}`;
    refs.segInfo.textContent =
      included === files.length
        ? `· ${files.length} dosya ${tail}`
        : `· ${included}/${files.length} dosya ${tail}`;
    refs.segInfo.hidden = false;
  } else if (item.kind === "torrent" && item.status === "downloading") {
    const peers = item.swarm?.peers ?? 0;
    const ratio = seedRatioLabel(item.swarm);
    refs.segInfo.textContent = `· ${peers} peer${ratio ? ` · ${ratio}` : ""}`;
    refs.segInfo.hidden = false;
  } else if (item.status === "downloading" && segCount > 1) {
    refs.segInfo.textContent = tt`· ${segCount} bağlantı`;
    refs.segInfo.hidden = false;
  } else if (item.kind === "media" && item.status === "completed") {
    refs.segInfo.textContent = "· yt-dlp";
    refs.segInfo.hidden = false;
  } else if (item.kind === "hls") {
    const pct = Math.round(frac * 100);
    refs.segInfo.textContent =
      item.status === "downloading" ? `· HLS · %${pct}` : "· HLS (birleştirildi)";
    refs.segInfo.hidden = false;
  } else if (item.kind === "dash") {
    const pct = Math.round(frac * 100);
    refs.segInfo.textContent = item.status === "downloading" ? `· DASH · %${pct}` : "· DASH";
    refs.segInfo.hidden = false;
  } else {
    refs.segInfo.hidden = true;
  }

  refs.fill.style.width = `${(frac * 100).toFixed(2)}%`;
  const indeterminate = !total && item.status === "downloading" && item.downloadedBytes > 0;
  refs.root.classList.toggle("indeterminate", indeterminate);
  if (indeterminate) refs.fill.style.width = "100%";
  if (item.status === "downloading" && item.retry) {
    const wait = Math.max(1, Math.round(item.retry.waitMs / 1000));
    refs.speed.textContent = tt`Yeniden deneniyor ${item.retry.attempt}/${item.retry.max} · ${wait} sn`;
  } else {
    refs.speed.textContent =
      item.status === "downloading" && item.speedBps > 0 ? `${formatBytes(item.speedBps)}/s` : "";
  }
  refs.speed.classList.toggle("is-retry", Boolean(item.retry));
  refs.error.textContent = item.error ?? "";
  refs.error.hidden = !item.error;

  const key = `${item.status}:${item.filePath ?? ""}:${item.torrentFiles?.length ?? 0}:${item.filename}:${lang}`;
  if (key !== refs.actionsKey) {
    refs.actionsKey = key;
    refs.actions.innerHTML = actionsFor(item)
      .map((a) => {
        const label = `${t(a.title)}: ${item.filename}`;
        const esc = label.replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;");
        return `<button class="icon-only ${a.tone ?? ""}" data-action="${a.action}" title="${t(a.title)}" aria-label="${esc}"><svg viewBox="0 0 24 24">${a.icon}</svg></button>`;
      })
      .join("");
  }

  refs.lastItem = item;
  refs.lastPicked = picked;
  refs.lastLang = lang;
}
