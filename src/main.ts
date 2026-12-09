import "./styles.css";
import "./sheet.css";
import { open, save } from "@tauri-apps/plugin-dialog";
import {
  api,
  onDownloads,
  onNotice,
  onYtdlpInstall,
  seedRatioLabel,
  type AppInfo,
  type Download,
  type InstallProgress,
  type Notice,
  type ProbeResult,
  type Settings,
  type Status,
  type TorrentFile,
  type TorrentListing,
  type YtdlpUpdateCheck,
} from "./api";
import { MAX_LINKS, parseLinkList } from "./links";
import { pickClipboardLink, shouldFillLink } from "./clipboard-watch";
import { localizeDom, normalizeLanguage, setLanguage, t, tt } from "./i18n";
import {
  checkForUpdate,
  installUpdate,
  reportPendingFailure,
  skipVersion,
  STARTUP_CHECK_DELAY_MS,
  type UpdaterHooks,
} from "./updater";
import {
  buildLayout,
  clampScroll,
  visibleRange,
  VIRTUAL_THRESHOLD,
  type Layout,
} from "./virtual";
import { $, escapeAttr, escapeHtml } from "./ui/dom";
import {
  formatBytes,
  formatDuration,
  formatEta,
  formatUptime,
  kindLabel,
  shortenUrl,
} from "./ui/format";

type Filter = "all" | "active" | "queued" | "done" | "failed";
type Sort = "new" | "old" | "name" | "size" | "status";

const SORT_KEY = "hydra.sort";
const SORT_OPTIONS: Sort[] = ["new", "old", "name", "size", "status"];

const list = $<HTMLUListElement>("#list");
const empty = $("#empty");
const urlInput = $<HTMLInputElement>("#url-input");
const kindSelect = $<HTMLSelectElement>("#kind-select");
const addForm = $<HTMLFormElement>("#add-form");
const addBtn = $<HTMLButtonElement>("#add-btn");
const addHint = $("#add-hint");
const targetDirBtn = $<HTMLButtonElement>("#target-dir-btn");
const targetDirLabel = $<HTMLInputElement>("#target-dir-label");
const optionsBtn = $<HTMLButtonElement>("#options-btn");
const optionsPop = $<HTMLElement>("#options-pop");
const throughput = $("#throughput");
const filters = $("#filters");
const searchInput = $<HTMLInputElement>("#search-input");
const sortSelect = $<HTMLSelectElement>("#sort-select");
const capturePill = $<HTMLButtonElement>("#capture-pill");
const captureDot = $("#capture-dot");
const captureLabel = $("#capture-label");
const captureFooter = $("#capture-footer");
const footerInfo = $("#footer-info");
const overlay = $("#overlay");
const drawer = $<HTMLElement>("#settings-drawer");
const toasts = $("#toasts");
/** Uygulamanin tamami; pencereler (sheet) bunun **kardesi**, yani inert etkilemez. */
const appRoot = $<HTMLElement>(".app");

// ---------------------------------------------------------------------------
// Erişilebilir modal (inceleme + toplu içe aktarma pencereleri)
// ---------------------------------------------------------------------------

/** Odaklanabilir öğeler: her çağrıda canlı sorgu, önbellek yok. */
const FOCUSABLE =
  'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex]:not([tabindex="-1"])';

/** Görünür odaklanabilir öğeler (sıra DOM sırasıdır). */
function focusablesIn(root: HTMLElement): HTMLElement[] {
  return [...root.querySelectorAll<HTMLElement>(FOCUSABLE)].filter(
    // `getClientRects` — `offsetParent` sabit konumlu (position:fixed) kabukta güvenilmez.
    (el) => el.getClientRects().length > 0,
  );
}

/** Açık modaller ve onları açan öğe (kapanınca odak oraya döner). */
const modalOpeners = new WeakMap<HTMLElement, HTMLElement | null>();
const openModals = new Set<HTMLElement>();

/** Tab / Shift+Tab modal içinde döner (son → ilk, ilk → son). */
function trapFocus(event: KeyboardEvent): void {
  if (event.key !== "Tab") return;
  const sheet = event.currentTarget as HTMLElement;
  const items = focusablesIn(sheet);
  if (items.length === 0) {
    event.preventDefault();
    return;
  }
  const first = items[0];
  const last = items[items.length - 1];
  const active = document.activeElement as HTMLElement | null;
  // Odak pencerenin dışına kaçtıysa (ör. body) uygun uca geri al.
  if (!active || !sheet.contains(active)) {
    event.preventDefault();
    (event.shiftKey ? last : first).focus();
    return;
  }
  if (event.shiftKey && active === first) {
    event.preventDefault();
    last.focus();
  } else if (!event.shiftKey && active === last) {
    event.preventDefault();
    first.focus();
  }
}

/** Modal açar: odak tuzağı kurar, arkadaki içeriği inert yapar. */
function openModal(el: HTMLElement, opener: HTMLElement | null): void {
  // İsim başlıktan gelir: `aria-label` + `aria-labelledby` birlikte olmaz.
  const title = el.querySelector<HTMLElement>("h2[id]");
  el.setAttribute("role", "dialog");
  el.setAttribute("aria-modal", "true");
  el.removeAttribute("aria-label");
  if (title?.id) el.setAttribute("aria-labelledby", title.id);
  else el.removeAttribute("aria-labelledby");

  modalOpeners.set(el, opener ?? (document.activeElement as HTMLElement | null));
  openModals.add(el);
  // `aria-hidden` yerine `inert`: odaklanan öğenin atasını gizlemek a11y hatasıdır.
  appRoot.setAttribute("inert", "");
  el.addEventListener("keydown", trapFocus);

  const preferred = el.querySelector<HTMLElement>("[data-autofocus]");
  const target = preferred ?? focusablesIn(el)[0] ?? el;
  target.focus();
}

/** Modal kapatır: odağı açan öğeye döndürür, tuzağı kaldırır. */
function closeModal(el: HTMLElement): void {
  el.removeEventListener("keydown", trapFocus);
  el.removeAttribute("role");
  el.removeAttribute("aria-modal");
  el.removeAttribute("aria-labelledby");
  openModals.delete(el);
  // Başka bir pencere açık kaldıysa arka planı serbest bırakma.
  if (openModals.size === 0) appRoot.removeAttribute("inert");

  const opener = modalOpeners.get(el) ?? null;
  modalOpeners.delete(el);
  opener?.focus();
}

let downloads: Download[] = [];
let filter: Filter = "all";
let query = "";
let sort: Sort = readSort();
let settings: Settings | null = null;
let info: AppInfo | null = null;
let adding = false;
/** Ekleme çubuğunda seçilen hedef klasör; boşsa ayarlardaki indirme klasörü. */
let sessionDir: string | null = null;

/** Seçili kayıtlar (toplu işlem için). Kayıt silinirse buradan da düşer. */
const selection = new Set<string>();

/** Sanal liste: satır yükseklikleri ölçüldükçe burada birikir. */
const rowHeights = new Map<string, number>();
const content = document.querySelector<HTMLElement>(".content")!;
let virtualMode = false;
let scrollScheduled = false;

interface RowRefs {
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
}

const ICONS: Record<string, string> = {
  video: '<path d="m10 8 6 4-6 4V8Z"/><rect x="3" y="4" width="18" height="16" rx="3"/>',
  audio:
    '<path d="M9 18V6l10-2v12"/><circle cx="6" cy="18" r="3"/><circle cx="16" cy="16" r="3"/>',
  image:
    '<rect x="3" y="4" width="18" height="16" rx="3"/><circle cx="9" cy="9" r="1.5"/><path d="m4 17 5-5 4 4 3-3 4 4"/>',
  archive:
    '<path d="M4 7h16v13H4z"/><path d="M2 4h20v3H2zM10 11h4v3h-4z"/>',
  app: '<path d="M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z"/>',
  disk: '<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="2.5"/>',
  pdf: '<path d="M6 3h8l4 4v14H6z"/><path d="M14 3v4h4"/><path d="M9 13h6M9 17h6"/>',
  text: '<path d="M6 3h8l4 4v14H6z"/><path d="M14 3v4h4M9 12h6M9 16h6"/>',
  file: '<path d="M6 3h8l4 4v14H6z"/><path d="M14 3v4h4"/>',
  media:
    '<path d="M4 6h16v12H4z"/><path d="M10 9.5v5l4-2.5-4-2.5Z"/>',
  torrent:
    '<circle cx="12" cy="12" r="9"/><path d="M12 7v6m0 0-2.5-2.5M12 13l2.5-2.5"/><path d="M7.5 16.5a6 6 0 0 0 9 0"/>',
  hls: '<path d="M4 6h16v12H4z"/><path d="M8 10v4M12 10v4M16 10v4"/>',
};

const STATUS_TEXT: Record<Status, string> = {
  queued: "Bekliyor",
  downloading: "İndiriliyor",
  paused: "Duraklatıldı",
  completed: "Tamamlandı",
  failed: "Hata",
  cancelled: "İptal",
};

interface Action {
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

function actionsFor(item: Download): Action[] {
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

function createRow(item: Download): RowRefs {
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
        <span class="name"></span>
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
  };
  updateRow(refs, item);
  return refs;
}

function hostOf(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, "");
  } catch {
    return url.slice(0, 40);
  }
}

