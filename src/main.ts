import "./styles.css";
import "./sheet.css";
import { open } from "@tauri-apps/plugin-dialog";
import {
  api,
  onDownloads,
  onNotice,
  onYtdlpInstall,
  type AppInfo,
  type Download,
  type Settings,
} from "./api";
import { MAX_LINKS, parseLinkList } from "./links";
import { pickClipboardLink, shouldFillLink } from "./clipboard-watch";
import { localizeDom, setLanguage, t, tt } from "./i18n";
import {
  checkForUpdate,
  installUpdate,
  reportPendingFailure,
  skipVersion,
  STARTUP_CHECK_DELAY_MS,
  type UpdaterHooks,
} from "./updater";
import { $ } from "./ui/dom";
import {
  formatBytes,
} from "./ui/format";
import { closeModal, openModal } from "./ui/modal";
import { toast } from "./ui/toast";
import { renderList, resetRows, scheduleScrollRender, syncRowChecks } from "./ui/list";
import { renderSelectionBar, runBulk } from "./ui/selection";
import { closeDetail, detailIsOpen, openDetail } from "./ui/detail";
import { closeProbe, initInspect, openProbe, probeIsOpen, syncProbeDir } from "./ui/inspect";
import {
  closeSettings,
  initSettings,
  openSettings,
  refreshYtdlpStatusText,
  renderInstallProgress,
} from "./ui/settings";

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
let downloads: Download[] = [];
let filter: Filter = "all";
let query = "";
let sort: Sort = readSort();
let settings: Settings | null = null;
let info: AppInfo | null = null;
let adding = false;
let probing = false;
/** Ekleme çubuğunda seçilen hedef klasör; boşsa ayarlardaki indirme klasörü. */
let sessionDir: string | null = null;

/** Seçili kayıtlar (toplu işlem için). Kayıt silinirse buradan da düşer. */
const selection = new Set<string>();

const content = document.querySelector<HTMLElement>(".content")!;

/* Satir olusturma/guncelleme ui/rows.ts icinde (davranis ayni). */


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

const selectbar = $<HTMLElement>("#selectbar");

function render() {
  const visible = sortDownloads(downloads.filter(matches));
  renderList(visible, selection);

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
      syncProbeDir(sessionDir);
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
  syncProbeDir(settings?.downloadDir ?? info?.downloadDir ?? "");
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

initInspect({
  getSessionDir: () => sessionDir,
  getFallbackDir: () => settings?.downloadDir ?? info?.downloadDir ?? "",
  clearUrl: () => {
    urlInput.value = "";
  },
  pickDir: () => pickTargetDir(),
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
      renderSelectionBar(() => downloads, selection);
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


selectbar.addEventListener("click", (event) => {
  const button = (event.target as HTMLElement).closest<HTMLButtonElement>("button[data-bulk]");
  if (!button) return;
  const action = button.dataset.bulk;
  if (action === "clear") {
    selection.clear();
    syncRowChecks(selection);
    renderSelectionBar(() => downloads, selection);
    return;
  }
  if (action === "pause" || action === "resume" || action === "cancel" || action === "remove") {
    void runBulk(action, () => downloads, selection);
  }
});

content.addEventListener("scroll", () => scheduleScrollRender(() => sortDownloads(downloads.filter(matches)), selection), { passive: true });
window.addEventListener("resize", () => scheduleScrollRender(() => sortDownloads(downloads.filter(matches)), selection));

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

initSettings({
  getSettings: () => settings,
  setSettings: (s) => {
    settings = s;
  },
  getInfo: () => info,
  setInfo: (i) => {
    info = i;
  },
  loadInfo: () => loadInfo(),
  updateCapture,
  applyLanguage: (language) => applyLanguage(language),
  setFooterInfo: (text) => {
    footerInfo.textContent = text;
  },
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
    if (probeIsOpen()) {
      closeProbe();
      return;
    }
    if (detailIsOpen()) {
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
    syncRowChecks(selection);
    renderSelectionBar(() => downloads, selection);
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
