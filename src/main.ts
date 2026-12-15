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
  type YtdlpStatus,
} from "./api";
import { localizeDom, setLanguage, t, tt } from "./i18n";
import {
  checkForUpdate,
  reportPendingFailure,
  STARTUP_CHECK_DELAY_MS,
} from "./updater";
import { $ } from "./ui/dom";
import { toast } from "./ui/toast";
import { scheduleScrollRender, syncRowChecks } from "./ui/list";
import { renderSelectionBar, runBulk } from "./ui/selection";
import { openDetail, refreshDetail } from "./ui/detail";
import { initInspect, openProbe } from "./ui/inspect";
import { initBulk } from "./ui/bulk";
import { initToolbar, render, visibleDownloads } from "./ui/toolbar";
import {
  initAddBar,
  paintTargetDir,
  pickTargetDir,
  resetAddOptionsIfNotKept,
  tryGetAddOptions,
} from "./ui/addbar";
import { updateCapture } from "./ui/capture";
import { setClipboardWatchEnabled } from "./ui/clipboard";
import { updateHooks } from "./ui/updatestrip";
import { initShortcuts } from "./ui/shortcuts";
import {
  initSettings,
  refreshYtdlpStatusText,
  renderInstallProgress,
} from "./ui/settings";



const list = $<HTMLUListElement>("#list");
const urlInput = $<HTMLInputElement>("#url-input");
const kindSelect = $<HTMLSelectElement>("#kind-select");
const addBtn = $<HTMLButtonElement>("#add-btn");
const addHint = $("#add-hint");
const optionsBtn = $<HTMLButtonElement>("#options-btn");
const footerInfo = $("#footer-info");
let downloads: Download[] = [];
let settings: Settings | null = null;
let info: AppInfo | null = null;
/** `appInfo` gelmeden biten yt-dlp sorgusunun sonucu (birleştirilmek üzere). */
let pendingYtdlp: YtdlpStatus | null = null;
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
  getOptions: () => tryGetAddOptions(),
  onAdded: () => resetAddOptionsIfNotKept(),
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
    const opener = target.closest<HTMLElement>(".name") ?? row?.querySelector<HTMLElement>(".name") ?? null;
    if (item) openDetail(item, opener);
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
        if (item) openDetail(item, button);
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

/**
 * yt-dlp sürüm durumunu arkadan tazeler: `appInfo` ucuz (sürümsüz) gelir,
 * sürüm sorgusu saniyeler sürebilir. Sonuç mevcut bilgiye işlenir ve
 * ayarlar ekranındaki durum metni yerinde güncellenir.
 */
async function refreshYtdlpStatus() {
  try {
    const status = await api.ytdlpStatus();
    if (info) {
      info = { ...info, ytdlp: status };
      refreshYtdlpStatusText();
    } else {
      pendingYtdlp = status;
    }
  } catch {
    // Durum göstergesi kozmetik; açılışı bozmadan sessiz geç.
  }
}

async function loadInfo() {
  try {
    const fresh = await api.appInfo();
    // Ucuz bilgi sürümsüz gelir: bilinen sürümü ezme, arkadan tazele.
    if (!fresh.ytdlp.version && info?.ytdlp?.version) {
      fresh.ytdlp = info.ytdlp;
    } else if (!fresh.ytdlp.version && pendingYtdlp?.version) {
      fresh.ytdlp = pendingYtdlp;
    }
    info = fresh;
    updateCapture(info);
    footerInfo.textContent = `Hydra DL v${info.version} · ${info.downloadDir}`;
    if (!fresh.ytdlp.version) void refreshYtdlpStatus();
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
    // Ayarlar ekranı ucuz (sürümsüz) bilgiyi yazar; arkadan gelen sürümü ezme.
    if (!i.ytdlp.version && info?.ytdlp?.version) i = { ...i, ytdlp: info.ytdlp };
    info = i;
  },
  loadInfo: () => loadInfo(),
  updateCapture,
  applyLanguage: (language) => applyLanguage(language),
  setFooterInfo: (text) => {
    footerInfo.textContent = text;
  },
  applyClipboardWatch: (enabled) => setClipboardWatchEnabled(enabled),
});


initShortcuts({
  getDownloads: () => downloads,
  selection,
  probeAndOpen: () => void probeAndOpen(),
});


// Baslat
// ---------------------------------------------------------------------------

async function bootstrap() {
  await Promise.all([    onDownloads((items) => {
      downloads = items;
      render();
      refreshDetail(downloads);
    }),
    onNotice((notice) => toast(notice.message, notice.level)),
    onYtdlpInstall(renderInstallProgress),
  ]);

  // Açılış kritik yolu: liste + ayarlar **paralel**; yt-dlp sürüm sorgusu
  // (ve ucuz kalan appInfo) zinciri bekletmez, arkadan göstergeleri tazeler.
  void loadInfo();
  const [listResult, settingsResult] = await Promise.allSettled([
    api.list(),
    api.getSettings(),
  ]);
  if (listResult.status === "fulfilled") {
    downloads = listResult.value;
    render();
    refreshDetail(downloads);
  } else {
    toast(tt`Liste alınamadı: ${String(listResult.reason)}`, "error");
  }
  if (settingsResult.status === "fulfilled") {
    settings = settingsResult.value;
  }
  // Dil ayarını uygula ve statik HTML metinlerini çevir.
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
  setClipboardWatchEnabled(settings?.clipboardWatch === true);
  urlInput.focus();

  if ("isTauri" in window) {
    addHint.textContent = t(
      "İpucu: tarayıcı eklentisiyle bağlantıları tek tıkla buraya gönder. Ctrl+L adres çubuğu, Ctrl+, ayarlar.",
    );
  }
}

void bootstrap();