function updateRow(refs: RowRefs, item: Download) {
  const frac = clampFraction(item);
  refs.root.dataset.status = item.status;
  const picked = selection.has(item.id);
  refs.root.classList.toggle("selected", picked);
  refs.pick.checked = picked;
  refs.name.textContent = item.filename;
  refs.name.title = item.filename;

  const mime =
    item.kind === "torrent"
      ? "torrent"
      : item.kind === "media"
        ? "media"
        : item.kind === "hls"
          ? "video"
          : item.kind === "dash"
            ? "video"
            : item.mime ?? "file";
  const iconKey = ICONS[mime] ? mime : mime.split("/")[0];
  refs.icon.innerHTML = `<svg viewBox="0 0 24 24">${ICONS[iconKey] ?? ICONS.file}</svg>`;
  refs.icon.dataset.kind = iconKey;

  refs.badge.textContent = t(STATUS_TEXT[item.status]);
  refs.badge.className = `badge b-${item.status}`;
  refs.host.textContent = hostOf(item.url);
  refs.host.title = item.url;

  const total = item.totalBytes;
  const parts = total ? `${formatBytes(item.downloadedBytes)} / ${formatBytes(total)}` : formatBytes(item.downloadedBytes);
  refs.amount.textContent = total
    ? `${parts} · %${Math.round(frac * 100)}`
    : parts;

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
    const picked = files.filter((f) => f.included).length;
    const peers = item.swarm?.peers ?? 0;
    const ratio = seedRatioLabel(item.swarm);
    const tail = `· ${peers} peer${ratio ? ` · ${ratio}` : ""}`;
    refs.segInfo.textContent =
      picked === files.length
        ? `· ${files.length} dosya ${tail}`
        : `· ${picked}/${files.length} dosya ${tail}`;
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
    refs.segInfo.textContent =
      item.status === "downloading" ? `· DASH · %${pct}` : "· DASH";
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

  const key = `${item.status}:${item.filePath ?? ""}:${item.torrentFiles?.length ?? 0}`;
  if (key !== refs.actionsKey) {
    refs.actionsKey = key;
    refs.actions.innerHTML = actionsFor(item)
      .map(
        (a) =>
          `<button class="icon-only ${a.tone ?? ""}" data-action="${a.action}" title="${t(a.title)}" aria-label="${t(a.title)}"><svg viewBox="0 0 24 24">${a.icon}</svg></button>`,
      )
      .join("");
  }
}

function clampFraction(item: Download): number {
  if (item.totalBytes && item.totalBytes > 0) {
    return Math.min(1, Math.max(0, item.downloadedBytes / item.totalBytes));
  }
  if (item.status === "completed") return 1;
  return Math.min(1, Math.max(0, item.progress ?? 0));
}

function readSort(): Sort {
  try {
    const stored = localStorage.getItem(SORT_KEY);
    if (stored && SORT_OPTIONS.includes(stored as Sort)) return stored as Sort;
  } catch {
    // localStorage kapalı olabilir; varsayılana düş.
  }
  return "new";
}

function writeSort(next: Sort) {
  try {
    localStorage.setItem(SORT_KEY, next);
  } catch {
    // sessiz: tercih kaydedilemezse sıralama yine çalışır
  }
}

const normalizeQuery = (value: string) => value.trim().toLocaleLowerCase("tr");

function queryMatches(item: Download): boolean {
  const needle = normalizeQuery(query);
  if (needle.length === 0) return true;
  const haystack = `${item.filename} ${item.url}`.toLocaleLowerCase("tr");
  return haystack.includes(needle);
}

function matches(item: Download): boolean {
  if (!queryMatches(item)) return false;
  switch (filter) {
    case "all":
      return true;
    case "active":
      return item.status === "downloading";
    case "queued":
      return item.status === "queued" || item.status === "paused";
    case "done":
      return item.status === "completed";
    case "failed":
      return item.status === "failed" || item.status === "cancelled";
  }
}

const rows = new Map<string, RowRefs>();

/** Sıralama tercihi; eşitlikte eski kayıt üstte kalsın diye createdAt ikinci anahtar. */
function sortDownloads(items: Download[]): Download[] {
  const copy = [...items];
  const newestFirst = (a: Download, b: Download) => b.createdAt - a.createdAt;
  switch (sort) {
    case "old":
      copy.sort((a, b) => a.createdAt - b.createdAt);
      break;
    case "name":
      copy.sort(
        (a, b) => a.filename.localeCompare(b.filename, "tr") || newestFirst(a, b),
      );
      break;
    case "size":
      copy.sort(
        (a, b) => (b.totalBytes ?? -1) - (a.totalBytes ?? -1) || newestFirst(a, b),
      );
      break;
    case "status":
      copy.sort(
        (a, b) => a.status.localeCompare(b.status, "tr") || newestFirst(a, b),
      );
      break;
    case "new":
    default:
      copy.sort(newestFirst);
      break;
  }
  return copy;
}

// ---------------------------------------------------------------------------
// Liste çizimi — sanal pencere (>150 kayıt) + toplu seçim
// ---------------------------------------------------------------------------

/** Bir satırın üst kenarını mutlak konumla belirler (sanal mod). */
function positionRow(refs: RowRefs, top: number) {
  refs.root.style.transform = `translateY(${top}px)`;
}

/** Sanal modda inline stilleri kurar/temizler. */
function setVirtualMode(enabled: boolean) {
  if (enabled === virtualMode) return;
  virtualMode = enabled;
  // Mod değişince satırlar yeniden kurulur: eski inline stiller karışmasın.
  resetRows();
  list.classList.toggle("virtual", enabled);
  list.style.height = "";
}

/**
 * Görünen kayıtları çizer.
 *
 * 150 kayda kadar hepsi DOM'da (basit, animasyonlu akış). Üstünde yalnız
 * görünen pencere + overscan çizilir; kaydırma `requestAnimationFrame` ile
 * yeniden pencerelenir. Yükseklikler ölçülüp önbelleğe yazılır.
 */
function renderList(visible: Download[]) {
  const useVirtual = visible.length >= VIRTUAL_THRESHOLD;
  setVirtualMode(useVirtual);

  const ids = visible.map((item) => item.id);
  let layout: Layout | null = null;
  if (useVirtual) {
    layout = buildLayout(ids, (id) => rowHeights.get(id));
    // Liste kısaldıysa kaydırma boşluğa düşmesin.
    const maxScroll = clampScroll(content.scrollTop, layout.total, content.clientHeight);
    if (Math.abs(maxScroll - content.scrollTop) > 1) content.scrollTop = maxScroll;
  }

  const range = layout
    ? visibleRange(layout, content.scrollTop, content.clientHeight)
    : { start: 0, end: visible.length };
  const needed = new Set(ids.slice(range.start, range.end));

  // Filtre/sıralama dışında kalanları da, pencereden çıkanları da at.
  for (const [id, refs] of rows) {
    if (!needed.has(id)) {
      refs.root.remove();
      rows.delete(id);
    }
  }

  for (let index = range.start; index < range.end; index += 1) {
    const item = visible[index];
    let refs = rows.get(item.id);
    if (!refs) {
      refs = createRow(item);
      rows.set(item.id, refs);
      refs.pick.checked = selection.has(item.id);
      refs.root.classList.toggle("selected", selection.has(item.id));
    } else {
      updateRow(refs, item);
    }
    if (layout) {
      if (refs.root.parentElement !== list) list.append(refs.root);
      positionRow(refs, layout.offsets[index]);
    } else {
      const current = list.children[index];
      if (current !== refs.root) list.insertBefore(refs.root, current ?? null);
    }
  }

  if (!layout) return;

  list.style.height = `${layout.total}px`;

  // Ölçülen yükseklik tahminden farklıysa konumları bir kez düzelt.
  let changed = false;
  for (let index = range.start; index < range.end; index += 1) {
    const id = ids[index];
    const refs = rows.get(id);
    if (!refs) continue;
    const measured = refs.root.offsetHeight;
    if (measured > 0 && Math.abs((rowHeights.get(id) ?? -1) - measured) > 0.5) {
      rowHeights.set(id, measured);
      changed = true;
    }
  }
  if (changed) {
    const corrected = buildLayout(ids, (id) => rowHeights.get(id));
    list.style.height = `${corrected.total}px`;
    for (let index = range.start; index < range.end; index += 1) {
      const refs = rows.get(ids[index]);
      if (refs) positionRow(refs, corrected.offsets[index]);
    }
  }
}

/** Kaydırma sırasında pencereyi tazele (kare başına en fazla bir kez). */
function scheduleScrollRender() {
  if (!virtualMode || scrollScheduled) return;
  scrollScheduled = true;
  requestAnimationFrame(() => {
    scrollScheduled = false;
    if (virtualMode) renderList(sortDownloads(downloads.filter(matches)));
  });
}

const selectbar = $<HTMLElement>("#selectbar");
const selectCount = $("#select-count");

/** Seçim barını ve düğmelerin uygunluğunu tazeler. */
function renderSelectionBar() {
  // Silinen kayıtlar seçimde kalmasın.
  for (const id of [...selection]) {
    if (!downloads.some((item) => item.id === id)) selection.delete(id);
  }
  const count = selection.size;
  selectbar.hidden = count === 0;
  if (count === 0) return;

  selectCount.textContent = tt`${count} kayıt seçili`;
  const picked = downloads.filter((item) => selection.has(item.id));
  const canPause = picked.some((d) => d.status === "downloading" || d.status === "queued");
  const canResume = picked.some(
    (d) => d.status === "paused" || d.status === "failed" || d.status === "cancelled",
  );
  const canCancel = picked.some(
    (d) => d.status === "downloading" || d.status === "queued" || d.status === "paused",
  );
  for (const button of selectbar.querySelectorAll<HTMLButtonElement>("button[data-bulk]")) {
    const action = button.dataset.bulk;
    // Her turda sıfırla: `runBulk` çalışırken hepsini kilitliyor, aksi hâlde
    // "Seçimi temizle" kilitli kalırdı.
    button.disabled = false;
    if (action === "pause") button.disabled = !canPause;
    if (action === "resume") button.disabled = !canResume;
    if (action === "cancel") button.disabled = !canCancel;
  }
}

/** Seçili kayıtları etkiler; uygun olmayanları sayar. */
async function runBulk(action: "pause" | "resume" | "cancel" | "remove") {
  const picked = downloads.filter((item) => selection.has(item.id));
  if (picked.length === 0) return;

  const eligible = picked.filter((item) => {
    switch (action) {
      case "pause":
        return item.status === "downloading" || item.status === "queued";
      case "resume":
        return item.status === "paused" || item.status === "failed" || item.status === "cancelled";
      case "cancel":
        return item.status === "downloading" || item.status === "queued" || item.status === "paused";
      case "remove":
        return true;
    }
  });

  if (eligible.length === 0) {
    toast("Seçilenler bu işlem için uygun değil", "info");
    return;
  }

  for (const button of selectbar.querySelectorAll<HTMLButtonElement>("button[data-bulk]")) {
    button.disabled = true;
  }

  let failed = 0;
  // Sırayla: kuyruk yöneticisi zaten kendi eşzamanlılığını yönetiyor; biz
  // yalnız komutları gönderiyoruz (200 kayıtta 200 paralel çağrı yapmayalım).
  for (const item of eligible) {
    try {
      if (action === "pause") await api.pause(item.id);
      else if (action === "resume") await api.resume(item.id);
      else if (action === "cancel") await api.cancel(item.id);
      else await api.remove(item.id, false);
    } catch {
      failed += 1;
    }
  }

  const done = eligible.length - failed;
  const labels: Record<typeof action, string> = {
    pause: "duraklatıldı",
    resume: "devam ettirildi",
    cancel: "iptal edildi",
    remove: "listeden çıkarıldı",
  };
  const skipped = picked.length - eligible.length;
  const bits = [`${done} kayıt ${labels[action]}`];
  if (skipped > 0) bits.push(`${skipped} atlandı`);
  if (failed > 0) bits.push(`${failed} başarısız`);
  toast(bits.join(" · "), failed > 0 ? "error" : done > 0 ? "success" : "info");

  if (action === "remove") {
    for (const item of eligible) selection.delete(item.id);
  }
  renderSelectionBar();
}

