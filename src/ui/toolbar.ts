/* Araç çubuğu: filtreler, arama, sıralama ve liste başlığı/boş durum.
   `main.ts`'ten ayrıldı; davranış aynı. Kayıt listesi ve seçim bağlamla gelir. */
import { api, type Download } from "../api";
import { t, tt } from "../i18n";
import { $ } from "./dom";
import { formatBytes } from "./format";
import { renderList, resetRows } from "./list";
import { toast } from "./toast";

export type Filter = "all" | "active" | "queued" | "done" | "failed";
export type KindFilter = "all" | "torrent" | "media" | "file";
export type Sort = "new" | "old" | "name" | "size" | "status";

const SORT_KEY = "hydra.sort";
const SORT_OPTIONS: Sort[] = ["new", "old", "name", "size", "status"];

export interface ToolbarDeps {
  getDownloads(): Download[];
  selection: ReadonlySet<string>;
}

let deps: ToolbarDeps | null = null;
let filter: Filter = "all";
let kindFilter: KindFilter = "all";
let query = "";
let sort: Sort = readSort();

const empty = $("#empty");
const throughput = $("#throughput");
const filters = $("#filters");
const searchInput = $<HTMLInputElement>("#search-input");
const sortSelect = $<HTMLSelectElement>("#sort-select");
const kindFilterSelect = document.querySelector<HTMLSelectElement>("#kind-filter");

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

function kindMatches(item: Download): boolean {
  switch (kindFilter) {
    case "torrent":
      return item.kind === "torrent";
    case "media":
      return item.kind === "media" || item.kind === "hls" || item.kind === "dash";
    case "file":
      return item.kind === "http";
    default:
      return true;
  }
}

function matches(item: Download): boolean {
  if (!queryMatches(item)) return false;
  if (!kindMatches(item)) return false;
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

/** Sıralama tercihi; eşitlikte eski kayıt üstte kalsın diye createdAt ikinci anahtar. */
export function sortDownloads(items: Download[]): Download[] {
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

/**
 * Görünür liste önbelleği: kaydırma yolu `visibleDownloads`'u her karede
 * çağırır; kaynak liste başvurusu ve filtre ölçütleri aynıysa önceki
 * filtre+sıralama sonucu aynen döner (yeni dizi üretilmez, alt katman
 * bunu layout önbelleği anahtarı olarak kullanır). Veri olayında kaynak
 * dizi başvurusu değişir, ölçüt değişiminde anahtar ıskalar.
 */
interface VisibleCache {
  source: Download[];
  filter: Filter;
  kindFilter: KindFilter;
  query: string;
  sort: Sort;
  result: Download[];
}

let visibleCache: VisibleCache | null = null;

/** Mevcut filtre/arama/sıralamaya göre görünen kayıtlar. */
export function visibleDownloads(): Download[] {
  if (!deps) return [];
  const source = deps.getDownloads();
  if (
    visibleCache &&
    visibleCache.source === source &&
    visibleCache.filter === filter &&
    visibleCache.kindFilter === kindFilter &&
    visibleCache.query === query &&
    visibleCache.sort === sort
  ) {
    return visibleCache.result;
  }
  const result = sortDownloads(source.filter(matches));
  visibleCache = { source, filter, kindFilter, query, sort, result };
  return result;
}

/** Arama metnini temizler (Esc ile arama temizleme). */
export function clearQuery() {
  query = "";
}

export function render() {
  if (!deps) return;
  const downloads = deps.getDownloads();
  const visible = visibleDownloads();
  renderList(visible, deps.selection);

  empty.hidden = visible.length > 0;
  if (visible.length === 0 && downloads.length > 0) {
    if (normalizeQuery(query).length > 0) {
      empty.querySelector("h2")!.textContent = t("Aramanla eşleşen kayıt yok");
      const p = empty.querySelector("p")!;
      p.textContent = tt`"${query.trim()}" için sonuç bulunamadı. Aramayı temizleyip başka bir şey deneyebilirsin.`;
    } else {
      empty.querySelector("h2")!.textContent = t("Bu filtrede kayıt yok");
      empty.querySelector("p")!.textContent = t(
        "Başka bir sekmeye geçebilir ya da yeni bir bağlantı ekleyebilirsin.",
      );
    }
  } else {
    empty.querySelector("h2")!.textContent = t("Henüz indirme yok");
    empty.querySelector("p")!.innerHTML = t(
      "Bir bağlantı yapıştırıp <b>Ekle</b>'ye bas. Hydra dosyayı parçalara bölüp paralel çeker; kapatıp açsan bile kaldığı yerden devam eder.",
    );
  }

  updateCounts();
  updateThroughput();
  updateTitle();
}

function updateCounts() {
  if (!deps) return;
  // Sayımlar arama + tür filtresini dikkate alır: ikisi de açıkken daralır.
  const scoped = deps.getDownloads().filter((d) => queryMatches(d) && kindMatches(d));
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
  if (!deps) return;
  const downloads = deps.getDownloads();
  const active = downloads.filter((d) => d.status === "downloading");
  const speed = active.reduce((sum, d) => sum + d.speedBps, 0);
  throughput.textContent =
    active.length > 0
      ? tt`${active.length} aktif · ${formatBytes(speed)}/s`
      : downloads.length > 0
        ? t("boşta")
        : "";
}

function updateTitle() {
  if (!deps) return;
  const active = deps.getDownloads().filter((d) => d.status === "downloading").length;
  document.title = active > 0 ? tt`Hydra DL — ${active} indirme` : "Hydra DL";
}

/** Olay dinleyicilerini bir kez kurar (main.ts bir kez çağırır). */
export function initToolbar(d: ToolbarDeps) {
  deps = d;

  filters.addEventListener("click", (event) => {
    const button = (event.target as HTMLElement).closest<HTMLButtonElement>("button[data-filter]");
    if (!button) return;
    filter = button.dataset.filter as Filter;
    for (const chip of filters.querySelectorAll<HTMLButtonElement>("button")) {
      const active = chip === button;
      chip.classList.toggle("active", active);
      chip.setAttribute("aria-pressed", active ? "true" : "false");
    }
    resetRows();
    render();
  });

  kindFilterSelect?.addEventListener("change", () => {
    kindFilter = kindFilterSelect.value as KindFilter;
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
      toast(t("Biten kayıtlar temizlendi"), "info");
    } catch (err) {
      toast(String(err), "error");
    }
  });
}
