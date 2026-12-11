import "./styles.css";
import "./sheet.css";
import {
  api,
  onDownloads,
  onNotice,
  onYtdlpInstall,
  type AppInfo,
  type Download,
  type Settings,
} from "./api";
import { localizeDom, setLanguage, tt } from "./i18n";
import {
  checkForUpdate,
  reportPendingFailure,
  STARTUP_CHECK_DELAY_MS,
} from "./updater";
import { $ } from "./ui/dom";
import { toast } from "./ui/toast";
import { resetRows, scheduleScrollRender, syncRowChecks } from "./ui/list";
import { renderSelectionBar, runBulk } from "./ui/selection";
import { closeDetail, detailIsOpen, openDetail } from "./ui/detail";
import { closeProbe, initInspect, openProbe, probeIsOpen } from "./ui/inspect";
import { bulkIsOpen, closeBulk, initBulk, openBulk } from "./ui/bulk";
import { clearQuery, initToolbar, render, visibleDownloads } from "./ui/toolbar";
import { initAddBar, paintTargetDir, pickTargetDir } from "./ui/addbar";
import { updateCapture } from "./ui/capture";
import { startClipboardWatch } from "./ui/clipboard";
import { updateHooks } from "./ui/updatestrip";
import {
  closeSettings,
  initSettings,
  openSettings,
  refreshYtdlpStatusText,
  renderInstallProgress,
} from "./ui/settings";



const list = $<HTMLUListElement>("#list");
const urlInput = $<HTMLInputElement>("#url-input");
const kindSelect = $<HTMLSelectElement>("#kind-select");
const addBtn = $<HTMLButtonElement>("#add-btn");
const addHint = $("#add-hint");
const optionsBtn = $<HTMLButtonElement>("#options-btn");
const searchInput = $<HTMLInputElement>("#search-input");
const footerInfo = $("#footer-info");
const drawer = $<HTMLElement>("#settings-drawer");
let downloads: Download[] = [];
let settings: Settings | null = null;
let info: AppInfo | null = null;
let probing = false;
/** Ekleme çubuğunda seçilen hedef klasör; boşsa ayarlardaki indirme klasörü. */
let sessionDir: string | null = null;

/** Seçili kayıtlar (toplu işlem için). Kayıt silinirse buradan da düşer. */
const selection = new Set<string>();

const content = document.querySelector<HTMLElement>(".content")!;

/* Satir olusturma/guncelleme ui/rows.ts icinde (davranis ayni). */


initToolbar({
  getDownloads: () => downloads,
  selection,
});


initAddBar({
  getSessionDir: () => sessionDir,
  setSessionDir: (dir) => {
    sessionDir = dir;
  },
  getFallbackDir: () => settings?.downloadDir ?? info?.downloadDir ?? "",
});


initBulk({
  getKind: () => kindSelect.value,
  getSessionDir: () => sessionDir,
  getOpener: () => optionsBtn,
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


const selectbar = $<HTMLElement>("#selectbar");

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

content.addEventListener("scroll", () => scheduleScrollRender(visibleDownloads, selection), { passive: true });
window.addEventListener("resize", () => scheduleScrollRender(visibleDownloads, selection));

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
    if (bulkIsOpen()) {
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
      clearQuery();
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
    for (const item of visibleDownloads()) selection.add(item.id);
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