function render() {
  const visible = sortDownloads(downloads.filter(matches));
  renderList(visible);

  empty.hidden = visible.length > 0;
  if (visible.length === 0 && downloads.length > 0) {
    if (normalizeQuery(query).length > 0) {
      empty.querySelector("h2")!.textContent = t("Aramanla eşleşen kayıt yok");
      const p = empty.querySelector("p")!;
      p.textContent = tt`"${query.trim()}" için sonuç bulunamadı. Aramayı temizleyip başka bir şey deneyebilirsin.`;
    } else {
      empty.querySelector("h2")!.textContent = t("Bu filtrede kayıt yok");
      empty.querySelector("p")!.textContent =
        "Başka bir sekmeye geçebilir ya da yeni bir bağlantı ekleyebilirsin.";
    }
  } else {
    empty.querySelector("h2")!.textContent = t("Henüz indirme yok");
    empty.querySelector("p")!.innerHTML =
      "Bir bağlantı yapıştırıp <b>Ekle</b>'ye bas. Hydra dosyayı parçalara bölüp paralel çeker; kapatıp açsan bile kaldığı yerden devam eder.";
  }

  updateCounts();
  updateThroughput();
  updateTitle();
}

function updateCounts() {
  // Sayımlar aramayı dikkate alır: arama açıkken "Tümü 1" gibi daralır.
  const scoped = downloads.filter(queryMatches);
  const count = (fn: (d: Download) => boolean) => scoped.filter(fn).length;
  $("#count-all").textContent = String(scoped.length);
  $("#count-active").textContent = String(count((d) => d.status === "downloading"));
  $("#count-queued").textContent = String(
    count((d) => d.status === "queued" || d.status === "paused"),
  );
  $("#count-done").textContent = String(count((d) => d.status === "completed"));
  $("#count-failed").textContent = String(
    count((d) => d.status === "failed" || d.status === "cancelled"),
  );
}

function updateThroughput() {
  const active = downloads.filter((d) => d.status === "downloading");
  const speed = active.reduce((sum, d) => sum + d.speedBps, 0);
  throughput.textContent =
    active.length > 0
      ? `${active.length} aktif · ${formatBytes(speed)}/s`
      : downloads.length > 0
        ? "boşta"
        : "";
}

function updateTitle() {
  const active = downloads.filter((d) => d.status === "downloading").length;
  document.title = active > 0 ? `Hydra DL — ${active} indirme` : "Hydra DL";
}

function toast(message: string, level: Notice["level"] = "info") {
  const node = document.createElement("div");
  node.className = `toast ${level}`;
  // Mesajlar kodda Türkçe yazılıyor; gösterirken aktif dile çevir.
  node.textContent = t(message);
  toasts.appendChild(node);
  setTimeout(() => {
    node.classList.add("out");
    setTimeout(() => node.remove(), 250);
  }, 4200);
}

/** Seçilen klasörü gösterir; seçim yoksa varsayılan indirme klasörü yazılır. */
function paintTargetDir() {
  const fallback = settings?.downloadDir ?? info?.downloadDir ?? "";
  const shown = sessionDir ?? fallback;
  // Alan artık gerçek bir değer gösterir (salt-okunur): yalan söylemez.
  targetDirLabel.value = shown;
  targetDirLabel.title = shown || t("Varsayılan indirme klasörü");
  // Seçenekler düğmesi, varsayılandan farklı bir klasör seçiliyse bunu belli eder.
  const custom = Boolean(sessionDir) && sessionDir !== fallback;
  $("#options-label").textContent = custom
    ? (sessionDir!.split(/[\\/]/).filter(Boolean).pop() || t("Seçenekler"))
    : t("Seçenekler");
  optionsBtn.classList.toggle("has-value", custom);
  $("#target-dir-reset").hidden = !custom;
}

/**
 * Klasör seçtirir; iptal edilirse (`open()` null) mevcut seçim **korunur**.
 * Seçim yapıldıysa `true` döner.
 */
async function pickTargetDir(): Promise<boolean> {
  try {
    const picked = await open({
      directory: true,
      multiple: false,
      title: t("İndirme klasörü seç"),
    });
    if (typeof picked === "string" && picked.trim()) {
      sessionDir = picked;
      paintTargetDir();
      // İnceleme paneli açıksa alanı anında tazele (alan yalan söylemesin).
      if (probeState) probeDir.value = sessionDir;
      return true;
    }
  } catch {
    toast("Klasör seçilemedi", "error");
  }
  return false;
}

/* ---- Seçenekler açılır menüsü (tür + klasör + toplu) ---- */

function setOptionsOpen(open: boolean) {
  optionsPop.hidden = !open;
  optionsBtn.setAttribute("aria-expanded", open ? "true" : "false");
}

optionsBtn.addEventListener("click", (event) => {
  event.stopPropagation();
  setOptionsOpen(optionsPop.hidden);
});

// Disari tiklamak menuyu kapatir; menunun kendisi kapatmaz.
document.addEventListener("click", (event) => {
  if (optionsPop.hidden) return;
  const target = event.target as Node;
  if (!optionsPop.contains(target) && !optionsBtn.contains(target)) setOptionsOpen(false);
});

targetDirBtn.addEventListener("click", () => void pickTargetDir());
$("#target-dir-reset").addEventListener("click", () => {
  sessionDir = null;
  paintTargetDir();
  if (probeState) probeDir.value = settings?.downloadDir ?? info?.downloadDir ?? "";
});
paintTargetDir();

async function addFromForm() {
  const url = urlInput.value.trim();
  if (!url || adding) return;
  adding = true;
  addBtn.disabled = true;
  addBtn.classList.add("busy");
  const kind = kindSelect.value;
  try {
    const media = kind === "file" ? false : kind === "media" ? true : undefined;
    // Kisa yoldan ekleme: kullanici format secmezse en iyi kaliteyle iner.
    // Panel istenirse "Seçenekler" düğmesi probe akışını açar.
    await api.add({ url, ...(media === undefined ? {} : { media }), dir: sessionDir ?? undefined });
    urlInput.value = "";
    toast("Kuyruğa eklendi", "success");
  } catch (err) {
    toast(String(err), "error");
  } finally {
    adding = false;
    addBtn.disabled = false;
    addBtn.classList.remove("busy");
    urlInput.focus();
  }
}

// ---------------------------------------------------------------------------
// Toplu içe aktarma
// ---------------------------------------------------------------------------

const bulkSheet = $<HTMLElement>("#bulk-sheet");
const bulkText = $<HTMLTextAreaElement>("#bulk-text");
const bulkSummary = $("#bulk-summary");
const bulkRejected = $<HTMLElement>("#bulk-rejected");
const bulkAddBtn = $<HTMLButtonElement>("#bulk-add");

let bulkCloseTimer: ReturnType<typeof setTimeout> | null = null;
let bulkAdding = false;

function openBulk(initial = "") {
  if (initial) bulkText.value = initial;
  renderBulkPreview();
  bulkSheet.hidden = false;
  overlay.hidden = false;
  if (bulkCloseTimer) {
    clearTimeout(bulkCloseTimer);
    bulkCloseTimer = null;
  }
  requestAnimationFrame(() => bulkSheet.classList.add("open"));
  // `#bulk-btn` artik Secenekler menusunun icinde; menu kapaninca o dugme
  // gizlenir ve odak kaybolur. Odağı menüyü açan düğmeye bağla.
  openModal(bulkSheet, optionsBtn);
}

function closeBulk() {
  if (bulkAdding) return;
  closeModal(bulkSheet);
  bulkSheet.classList.remove("open");
  bulkCloseTimer = setTimeout(() => {
    bulkSheet.hidden = true;
    bulkCloseTimer = null;
  }, 200);
  overlay.hidden = true;
}

/** Yapıştırılan metni çözüp sayaçları ve uyarı listesini tazeler. */
function renderBulkPreview() {
  const result = parseLinkList(bulkText.value);
  const count = result.links.length;

  if (count === 0) {
    bulkSummary.textContent = bulkText.value.trim()
      ? "Geçerli bağlantı bulunamadı — http:// , https:// veya magnet: gerekli."
      : "Henüz bağlantı yok.";
    bulkSummary.className = "hint";
  } else {
    const parts: string[] = [`${count} bağlantı hazır`];
    if (result.duplicates > 0) parts.push(`${result.duplicates} yinelenen atlandı`);
    if (result.truncated > 0) parts.push(`${result.truncated} tanesi sınır (${MAX_LINKS}) dışında`);
    bulkSummary.textContent = parts.join(" · ");
    bulkSummary.className = "hint ok";
  }

  bulkAddBtn.disabled = count === 0 || bulkAdding;
  bulkAddBtn.textContent = count > 0 ? tt`Tümünü ekle (${count})` : t("Tümünü ekle");

  const rejected = result.rejected.slice(0, 20);
  bulkRejected.hidden = rejected.length === 0;
  if (rejected.length === 0) {
    bulkRejected.replaceChildren();
    return;
  }
  const title = document.createElement("b");
  title.textContent = tt`${result.rejected.length} satır bağlantı değil, atlanacak:`;
  const fragment = document.createDocumentFragment();
  fragment.append(title);
  for (const line of rejected) {
    const code = document.createElement("code");
    code.textContent = line;
    fragment.append(code);
  }
  bulkRejected.replaceChildren(fragment);
}

/** Listeyi sırayla ekler; başarısızları kutuda bırakır ki tekrar denenebilsin. */
async function addBulk() {
  if (bulkAdding) return;
  const result = parseLinkList(bulkText.value);
  if (result.links.length === 0) return;

  bulkAdding = true;
  bulkAddBtn.disabled = true;
  const kind = kindSelect.value;
  const media = kind === "file" ? false : kind === "media" ? true : undefined;
  const failed: string[] = [];
  const total = result.links.length;

  try {
    for (let index = 0; index < total; index += 1) {
      const url = result.links[index];
      bulkAddBtn.textContent = tt`Ekleniyor ${index + 1}/${total}…`;
      try {
        await api.add({ url, ...(media === undefined ? {} : { media }), dir: sessionDir ?? undefined });
      } catch {
        failed.push(url);
      }
    }
  } finally {
    bulkAdding = false;
  }

  const added = total - failed.length;
  if (failed.length === 0) {
    bulkText.value = "";
    renderBulkPreview();
    closeBulk();
    toast(tt`${added} bağlantı kuyruğa eklendi`, "success");
    return;
  }

  // Kalanları kutuda bırak: kullanıcı düzeltip yeniden deneyebilir.
  bulkText.value = failed.join("\n");
  renderBulkPreview();
  bulkAddBtn.textContent = tt`Kalanları ekle (${failed.length})`;
  bulkAddBtn.disabled = false;
  toast(
    added > 0
      ? `${added} eklendi, ${failed.length} eklenemedi`
      : `${failed.length} bağlantı eklenemedi`,
    "error",
  );
}

$("#bulk-btn").addEventListener("click", () => {
  setOptionsOpen(false);
  openBulk();
});
$("#bulk-close").addEventListener("click", closeBulk);
$("#bulk-cancel").addEventListener("click", closeBulk);
bulkAddBtn.addEventListener("click", () => void addBulk());
bulkText.addEventListener("input", renderBulkPreview);
bulkText.addEventListener("paste", () => {
  // Yapıştırma sonrası metni oku (input olayı da gelir, burada garantiye alıyoruz).
  setTimeout(renderBulkPreview, 0);
});

// ---------------------------------------------------------------------------
// İnceleme paneli (format / kalite seçimi)
// ---------------------------------------------------------------------------


const probeSheet = $<HTMLElement>("#probe-sheet");
const probeTitle = $("#probe-title");
const probeSub = $("#probe-sub");
const probeSummary = $("#probe-summary");
const probeFormats = $("#probe-formats");
const probeExtra = $("#probe-extra");
const probeFilename = $<HTMLInputElement>("#probe-filename");
const probeDir = $<HTMLInputElement>("#probe-dir");

let probeState: ProbeResult | null = null;
let probeSelected: string | null = null;
let probing = false;
/** Probe edilen torrent'in dosya listesi ve secimi. */
let probeFiles: TorrentFile[] | null = null;
let probeFilesToken = 0;

const probeFilesBox = $<HTMLElement>("#probe-files");

// Sag detay paneli: satira tiklaninca acilir. Dosya secimi yalniz buradadir
// (eski `#files-sheet` kaldirildi; tek yol).
const detailPanel = $<HTMLElement>("#detail-panel");
const detailTitle = $("#detail-title");
const detailSub = $("#detail-sub");
const detailMeta = $<HTMLElement>("#detail-meta");
const detailFilesWrap = $<HTMLElement>("#detail-files-wrap");
const detailFiles = $<HTMLElement>("#detail-files");
const detailApply = $<HTMLButtonElement>("#detail-apply");
let detailId: string | null = null;
let detailSelection: TorrentFile[] = [];
let detailCloseTimer: ReturnType<typeof setTimeout> | null = null;

/** Dosya listesini onay kutulariyla cizer; secim degistikce `onChange` cagrilir. */
function renderFileList(
  container: HTMLElement,
  files: TorrentFile[],
  onChange?: (files: TorrentFile[]) => void,
): void {
  /** Basligi secime gore gunceller. */
  const updateHead = (head: HTMLElement) => {
    const picked = files.filter((f) => f.included);
    const total = picked.reduce((sum, f) => sum + f.length, 0);
    const label = head.querySelector("strong");
    if (label) label.textContent = tt`${picked.length}/${files.length} dosya`;
    const amount = head.querySelector(".files-amount");
    if (amount) {
      amount.textContent =
        picked.length === files.length
          ? `· ${formatBytes(total)} (tümü)`
          : `· ${formatBytes(total)} seçili`;
    }
  };

  const head = document.createElement("div");
  head.className = "files-head";
  head.innerHTML = `<strong></strong><span class="files-amount"></span>
    <span class="files-actions">
      <button class="ghost" data-files="all" type="button">Tümü</button>
      <button class="ghost" data-files="none" type="button">Hiçbiri</button>
    </span>`;
  container.replaceChildren(head);
  updateHead(head);

  for (const file of files) {
    const row = document.createElement("label");
    row.className = `file-row${file.included ? " on" : ""}`;
    row.innerHTML = `
      <input type="checkbox" ${file.included ? "checked" : ""} />
      <span class="file-name" title="${escapeAttr(file.path)}">${escapeHtml(file.path)}</span>
      <span class="file-size">${formatBytes(file.length)}</span>`;
    const box = row.querySelector("input") as HTMLInputElement;
    box.addEventListener("change", () => {
      file.included = box.checked;
      row.classList.toggle("on", box.checked);
      updateHead(head);
      onChange?.(files);
    });
    container.append(row);
  }

  head.querySelector<HTMLButtonElement>('[data-files="all"]')?.addEventListener("click", () => {
    for (const file of files) file.included = true;
    renderFileList(container, files, onChange);
    onChange?.(files);
  });
  head.querySelector<HTMLButtonElement>('[data-files="none"]')?.addEventListener("click", () => {
    for (const file of files) file.included = false;
    renderFileList(container, files, onChange);
    onChange?.(files);
  });
}

/** Secili dosya indeksleri; hepsi seciliyse `undefined` (motor tumunu indirir). */
function selectedIndexes(files: TorrentFile[]): number[] | undefined {
  const picked = files.filter((f) => f.included).map((f) => f.index);
  if (picked.length === 0 || picked.length === files.length) return undefined;
  return picked;
}

let probeCloseTimer: ReturnType<typeof setTimeout> | null = null;

function closeProbe() {
  closeModal(probeSheet);
  probeSheet.classList.remove("open");
  probeCloseTimer = setTimeout(() => {
    probeSheet.hidden = true;
    probeCloseTimer = null;
  }, 200);
  overlay.hidden = true;
}

function openProbe(result: ProbeResult, opener: HTMLElement | null = null) {
  probeState = result;
  probeSelected = result.formats[0]?.id ?? null;
  probeTitle.textContent = result.title || t("İndirme seçenekleri");
  probeSub.textContent = hostOf(result.finalUrl || result.url);
  probeFilename.value = result.filename ?? "";
  probeDir.value = sessionDir ?? settings?.downloadDir ?? info?.downloadDir ?? "";

  const bits: string[] = [];
  if (result.size) bits.push(formatBytes(result.size));
  if (result.kind) bits.push(kindLabel(result.kind));
  if (result.resumable) bits.push("devam ettirilebilir");
  if (result.durationSecs) bits.push(formatDuration(result.durationSecs));
  probeSummary.textContent = bits.join(" · ");
  probeSummary.hidden = bits.length === 0;

  const rows: string[] = [];
  for (const format of result.formats) {
    const checked = format.id === probeSelected ? "checked" : "";
    rows.push(
      `<label class="format-row${checked ? " selected" : ""}">
        <input type="radio" name="probe-format" value="${escapeAttr(format.id)}" ${checked} />
        <span class="format-label">${escapeHtml(format.label)}</span>
        ${format.note ? `<span class="format-note">${escapeHtml(format.note)}</span>` : ""}
      </label>`,
    );
  }
  if (rows.length === 0) {
    rows.push(
      `<p class="hint">${
        result.kind === "torrent"
          ? "Torrent tek parça olarak iner; hangi dosyaların ineceğini aşağıdan seçersin."
          : "Bu bağlantı için kalite listesi yok; dosya olduğu gibi indirilecek."
      }</p>`,
    );
  }
  probeFormats.innerHTML = rows.join("");

  const extra: string[] = [];
  if (result.candidates.length > 1) {
    extra.push(
      `<details class="candidates"><summary>Diğer kaynaklar (${result.candidates.length})</summary>${result.candidates
        .map(
          (candidate) =>
            `<div class="candidate"><span>${escapeHtml(candidate.label)}</span><code title="${escapeAttr(candidate.url)}">${escapeHtml(shortenUrl(candidate.url))}</code></div>`,
        )
        .join("")}</details>`,
    );
  }
  for (const warning of result.warnings) {
    extra.push(`<p class="hint warn">${escapeHtml(warning)}</p>`);
  }
  if (result.needsYtdlp) {
    extra.push(`<p class="hint">Kalite listesi yt-dlp'den alındı.</p>`);
  }
  probeExtra.innerHTML = extra.join("");

  // Torrent: dosya listesi ve secim (arka planda getirilir).
  probeFiles = null;
  const token = ++probeFilesToken;
  if (result.kind === "torrent") {
    probeFilesBox.hidden = false;
    probeFilesBox.innerHTML = `<p class="hint">${escapeHtml(t("Torrent dosyaları okunuyor… (magnet ise peer beklenir)"))}</p>`;
    void loadTorrentFiles(result.url, token);
  } else {
    probeFilesBox.hidden = true;
    probeFilesBox.replaceChildren();
  }

  probeSheet.hidden = false;
  overlay.hidden = false;
  if (probeCloseTimer) {
    clearTimeout(probeCloseTimer);
    probeCloseTimer = null;
  }
  requestAnimationFrame(() => probeSheet.classList.add("open"));
  openModal(probeSheet, opener);
}

/** Probe penceresi icin torrent dosya listesini getirir. */
async function loadTorrentFiles(source: string, token: number) {
  try {
    const listing: TorrentListing = await api.listTorrentFiles(source);
    if (token !== probeFilesToken) return;
    probeFiles = listing.files;
    if (listing.files.length === 0) {
      probeFilesBox.hidden = true;
      return;
    }
    if (probeState?.kind === "torrent") {
      const newTotal = listing.files.reduce((sum, f) => sum + f.length, 0);
      const bits: string[] = [];
      if (newTotal) bits.push(formatBytes(newTotal));
      bits.push(`${listing.files.length} dosya`);
      bits.push("torrent");
      if (probeState.resumable) bits.push("devam ettirilebilir");
      probeSummary.textContent = bits.join(" · ");
      probeSummary.hidden = false;
      if (listing.name) probeTitle.textContent = listing.name;
      if (!probeFilename.value.trim()) probeFilename.value = listing.name;
    }
    renderFileList(probeFilesBox, listing.files);
  } catch (err) {
    if (token !== probeFilesToken) return;
    probeFilesBox.hidden = false;
    probeFilesBox.innerHTML = `<p class="hint warn">${escapeHtml(tt`Dosya listesi alınamadı: ${String(err)}`)}</p>`;
  }
}

probeFormats.addEventListener("change", (event) => {
  const input = event.target as HTMLInputElement;
  if (input.name !== "probe-format") return;
  probeSelected = input.value;
  for (const row of probeFormats.querySelectorAll(".format-row")) {
    row.classList.toggle("selected", row.contains(input));
  }
});

$("#probe-close").addEventListener("click", closeProbe);
$("#probe-cancel").addEventListener("click", closeProbe);
$("#probe-dir-change").addEventListener("click", () => void pickTargetDir());

$("#probe-download").addEventListener("click", async () => {
  if (!probeState) return;
  const button = $<HTMLButtonElement>("#probe-download");
  button.disabled = true;
  try {
    const format = probeSelected;
    const files = probeFiles ? selectedIndexes(probeFiles) : undefined;
    if (probeFiles && probeFiles.every((f) => !f.included)) {
      toast("En az bir dosya seçmelisin", "error");
      return;
    }
    await api.add({
      url: probeState.url,
      filename: probeFilename.value.trim() || undefined,
      // HLS/DASH kendi motorumuzla indirilir: en iyi varyantı motor seçer,
      // bu yüzden `media`/`format` gönderilmez (yt-dlp yoluna sapmasın).
      media: probeState.kind === "media" ? true : undefined,
      format:
        probeState.kind === "hls" || probeState.kind === "dash"
          ? undefined
          : format && format !== "direct"
            ? format
            : undefined,
      files,
      dir: sessionDir ?? undefined,
    });
    toast(files ? tt`${files.length} dosya indirilecek` : t("Kuyruğa eklendi"), "success");
    closeProbe();
    urlInput.value = "";
  } catch (err) {
    toast(String(err), "error");
  } finally {
    button.disabled = false;
  }
});

/* ---------------- Sag detay paneli ---------------- */

/** Panelde gosterilecek meta satirlari. Deger `—` ise satir cizilmez. */
function detailRows(item: Download): Array<[string, string]> {
  const remaining =
    item.totalBytes && item.speedBps > 0
      ? Math.max(0, item.totalBytes - item.downloadedBytes) / item.speedBps
      : 0;
  const rows: Array<[string, string]> = [
    ["Ad", item.filename],
    ["Kaynak", hostOf(item.url)],
    [
      "Boyut",
      item.totalBytes
        ? `${formatBytes(item.downloadedBytes)} / ${formatBytes(item.totalBytes)}`
        : formatBytes(item.downloadedBytes),
    ],
    ["Durum", t(STATUS_TEXT[item.status])],
    ["Hız", item.status === "downloading" && item.speedBps > 0 ? `${formatBytes(item.speedBps)}/s` : "—"],
    ["Kalan", remaining > 0 ? formatEta(remaining) : "—"],
  ];
  // Tam yolu ve hatayi yalnizca varken goster.
  rows.push(["Konum", item.filePath ?? item.dir]);
  if (item.error) rows.push(["Hata", item.error]);
  return rows;
}

function renderDetailMeta(item: Download) {
  const fragment = document.createDocumentFragment();
  for (const [label, value] of detailRows(item)) {
    if (!value) continue;
    const dt = document.createElement("dt");
    dt.textContent = label;
    const dd = document.createElement("dd");
    // Disaridan gelen metin: `textContent` (asla innerHTML).
    dd.textContent = value;
    if (label === "Ad" || label === "Konum") dd.title = value;
    fragment.append(dt, dd);
  }
  detailMeta.replaceChildren(fragment);
}

function openDetail(item: Download) {
  detailId = item.id;
  detailTitle.textContent = item.filename;
  detailSub.textContent = hostOf(item.url);
  renderDetailMeta(item);

  // Dosya secimi yalniz torrent'te ve liste geldiyse.
  const hasFiles = item.kind === "torrent" && Boolean(item.torrentFiles?.length);
  detailFilesWrap.hidden = !hasFiles;
  detailApply.hidden = !hasFiles;
  if (hasFiles) {
    detailSelection = item.torrentFiles!.map((f) => ({ ...f }));
    renderFileList(detailFiles, detailSelection);
  } else {
    detailSelection = [];
    detailFiles.replaceChildren();
  }

  detailPanel.hidden = false;
  if (detailCloseTimer) {
    clearTimeout(detailCloseTimer);
    detailCloseTimer = null;
  }
  requestAnimationFrame(() => detailPanel.classList.add("open"));
  $("#detail-close").focus();
}

function closeDetail() {
  if (detailPanel.hidden) return;
  detailPanel.classList.remove("open");
  detailCloseTimer = setTimeout(() => {
    detailPanel.hidden = true;
    detailCloseTimer = null;
  }, 200);
  detailId = null;
}

$("#detail-close").addEventListener("click", closeDetail);

detailApply.addEventListener("click", async () => {
  const id = detailId;
  if (!id) return;
  const picked = detailSelection.filter((f) => f.included).map((f) => f.index);
  if (picked.length === 0) {
    toast("En az bir dosya seçmelisin", "error");
    return;
  }
  detailApply.disabled = true;
  try {
    await api.setTorrentFiles(id, picked);
    toast(tt`${picked.length} dosya seçildi`, "success");
    closeDetail();
  } catch (err) {
    toast(String(err), "error");
  } finally {
    detailApply.disabled = false;
  }
});

async function probeAndOpen() {
  const url = urlInput.value.trim();
  if (!url || probing) return;
  probing = true;
  addBtn.classList.add("busy");
  // Odak, probe yanıtı beklenirken kayabilir: açan öğeyi şimdiden sakla.
  const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  try {
    if (!settings) settings = await api.getSettings();
    const kind = kindSelect.value;
    const result = await api.probe(url, kind === "file" ? false : kind === "media" ? true : undefined);
    openProbe(result, opener);
  } catch (err) {
    toast(String(err), "error");
  } finally {
    probing = false;
    addBtn.classList.remove("busy");
  }
}

addForm.addEventListener("submit", (event) => {
  event.preventDefault();
  void addFromForm();
});

$("#probe-btn").addEventListener("click", () => void probeAndOpen());

list.addEventListener("click", async (event) => {
  const target = event.target as HTMLElement;
  // Seçim kutusu: satır eylemiyle karışmasın.
  const pick = target.closest<HTMLInputElement>(".pick input");
  if (pick) {
    const row = pick.closest<HTMLElement>(".row");
    const id = row?.dataset.id;
    if (id) {
      if (pick.checked) selection.add(id);
      else selection.delete(id);
      renderSelectionBar();
    }
    return;
  }
  const button = target.closest<HTMLButtonElement>("button[data-action]");
  if (!button) {
    // Satirin kendisi (ya da adi) detay panelini acar. Buton/kutu/etiket
    // tiklamalari yukarida ele alindi; buraya yalniz "bos" satir alani duser.
    if (target.closest("button, input, label")) return;
    const row = target.closest<HTMLElement>(".row");
    const id = row?.dataset.id;
    const item = id ? downloads.find((d) => d.id === id) : undefined;
    if (item) openDetail(item);
    return;
  }
  const row = button.closest<HTMLElement>(".row");
  const id = row?.dataset.id;
  if (!id) return;
  const action = button.dataset.action;
  button.disabled = true;
  try {
    switch (action) {
      case "pause":
        await api.pause(id);
        break;
      case "resume":
        await api.resume(id);
        break;
      case "cancel":
        await api.cancel(id);
        toast("İndirme iptal edildi", "info");
        break;
      case "remove":
        await api.remove(id, false);
        break;
      case "delete":
        if (confirm("Dosya diskten de silinsin mi?")) {
          await api.remove(id, true);
          toast("Dosya ve kayıt silindi", "info");
        }
        break;
      case "open":
        await api.openDownload(id);
        break;
      case "reveal":
        await api.revealDownload(id);
        break;
      case "files": {
        const item = downloads.find((d) => d.id === id);
        if (item) openDetail(item);
        break;
      }
    }
  } catch (err) {
    toast(String(err), "error");
  } finally {
    button.disabled = false;
  }
});

function resetRows() {
  for (const refs of rows.values()) refs.root.remove();
  rows.clear();
}

selectbar.addEventListener("click", (event) => {
  const button = (event.target as HTMLElement).closest<HTMLButtonElement>("button[data-bulk]");
  if (!button) return;
  const action = button.dataset.bulk;
  if (action === "clear") {
    selection.clear();
    for (const refs of rows.values()) refs.pick.checked = false;
    renderSelectionBar();
    return;
  }
  if (action === "pause" || action === "resume" || action === "cancel" || action === "remove") {
    void runBulk(action);
  }
});

content.addEventListener("scroll", scheduleScrollRender, { passive: true });
window.addEventListener("resize", scheduleScrollRender);

filters.addEventListener("click", (event) => {
  const button = (event.target as HTMLElement).closest<HTMLButtonElement>("button[data-filter]");
  if (!button) return;
  filter = button.dataset.filter as Filter;
  for (const chip of filters.querySelectorAll("button")) {
    chip.classList.toggle("active", chip === button);
  }
  resetRows();
  render();
});

// Arama: yazdıkça süzer (kayıt sayısı yüzlerle sınırlı, debounce gereksiz).
searchInput.addEventListener("input", () => {
  query = searchInput.value;
  resetRows();
  render();
});

// Sıralama: tercih kalıcı (localStorage), satırlar yeniden dizilir.
sortSelect.value = sort;
sortSelect.addEventListener("change", () => {
  sort = sortSelect.value as Sort;
  writeSort(sort);
  render();
});

$("#clear-btn").addEventListener("click", async () => {
  try {
    await api.clearFinished(false);
    toast("Biten kayıtlar temizlendi", "info");
  } catch (err) {
    toast(String(err), "error");
  }
});

$("#paste-btn").addEventListener("click", async () => {
  try {
    const text = await navigator.clipboard.readText();
    if (!text.trim()) {
      urlInput.focus();
      return;
    }
    // Panoda birden çok bağlantı varsa toplu pencereyi aç (tek tık = liste hazır).
    const parsed = parseLinkList(text);
    if (parsed.links.length > 1) {
      openBulk(text);
      return;
    }
    urlInput.value = text.trim();
    urlInput.focus();
  } catch {
    urlInput.focus();
    toast("Panoya erişilemedi — Ctrl+V ile yapıştır", "info");
  }
});

function captureText(state: { enabled: boolean; running: boolean; url: string | null }): string {
  if (!state.enabled) return "yakalama kapalı";
  if (!state.running) return "yakalama bekliyor";
  return `yakalama :${state.url?.split(":").pop() ?? ""}`;
}

function updateCapture(info: AppInfo | null) {
  if (!info) return;
  const state = info.capture;
  captureDot.className = `status-dot ${state.running ? "on" : state.enabled ? "warn" : "off"}`;
  captureLabel.textContent = captureText(state);
  captureFooter.textContent = state.running && state.url ? `Eklenti: ${state.url}/add` : "";
  capturePill.title = state.url ? `${state.url}/health` : t("Yakalama sunucusu kapalı");
}

async function loadInfo() {
  try {
    info = await api.appInfo();
    updateCapture(info);
    footerInfo.textContent = `Hydra DL v${info.version} · ${info.downloadDir}`;
  } catch (err) {
    console.error(err);
  }
}

// ---------------------------------------------------------------------------
// Ayarlar
// ---------------------------------------------------------------------------

const setDir = $<HTMLInputElement>("#set-dir");
const setConcurrent = $<HTMLInputElement>("#set-concurrent");
const setConnections = $<HTMLInputElement>("#set-connections");
const setSpeed = $<HTMLInputElement>("#set-speed");
const setAutoResume = $<HTMLInputElement>("#set-autoresume");
const setNotify = $<HTMLInputElement>("#set-notify");
const setUpdateCheck = $<HTMLInputElement>("#set-update-check");
const setClipboardWatch = $<HTMLInputElement>("#set-clipboard-watch");
const setScheduleStart = $<HTMLInputElement>("#set-schedule-start");
const setScheduleEnd = $<HTMLInputElement>("#set-schedule-end");
const setProxy = $<HTMLInputElement>("#set-proxy");
const setCapture = $<HTMLInputElement>("#set-capture");
const setCapturePort = $<HTMLInputElement>("#set-capture-port");
const captureUrl = $<HTMLInputElement>("#capture-url");
const setYtdlp = $<HTMLInputElement>("#set-ytdlp");
const setAsk = $<HTMLInputElement>("#set-ask");
const setHunter = $<HTMLInputElement>("#set-hunter");
const setWeb = $<HTMLInputElement>("#set-web");
const setWebPort = $<HTMLInputElement>("#set-web-port");
const setWebToken = $<HTMLInputElement>("#set-web-token");
const setWebTls = $<HTMLInputElement>("#set-web-tls");
const setTorrent = $<HTMLInputElement>("#set-torrent");
const webUrl = $<HTMLInputElement>("#web-url");
const qrRow = $("#qr-row");
const webQr = $<HTMLImageElement>("#web-qr");
const ytdlpStatus = $("#ytdlp-status");
const ytdlpInstallStatus = $("#ytdlp-install-status");
const installYtdlpBtn = $<HTMLButtonElement>("#install-ytdlp");
const notifyTestBtn = $<HTMLButtonElement>("#notify-test");
const saveSettingsBtn = $<HTMLButtonElement>("#save-settings");
const aboutInfo = $("#about-info");
const stateInfo = $("#state-info");

function bindSettingsForm(source: Settings, appInfo: AppInfo | null) {
  setDir.value = source.downloadDir;
  languageSelect.value = normalizeLanguage(source.language);
  setConcurrent.value = String(source.maxConcurrent);
  setConnections.value = String(source.connections);
  setSpeed.value = String(source.speedLimitKbps);
  setAutoResume.checked = source.autoResume;
  setNotify.checked = source.notifyOnFinish;
  setUpdateCheck.checked = source.updateCheck !== false;
  setClipboardWatch.checked = Boolean(source.clipboardWatch);
  setScheduleStart.value = source.scheduleStart ?? "";
  setScheduleEnd.value = source.scheduleEnd ?? "";
  setProxy.value = source.proxyUrl ?? "";
  setCapture.checked = source.captureEnabled;
  setCapturePort.value = String(source.capturePort);
  captureUrl.value =
    appInfo?.capture.url ?? `http://127.0.0.1:${source.capturePort}`;
  setAsk.checked = source.askOnDownload;
  setHunter.checked = source.hunterEnabled;
  setWeb.checked = source.webEnabled;
  setWebPort.value = String(source.webPort);
  setWebToken.value = source.webToken;
  setWebTls.checked = source.webTls;
  setTorrent.checked = source.torrentEnabled;
  const web = appInfo?.web;
  const scheme = source.webTls ? "https" : "http";
  webUrl.value = web?.url ?? `${scheme}://127.0.0.1:${source.webPort}`;
  if (appInfo?.webQr) {
    webQr.src = appInfo.webQr;
    qrRow.hidden = false;
  } else {
    qrRow.hidden = true;
  }
  setYtdlp.value = source.ytdlpPath;
  const availability = appInfo?.ytdlp;
  ytdlpStatus.textContent = availability?.available
    ? `Bulundu: ${availability.path}${availability.version ? ` (v${availability.version})` : ""}`
    : "yt-dlp bulunamadı — video indirmeleri için gerekli.";
  ytdlpStatus.className = `hint ${availability?.available ? "ok" : "warn"}`;
  aboutInfo.textContent = appInfo
    ? `Sürüm ${appInfo.version} · çalışma süresi ${formatUptime(appInfo.uptimeSecs)}`
    : "";
  stateInfo.textContent = appInfo ? tt`Durum dosyası: ${appInfo.statePath}` : "";
}

async function openSettings() {
  // Çekmece **hemen** açılır; alanlar veri gelince dolar. Böylece yavaş bir
  // arka uç çağrısı (ör. yt-dlp sürüm kontrolü) arayüzü kilitlemez.
  const hadData = Boolean(settings && info);
  if (hadData) {
    bindSettingsForm(settings!, info!);
    updateCapture(info!);
  }
  overlay.hidden = false;
  drawer.hidden = false;
  requestAnimationFrame(() => drawer.classList.add("open"));

  saveSettingsBtn.disabled = true;
  try {
    const [loaded, loadedInfo] = await Promise.all([api.getSettings(), api.appInfo()]);
    settings = loaded;
    info = loadedInfo;
    bindSettingsForm(loaded, loadedInfo);
    updateCapture(loadedInfo);
    footerInfo.textContent = `Hydra DL v${loadedInfo.version} · ${loadedInfo.downloadDir}`;
  } catch (err) {
    toast(String(err), "error");
    if (!hadData) closeSettings();
  } finally {
    saveSettingsBtn.disabled = false;
  }
}

function closeSettings() {
  drawer.classList.remove("open");
  overlay.hidden = true;
  setTimeout(() => {
    drawer.hidden = true;
  }, 220);
}

async function saveSettings() {
  if (!settings) return;
  const next: Settings = {
    ...settings,
    downloadDir: setDir.value.trim(),
    maxConcurrent: clampNumber(setConcurrent.value, 1, 10, 3),
    connections: clampNumber(setConnections.value, 1, 16, 8),
    speedLimitKbps: clampNumber(setSpeed.value, 0, 10_000_000, 0),
    autoResume: setAutoResume.checked,
    notifyOnFinish: setNotify.checked,
    updateCheck: setUpdateCheck.checked,
    clipboardWatch: setClipboardWatch.checked,
    scheduleStart: setScheduleStart.value.trim(),
    scheduleEnd: setScheduleEnd.value.trim(),
    proxyUrl: setProxy.value.trim(),
    captureEnabled: setCapture.checked,
    capturePort: clampNumber(setCapturePort.value, 1024, 65535, 6712),
    ytdlpPath: setYtdlp.value.trim(),
    askOnDownload: setAsk.checked,
    hunterEnabled: setHunter.checked,
    webEnabled: setWeb.checked,
    webPort: clampNumber(setWebPort.value, 1024, 65535, 6790),
    webToken: setWebToken.value.trim().replace(/[^A-Za-z0-9]/g, ""),
    webTls: setWebTls.checked,
    torrentEnabled: setTorrent.checked,
    language: normalizeLanguage(languageSelect.value),
  };
  try {
    settings = await api.saveSettings(next);
    // Dil değiştiyse arayüzü hemen uygula (yeniden başlatma gerekmesin).
    applyLanguage(settings.language);
    await loadInfo();
    bindSettingsForm(settings, info);
    toast("Ayarlar kaydedildi", "success");
    closeSettings();
  } catch (err) {
    toast(String(err), "error");
  }
}

// ---------------------------------------------------------------------------
// Dil / yerelleştirme
// ---------------------------------------------------------------------------

const languageSelect = $<HTMLSelectElement>("#set-language");
// Seçim anında uygula (anında geri bildirim); kalıcı olması için Kaydet gerekir.
languageSelect.addEventListener("change", () => applyLanguage(languageSelect.value));

/**
 * Arayüz dilini uygular: statik HTML metinlerini çevirir ve belge dilini ayarlar.
 *
 * Neden sayfa yeniden yüklenmiyor: indirmeler sürerken yeniden yükleme listeyi
 * boşaltır ve SSE'yi koparır. DOM yerelleştirme metin düğümlerini yerinde
 * değiştirir; dinamik metinler bir sonraki render'da doğru dilde yazılır.
 */
function applyLanguage(language: string) {
  const active = setLanguage(language);
  document.documentElement.lang = active;
  localizeDom(document);
  // Klasör düğmesinin etiketi seçime/dile göre yeniden yazılır.
  paintTargetDir();
  // Çeviri sonrası dinamik metinleri tazele (rozetler, sayaçlar).
  render();
  refreshYtdlpStatusText();
}

/** Dinamik yt-dlp durum metnini aktif dilde yeniden yazar. */
function refreshYtdlpStatusText() {
  const availability = info?.ytdlp;
  if (!availability) return;
  ytdlpStatus.textContent = availability.available
    ? `Bulundu: ${availability.path}${availability.version ? ` (v${availability.version})` : ""}`
    : "yt-dlp bulunamadı — video indirmeleri için gerekli.";
  ytdlpStatus.className = `hint ${availability.available ? "ok" : "warn"}`;
}

function clampNumber(raw: string, min: number, max: number, fallback: number): number {
  const value = Number.parseInt(raw, 10);
  if (!Number.isFinite(value)) return fallback;
  return Math.min(max, Math.max(min, value));
}

$("#settings-btn").addEventListener("click", () => void openSettings());
capturePill.addEventListener("click", () => void openSettings());
$("#settings-close").addEventListener("click", closeSettings);
$("#cancel-settings").addEventListener("click", closeSettings);
overlay.addEventListener("click", closeSettings);
saveSettingsBtn.addEventListener("click", () => void saveSettings());

$("#gen-token").addEventListener("click", () => {
  const bytes = new Uint8Array(6);
  crypto.getRandomValues(bytes);
  setWebToken.value = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
});

$("#copy-web").addEventListener("click", async () => {
  try {
    await navigator.clipboard.writeText(webUrl.value);
    toast("Web adresi kopyalandı", "success");
  } catch {
    webUrl.select();
    toast("Kopyalanamadı — elle seçip Ctrl+C kullan", "info");
  }
});

// ---------------------------------------------------------------------------
// yt-dlp kurulumu
// ---------------------------------------------------------------------------

function renderInstallProgress(progress: InstallProgress) {
  if (progress.stage === "downloading") {
    const total = progress.total;
    if (total && total > 0) {
      const percentText = `${Math.round((progress.downloaded / total) * 100)}%`;
      ytdlpInstallStatus.textContent = tt`İndiriliyor… ${percentText} (${formatBytes(progress.downloaded)} / ${formatBytes(total)})`;
    } else {
      ytdlpInstallStatus.textContent = tt`İndiriliyor… ${formatBytes(progress.downloaded)}`;
    }
    ytdlpInstallStatus.className = "hint";
    return;
  }
  if (progress.stage === "verifying") {
    ytdlpInstallStatus.textContent = t("Doğrulanıyor…");
    ytdlpInstallStatus.className = "hint";
    return;
  }
  if (progress.stage === "done") {
    ytdlpInstallStatus.textContent = t("Kuruldu ve doğrulandı.");
    ytdlpInstallStatus.className = "hint ok";
    return;
  }
  if (progress.stage === "failed") {
    ytdlpInstallStatus.textContent = progress.error ?? t("Kurulum başarısız");
    ytdlpInstallStatus.className = "hint warn";
  }
}

installYtdlpBtn.addEventListener("click", async () => {
  installYtdlpBtn.disabled = true;
  ytdlpInstallStatus.textContent = t("Başlatılıyor…");
  ytdlpInstallStatus.className = "hint";
  try {
    const status = await api.installYtdlp();
    if (status.available) {
      toast("yt-dlp kuruldu", "success");
      await loadInfo();
      if (settings) bindSettingsForm(settings, info);
    }
  } catch (err) {
    ytdlpInstallStatus.textContent = String(err);
    ytdlpInstallStatus.className = "hint warn";
    toast(String(err), "error");
  } finally {
    installYtdlpBtn.disabled = false;
  }
});

// ---------------------------------------------------------------------------
// yt-dlp güncelleme
// ---------------------------------------------------------------------------

const checkYtdlpBtn = $<HTMLButtonElement>("#check-ytdlp");
const updateYtdlpBtn = $<HTMLButtonElement>("#update-ytdlp");
const ytdlpUpdateStatus = $("#ytdlp-update-status");
/** Son kontrolün sonucu: "Güncelle" düğmesi bunu kullanır. */
let pendingUpdate: string | null = null;

function renderUpdateCheck(check: YtdlpUpdateCheck) {
  pendingUpdate = null;
  updateYtdlpBtn.hidden = true;

  if (check.error) {
    ytdlpUpdateStatus.textContent = check.error;
    ytdlpUpdateStatus.className = "hint warn";
    return;
  }
  if (!check.latest) {
    ytdlpUpdateStatus.textContent = t("Son sürüm öğrenilemedi.");
    ytdlpUpdateStatus.className = "hint warn";
    return;
  }
  if (check.updateAvailable) {
    pendingUpdate = check.latest;
    ytdlpUpdateStatus.textContent = tt`Yeni sürüm: ${check.latest} (kurulu ${check.current ?? t("bilinmiyor")})`;
    ytdlpUpdateStatus.className = "hint warn";
    updateYtdlpBtn.hidden = false;
    updateYtdlpBtn.textContent = tt`Güncelle (${check.latest})`;
    return;
  }
  ytdlpUpdateStatus.textContent = tt`Güncel — son sürüm ${check.latest}.`;
  ytdlpUpdateStatus.className = "hint ok";
}

checkYtdlpBtn.addEventListener("click", async () => {
  checkYtdlpBtn.disabled = true;
  updateYtdlpBtn.disabled = true;
  ytdlpUpdateStatus.textContent = "Kontrol ediliyor…";
  ytdlpUpdateStatus.className = "hint";
  try {
    renderUpdateCheck(await api.checkYtdlpUpdate());
  } catch (err) {
    ytdlpUpdateStatus.textContent = String(err);
    ytdlpUpdateStatus.className = "hint warn";
  } finally {
    checkYtdlpBtn.disabled = false;
    updateYtdlpBtn.disabled = false;
  }
});

updateYtdlpBtn.addEventListener("click", async () => {
  if (!pendingUpdate) return;
  const previous = pendingUpdate;
  checkYtdlpBtn.disabled = true;
  updateYtdlpBtn.disabled = true;
  ytdlpUpdateStatus.textContent = tt`Güncelleniyor → ${previous}…`;
  ytdlpUpdateStatus.className = "hint";
  try {
    // Güncelleme = aynı kurulum yolu (indir → doğrula → yerine koy).
    const status = await api.installYtdlp();
    if (status.available) {
      toast(tt`yt-dlp ${status.version ?? previous} sürümüne güncellendi`, "success");
      ytdlpUpdateStatus.textContent = tt`Güncellendi: ${status.version ?? previous}.`;
      ytdlpUpdateStatus.className = "hint ok";
      pendingUpdate = null;
      updateYtdlpBtn.hidden = true;
      await loadInfo();
      if (settings) bindSettingsForm(settings, info);
    }
  } catch (err) {
    ytdlpUpdateStatus.textContent = String(err);
    ytdlpUpdateStatus.className = "hint warn";
    toast(String(err), "error");
  } finally {
    checkYtdlpBtn.disabled = false;
    updateYtdlpBtn.disabled = false;
  }
});

notifyTestBtn.addEventListener("click", async () => {
  notifyTestBtn.disabled = true;
  try {
    await api.notifyTest();
    toast("Test bildirimi gönderildi", "success");
  } catch (err) {
    toast(tt`Bildirim gönderilemedi: ${String(err)}`, "error");
  } finally {
    notifyTestBtn.disabled = false;
  }
});

// ---------------------------------------------------------------------------
// Ayarları dışa / içe aktarma (yedekleme)
// ---------------------------------------------------------------------------

const backupStatus = $("#backup-status");
const exportTokenBox = $<HTMLInputElement>("#export-token");

/** Alan adlarını kullanıcıya gösterilecek Türkçe etiketlere çevirir. */
const SETTING_LABELS: Record<string, string> = {
  downloadDir: "indirme klasörü",
  maxConcurrent: "eşzamanlı indirme",
  connections: "bağlantı sayısı",
  speedLimitKbps: "hız sınırı",
  captureEnabled: "yakalama",
  capturePort: "yakalama portu",
  ytdlpPath: "yt-dlp yolu",
  autoResume: "otomatik devam",
  askOnDownload: "eklenti onayı",
  hunterEnabled: "avcı modu",
  webEnabled: "web arayüzü",
  webPort: "web portu",
  webBind: "dinleme adresi",
  webToken: "erişim anahtarı",
  webTls: "HTTPS",
  torrentEnabled: "torrent",
  notifyOnFinish: "bildirimler",
  updateCheck: "güncelleme kontrolü",
  clipboardWatch: "pano izleme",
  proxyUrl: "proxy",
  language: "dil",
};

function labelOf(key: string): string {
  return SETTING_LABELS[key] ?? key;
}

function setBackupStatus(message: string, tone: "" | "ok" | "warn" = "") {
  backupStatus.textContent = message;
  backupStatus.className = `hint ${tone}`.trim();
}

$("#export-settings").addEventListener("click", async () => {
  const button = $<HTMLButtonElement>("#export-settings");
  button.disabled = true;
  try {
    const chosen = await save({
      defaultPath: `hydra-ayarlar-${new Date().toISOString().slice(0, 10)}.json`,
      filters: [{ name: "JSON", extensions: ["json"] }],
      title: "Ayarları dışa aktar",
    });
    if (typeof chosen !== "string" || !chosen.trim()) {
      setBackupStatus("Vazgeçildi.");
      return;
    }
    const written = await api.exportSettingsTo(chosen, exportTokenBox.checked);
    const withToken = exportTokenBox.checked ? " (erişim anahtarı dahil)" : "";
    setBackupStatus(`Aktarıldı${withToken}: ${written}`, "ok");
    toast("Ayarlar dışa aktarıldı", "success");
  } catch (err) {
    setBackupStatus(String(err), "warn");
    toast(String(err), "error");
  } finally {
    button.disabled = false;
  }
});

$("#import-settings").addEventListener("click", async () => {
  const button = $<HTMLButtonElement>("#import-settings");
  button.disabled = true;
  try {
    const chosen = await open({
      multiple: false,
      filters: [{ name: "JSON", extensions: ["json"] }],
      title: "Ayar dosyası seç",
    });
    if (typeof chosen !== "string" || !chosen.trim()) {
      setBackupStatus("Vazgeçildi.");
      return;
    }
    const report = await api.importSettingsFrom(chosen);
    // Uygulanan ayarları forma yansıt ve bilgi durumunu tazele.
    settings = report.settings;
    await loadInfo();
    bindSettingsForm(report.settings, info);

    const parts: string[] = [];
    if (report.changed.length > 0) {
      parts.push(`${report.changed.length} ayar güncellendi (${report.changed.map(labelOf).join(", ")})`);
    } else {
      parts.push("Dosyadaki ayarlar zaten geçerliydi");
    }
    if (report.warnings.length > 0) parts.push(report.warnings.join(" "));
    setBackupStatus(parts.join(" · "), report.warnings.length > 0 ? "warn" : "ok");
    toast(
      report.changed.length > 0 ? "Ayarlar içe aktarıldı" : "Değişiklik yok",
      report.warnings.length > 0 ? "info" : "success",
    );
  } catch (err) {
    setBackupStatus(String(err), "warn");
    toast(String(err), "error");
  } finally {
    button.disabled = false;
  }
});

$("#browse-btn").addEventListener("click", async () => {  try {
    const chosen = await open({
      directory: true,
      multiple: false,
      defaultPath: setDir.value || undefined,
      title: "İndirme klasörü seç",
    });
    if (typeof chosen === "string") setDir.value = chosen;
  } catch (err) {
    toast(String(err), "error");
  }
});

$("#copy-capture").addEventListener("click", async () => {
  try {
    await navigator.clipboard.writeText(captureUrl.value);
    toast("Adres kopyalandı", "success");
  } catch {
    captureUrl.select();
    toast("Kopyalanamadı — elle seçip Ctrl+C kullan", "info");
  }
});

setCapture.addEventListener("change", () => {
  captureUrl.value = `http://127.0.0.1:${setCapturePort.value || 6712}`;
});

setCapturePort.addEventListener("input", () => {
  if (setCapture.checked) {
    captureUrl.value = `http://127.0.0.1:${setCapturePort.value || 6712}`;
  }
});

setWebPort.addEventListener("input", () => {
  webUrl.value = `http://127.0.0.1:${setWebPort.value || 6790}`;
});

// ---------------------------------------------------------------------------
// Kısayollar
// ---------------------------------------------------------------------------

window.addEventListener("keydown", (event) => {
  const target = event.target as HTMLElement | null;
  const typing =
    target instanceof HTMLInputElement ||
    target instanceof HTMLTextAreaElement ||
    target?.isContentEditable === true;

  if (event.key === "Escape") {
    // Pencereler `closeBulk`/`closeProbe` üzerinden kapanır; ikisi de
    // `closeModal` çağırır (odak açan öğeye döner, `inert` kalkar).
    if (!bulkSheet.hidden) {
      closeBulk();
      return;
    }
    if (!probeSheet.hidden) {
      closeProbe();
      return;
    }
    if (!detailPanel.hidden) {
      closeDetail();
      return;
    }
    if (!drawer.hidden) closeSettings();
    if (document.activeElement === searchInput && searchInput.value.length > 0) {
      searchInput.value = "";
      query = "";
      resetRows();
      render();
    }
  }
  // Ctrl+F ya da tek başına "/" → geçmişte arama kutusuna git.
  if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "f") {
    event.preventDefault();
    searchInput.focus();
    searchInput.select();
    return;
  }
  if (event.key === "/" && !typing) {
    event.preventDefault();
    searchInput.focus();
    return;
  }
  if ((event.ctrlKey || event.metaKey) && event.key === "Enter") {
    event.preventDefault();
    void probeAndOpen();
  }
  if ((event.ctrlKey || event.metaKey) && (event.key === "," || event.key === "ö")) {
    event.preventDefault();
    void openSettings();
  }
  if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "l") {
    event.preventDefault();
    urlInput.focus();
    urlInput.select();
  }
  // Ctrl+A (yazı alanında değilken) → görünen tüm kayıtları seç.
  if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "a" && !typing) {
    event.preventDefault();
    for (const item of sortDownloads(downloads.filter(matches))) selection.add(item.id);
    for (const [id, refs] of rows) refs.pick.checked = selection.has(id);
    renderSelectionBar();
  }  // Toplu içe aktarma: Ctrl+Shift+V (panoda liste varsa pencere hazır gelir).
  if ((event.ctrlKey || event.metaKey) && event.shiftKey && event.key.toLowerCase() === "v") {
    event.preventDefault();
    void (async () => {
      let text = "";
      try {
        text = await navigator.clipboard.readText();
      } catch {
        text = "";
      }
      openBulk(text);
    })();
  }
});

// ---------------------------------------------------------------------------
// Pano izleme
// ---------------------------------------------------------------------------

/**
 * Pano izleme: kullanıcı bir bağlantı kopyaladığında adres alanını doldurur.
 *
 * Gizlilik: varsayılan **kapalı** (ayar açık değilse hiç pano okunmaz).
 * Pano yalnız pencere odaktayken okunur — arka planda çalışan bir uygulamanın
 * kullanıcının kopyaladığı her şeyi görmesi doğru değil.
 */
function startClipboardWatch(enabled: boolean) {
  if (!enabled) return;
  let lastSeen: string | null = null;
  let timer: number | null = null;

  const poll = async () => {
    if (document.hidden) return;
    // Kullanıcı alana yazıyorsa dokunma: sürpriz metin değişimi en kötü deneyim.
    if (document.activeElement === urlInput && urlInput.value.trim()) return;
    let text = "";
    try {
      text = await navigator.clipboard.readText();
    } catch {
      return;
    }
    const picked = pickClipboardLink(text);
    if (!shouldFillLink(picked, lastSeen, urlInput.value)) return;
    lastSeen = picked;
    urlInput.value = picked!;
    urlInput.focus();
    urlInput.select();
  };

  const start = () => {
    if (timer !== null) return;
    timer = window.setInterval(() => void poll(), 1500);
  };
  const stop = () => {
    if (timer === null) return;
    window.clearInterval(timer);
    timer = null;
  };

  window.addEventListener("focus", () => {
    void poll();
    start();
  });
  window.addEventListener("blur", stop);
  if (!document.hidden) start();
}

// ---------------------------------------------------------------------------
// Güncelleme şeridi
// ---------------------------------------------------------------------------

const updateStrip = $<HTMLElement>("#update-strip");
const updateText = $("#update-text");
const updateInstall = $<HTMLButtonElement>("#update-install");
const updateLater = $<HTMLButtonElement>("#update-later");

/** Şeritte sunulan sürüm; "Sonra" bunu hatırlar. */
let offeredVersion: string | null = null;

/** Şeridi göster; hata durumunda kırmızı ton uygular. */
function showUpdateStrip(message: string, tone: "info" | "error" = "info") {
  updateText.textContent = message;
  updateStrip.classList.toggle("error", tone === "error");
  updateStrip.hidden = false;
}

function hideUpdateStrip() {
  updateStrip.hidden = true;
  updateStrip.classList.remove("error");
}

/** Şeridin düğmelerini tek yerden ayarla. */
function setStripButtons(install: string | null, later: boolean) {
  updateInstall.hidden = install === null;
  if (install !== null) updateInstall.textContent = install;
  updateLater.hidden = !later;
}

const updateHooks: UpdaterHooks = {
  onAvailable(version) {
    offeredVersion = version;
    setStripButtons(t("Güncelle"), true);
    showUpdateStrip(tt`Hydra DL ${version} hazır`);
  },
  onProgress(value) {
    setStripButtons(null, false);
    if (value === null) {
      showUpdateStrip(t("İndiriliyor…"));
      return;
    }
    const percentText = `${value}%`;
    showUpdateStrip(tt`İndiriliyor… ${percentText}`);
  },
  onInstalling() {
    setStripButtons(null, false);
    showUpdateStrip(t("Kuruluyor, uygulama yeniden açılacak"));
  },
  onError(message) {
    setStripButtons(t("Yeniden dene"), true);
    showUpdateStrip(t(message), "error");
  },
  onFailedBefore(pendingVersion) {
    // Yarım kalmış kurulumun sürümü "sunulan" sayılsın: "Sonra"ya basılırsa
    // `skipVersion` bunu hatırlar ve aynı oturumdaki 3 sn'lik kontrol şeridi
    // yeniden açmaz.
    offeredVersion = pendingVersion;
    setStripButtons(t("Yeniden dene"), true);
    showUpdateStrip(t("Güncelleme tamamlanmadı — yeniden dene"), "error");
  },
};

updateInstall.addEventListener("click", () => void installUpdate());
updateLater.addEventListener("click", () => {
  if (offeredVersion) skipVersion(offeredVersion);
  hideUpdateStrip();
});

// ---------------------------------------------------------------------------
// Baslat
// ---------------------------------------------------------------------------

async function bootstrap() {
  await Promise.all([    onDownloads((items) => {
      downloads = items;
      render();
    }),
    onNotice((notice) => toast(notice.message, notice.level)),
    onYtdlpInstall(renderInstallProgress),
  ]);

  try {
    downloads = await api.list();
    render();
  } catch (err) {
    toast(tt`Liste alınamadı: ${String(err)}`, "error");
  }
  await loadInfo();
  // Dil ayarını uygula ve statik HTML metinlerini çevir.
  try {
    settings = await api.getSettings();
  } catch {
    // Ayar okunamazsa varsayılan dil (Türkçe) ile devam et.
  }
  applyLanguage(settings?.language ?? "tr");
  // Açılışta sessiz güncelleme kontrolü (ayar açıksa) + yarım kalan kurulum.
  if (settings?.updateCheck !== false) {
    // Arayüz geri çağrısı içinde bir hata fırlarsa bu, yakalanmamış bir
    // promise reddine dönüşmesin (harness/CI konsolu temiz kalsın).
    setTimeout(
      () => void checkForUpdate(updateHooks).catch(() => {}),
      STARTUP_CHECK_DELAY_MS,
    );
  }
  reportPendingFailure(updateHooks);
  startClipboardWatch(settings?.clipboardWatch === true);
  urlInput.focus();

  if ("isTauri" in window) {
    addHint.textContent =
      "İpucu: tarayıcı eklentisiyle bağlantıları tek tıkla buraya gönder. Ctrl+L adres çubuğu, Ctrl+, ayarlar.";
  }
}

void bootstrap();
