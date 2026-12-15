/* Ayarlar çekmecesi: form, dil, yt-dlp kurulum/güncelleme, yedekleme.
   `main.ts`'ten ayrıldı; davranış aynı. Dış durum (settings/info) bağlamla gelir. */
import { open, save } from "@tauri-apps/plugin-dialog";
import {
  api,
  type AppInfo,
  type InstallProgress,
  type Settings,
  type YtdlpUpdateCheck,
} from "../api";
import { normalizeLanguage, t, tt } from "../i18n";
import {
  clearSkippedVersion,
  getLastCheck,
  getSkippedVersion,
  manualCheckForUpdate,
} from "../updater";
import { $ } from "./dom";
import { formatBytes, formatUptime } from "./format";
import { closeModal, openModal } from "./modal";
import { toast } from "./toast";
import { updateHooks } from "./updatestrip";
import { refreshProbePanelTexts } from "./inspect";
import { refreshOpenDetailTexts } from "./detail";

export interface SettingsDeps {
  getSettings(): Settings | null;
  setSettings(s: Settings): void;
  getInfo(): AppInfo | null;
  setInfo(i: AppInfo): void;
  loadInfo(): Promise<void>;
  updateCapture(info: AppInfo | null): void;
  applyLanguage(language: string): void;
  setFooterInfo(text: string): void;
  /** Pano izleme tercihi kayıt/içe aktarma sonrası anında uygulanır (G10). */
  applyClipboardWatch?(enabled: boolean): void;
}

let deps: SettingsDeps | null = null;

const overlay = $("#overlay");
const drawer = $<HTMLElement>("#settings-drawer");

const setDir = $<HTMLInputElement>("#set-dir");
const setConcurrent = $<HTMLInputElement>("#set-concurrent");
const setConnections = $<HTMLInputElement>("#set-connections");
const setSpeed = $<HTMLInputElement>("#set-speed");
const setAutoResume = $<HTMLInputElement>("#set-autoresume");
const setNotify = $<HTMLInputElement>("#set-notify");
const setUpdateCheck = $<HTMLInputElement>("#set-update-check");
const checkUpdateNowBtn = $<HTMLButtonElement>("#check-update-now");
const updateCheckStatus = $("#update-check-status");
const skippedRow = $<HTMLElement>("#skipped-row");
const skippedVersionText = $("#skipped-version");
const showSkippedBtn = $<HTMLButtonElement>("#show-skipped");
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
const webTokenWarning = $("#web-token-warning");
const webTokenGenerated = $("#web-token-generated");
const webStatusSummary = $("#web-status-summary");

/** Token yalnız `[A-Za-z0-9]` saklanabildiği için boşluk/işaretler de boş sayılır. */
function effectiveWebToken(): string {
  return setWebToken.value.trim().replace(/[^A-Za-z0-9]/g, "");
}

/** G5: güvenli eşleştirme anahtarı (16 bayt rastgele → 32 hex karakter;
 *  arka uç `store::generate_web_token` ile aynı biçimde). */
function generateWebToken(): string {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

/** H4 + G5: web açık + (etkili) token boşsa kırmızı uyarı; ayrıca erişim
 *  kapsamı ve TLS durumu web bölümünde tek satırda görünür. */
function refreshWebTokenWarning() {
  const effectiveToken = effectiveWebToken();
  const show = setWeb.checked && effectiveToken.length === 0;
  webTokenWarning.hidden = !show;
  if (show) {
    webTokenWarning.textContent = t(
      "Uyarı: Web arayüzü açık ve erişim token'ı boş — aynı ağdaki herkes indirmeleri yönetebilir. Token belirle.",
    );
  }
  webStatusSummary.textContent = `${t("Erişim durumu")}: ${
    setWeb.checked ? t("LAN açık") : t("LAN kapalı")
  } · ${effectiveToken.length > 0 ? t("token belirli") : t("token yok")} · ${
    setWebTls.checked ? t("HTTPS açık") : t("HTTPS kapalı (http)")
  }`;
}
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
const languageSelect = $<HTMLSelectElement>("#set-language");

/** U5: kullanıcının düzenlediği alanlar geç gelen async yanıtla ezilmez. */
const dirtyFields = new Set<HTMLElement>();
function markDirty(el: HTMLElement) {
  dirtyFields.add(el);
}
const formFields: HTMLElement[] = [
  setDir, languageSelect, setConcurrent, setConnections, setSpeed, setAutoResume,
  setNotify, setUpdateCheck, setClipboardWatch, setScheduleStart, setScheduleEnd,
  setProxy, setCapture, setCapturePort, captureUrl, setAsk, setHunter, setWeb,
  setWebPort, setWebToken, setWebTls, setTorrent, webUrl, setYtdlp,
];

/** Dil uygula + açık panellerin dinamik metinlerini tazele (U11). */
function applyLanguageAndRefresh(language: string) {
  deps?.applyLanguage(language);
  refreshYtdlpStatusText();
  refreshUpdateCheckUi();
  refreshWebTokenWarning();
  refreshProbePanelTexts();
  refreshOpenDetailTexts();
}

function formatCheckWhen(at: number): string {
  const date = new Date(at);
  const pad = (n: number) => String(n).padStart(2, "0");
  const time = `${pad(date.getHours())}:${pad(date.getMinutes())}`;
  const now = new Date();
  const sameDay =
    date.getFullYear() === now.getFullYear() &&
    date.getMonth() === now.getMonth() &&
    date.getDate() === now.getDate();
  return sameDay
    ? `${t("bugün")} ${time}`
    : `${pad(date.getDate())}.${pad(date.getMonth() + 1)}.${date.getFullYear()} ${time}`;
}

/** Son kontrol kaydı + atlanan sürüm satırını ayarlar ekranında tazeler. */
function refreshUpdateCheckUi() {
  const record = getLastCheck();
  if (!record) {
    updateCheckStatus.textContent = t("Henüz güncelleme kontrol edilmedi");
    updateCheckStatus.className = "hint";
  } else {
    const when = formatCheckWhen(record.at);
    const manualNote = record.manual ? ` (${t("manuel denetim")})` : "";
    if (record.outcome === "error") {
      updateCheckStatus.textContent = tt`Son kontrol: ${when} — hata: ${record.error ?? t("bilinmeyen hata")}` + manualNote;
      updateCheckStatus.className = "hint warn";
    } else if (record.outcome === "available") {
      updateCheckStatus.textContent = tt`Son kontrol: ${when} — yeni sürüm var: ${record.version ?? ""}` + manualNote;
      updateCheckStatus.className = "hint warn";
    } else if (record.outcome === "skipped") {
      updateCheckStatus.textContent = tt`Son kontrol: ${when} — yeni sürüm atlandı: ${record.version ?? ""}` + manualNote;
      updateCheckStatus.className = "hint";
    } else {
      updateCheckStatus.textContent = tt`Son kontrol: ${when} — yeni sürüm yok` + manualNote;
      updateCheckStatus.className = "hint ok";
    }
  }

  const skipped = getSkippedVersion();
  skippedRow.hidden = !skipped;
  if (skipped) skippedVersionText.textContent = tt`Atlanan sürüm: ${skipped}`;
}

function bindSettingsForm(
  source: Settings,
  appInfo: AppInfo | null,
  opts?: { preserveDirty?: boolean },
) {
  const preserve = opts?.preserveDirty === true;
  const keep = (el: HTMLElement) => preserve && dirtyFields.has(el);
  if (!keep(setDir)) setDir.value = source.downloadDir;
  if (!keep(languageSelect)) languageSelect.value = normalizeLanguage(source.language);
  if (!keep(setConcurrent)) setConcurrent.value = String(source.maxConcurrent);
  if (!keep(setConnections)) setConnections.value = String(source.connections);
  if (!keep(setSpeed)) setSpeed.value = String(source.speedLimitKbps);
  if (!keep(setAutoResume)) setAutoResume.checked = source.autoResume;
  if (!keep(setNotify)) setNotify.checked = source.notifyOnFinish;
  if (!keep(setUpdateCheck)) setUpdateCheck.checked = source.updateCheck !== false;
  if (!keep(setClipboardWatch)) setClipboardWatch.checked = Boolean(source.clipboardWatch);
  if (!keep(setScheduleStart)) setScheduleStart.value = source.scheduleStart ?? "";
  if (!keep(setScheduleEnd)) setScheduleEnd.value = source.scheduleEnd ?? "";
  if (!keep(setProxy)) setProxy.value = source.proxyUrl ?? "";
  if (!keep(setCapture)) setCapture.checked = source.captureEnabled;
  if (!keep(setCapturePort)) setCapturePort.value = String(source.capturePort);
  if (!keep(captureUrl) && !keep(setCapturePort) && !keep(setCapture)) {
    captureUrl.value =
      appInfo?.capture.url ?? `http://127.0.0.1:${source.capturePort}`;
  }
  if (!keep(setAsk)) setAsk.checked = source.askOnDownload;
  if (!keep(setHunter)) setHunter.checked = source.hunterEnabled;
  if (!keep(setWeb)) setWeb.checked = source.webEnabled;
  if (!keep(setWebPort)) setWebPort.value = String(source.webPort);
  if (!keep(setWebToken)) setWebToken.value = source.webToken;
  if (!keep(setWebTls)) setWebTls.checked = source.webTls;
  // G5 ipucu yalnız bu oturumda otomatik üretimde görünür; kayıtlı
  // ayarları bağlarken (yeniden açılışta) gizli başlar.
  webTokenGenerated.hidden = true;
  refreshWebTokenWarning();
  if (!keep(setTorrent)) setTorrent.checked = source.torrentEnabled;
  const web = appInfo?.web;
  const scheme = source.webTls ? "https" : "http";
  if (!keep(webUrl) && !keep(setWebPort) && !keep(setWebTls)) {
    webUrl.value = web?.url ?? `${scheme}://127.0.0.1:${source.webPort}`;
  }
  if (appInfo?.webQr) {
    webQr.src = appInfo.webQr;
    qrRow.hidden = false;
  } else {
    qrRow.hidden = true;
  }
  if (!keep(setYtdlp)) setYtdlp.value = source.ytdlpPath;
  const availability = appInfo?.ytdlp;
  ytdlpStatus.textContent = availability?.available
    ? availability.version
      ? tt`Bulundu: ${availability.path ?? ""} (v${availability.version})`
      : tt`Bulundu: ${availability.path ?? ""}`
    : t("yt-dlp bulunamadı — video indirmeleri için gerekli.");
  ytdlpStatus.className = `hint ${availability?.available ? "ok" : "warn"}`;
  aboutInfo.textContent = appInfo
    ? tt`Sürüm ${appInfo.version} · çalışma süresi ${formatUptime(appInfo.uptimeSecs)}`
    : "";
  stateInfo.textContent = appInfo ? tt`Durum dosyası: ${appInfo.statePath}` : "";
  refreshUpdateCheckUi();
}

export async function openSettings(opener?: HTMLElement | null) {
  if (!deps) return;
  // Çekmece **hemen** açılır; alanlar veri gelince dolar. Böylece yavaş bir
  // arka uç çağrısı (ör. yt-dlp sürüm kontrolü) arayüzü kilitlemez.
  dirtyFields.clear();
  const settings = deps.getSettings();
  const info = deps.getInfo();
  const hadData = Boolean(settings && info);
  if (hadData) {
    bindSettingsForm(settings!, info!);
    deps.updateCapture(info!);
  }
  overlay.hidden = false;
  drawer.hidden = false;
  // Modal deseni: role/aria-modal/odak tuzağı/inert + kapanışta odak dönüşü.
  openModal(
    drawer,
    opener ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null),
  );
  requestAnimationFrame(() => drawer.classList.add("open"));

  saveSettingsBtn.disabled = true;
  try {
    const [loaded, loadedInfo] = await Promise.all([api.getSettings(), api.appInfo()]);
    deps.setSettings(loaded);
    deps.setInfo(loadedInfo);
    bindSettingsForm(loaded, loadedInfo, { preserveDirty: true });
    deps.updateCapture(loadedInfo);
    deps.setFooterInfo(`Hydra DL v${loadedInfo.version} · ${loadedInfo.downloadDir}`);
  } catch (err) {
    toast(String(err), "error");
    if (!hadData) closeSettings();
  } finally {
    saveSettingsBtn.disabled = false;
  }
}

export function closeSettings() {
  closeModal(drawer);
  drawer.classList.remove("open");
  overlay.hidden = true;
  setTimeout(() => {
    drawer.hidden = true;
  }, 220);
}

function clampNumber(raw: string, min: number, max: number, fallback: number): number {
  const value = Number.parseInt(raw, 10);
  if (!Number.isFinite(value)) return fallback;
  return Math.min(max, Math.max(min, value));
}

async function saveSettings() {
  if (!deps) return;
  const settings = deps.getSettings();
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
    const saved = await api.saveSettings(next);
    deps.setSettings(saved);
    deps.applyClipboardWatch?.(Boolean(saved.clipboardWatch));
    // Dil değiştiyse arayüzü hemen uygula (yeniden başlatma gerekmesin).
    applyLanguageAndRefresh(saved.language);
    await deps.loadInfo();
    dirtyFields.clear();
    bindSettingsForm(saved, deps.getInfo());
    toast(t("Ayarlar kaydedildi"), "success");
    closeSettings();
  } catch (err) {
    toast(String(err), "error");
  }
}

/** Dinamik yt-dlp durum metnini aktif dilde yeniden yazar. */
export function refreshYtdlpStatusText() {
  const availability = deps?.getInfo()?.ytdlp;
  if (!availability) return;
  ytdlpStatus.textContent = availability.available
    ? availability.version
      ? tt`Bulundu: ${availability.path ?? ""} (v${availability.version})`
      : tt`Bulundu: ${availability.path ?? ""}`
    : t("yt-dlp bulunamadı — video indirmeleri için gerekli.");
  ytdlpStatus.className = `hint ${availability.available ? "ok" : "warn"}`;
}

export function renderInstallProgress(progress: InstallProgress) {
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
  return t(SETTING_LABELS[key] ?? key);
}

function setBackupStatus(message: string, tone: "" | "ok" | "warn" = "") {
  backupStatus.textContent = message;
  backupStatus.className = `hint ${tone}`.trim();
}

/** Olay dinleyicilerini bir kez kurar (main.ts bir kez çağırır). */
export function initSettings(d: SettingsDeps) {
  deps = d;

  // U5: alan bazlı kirli takibi — geç gelen yanıt yalnız temiz alanları doldurur.
  for (const field of formFields) {
    field.addEventListener("input", () => markDirty(field));
    field.addEventListener("change", () => markDirty(field));
  }

  // Seçim anında uygula (anında geri bildirim); kalıcı olması için Kaydet gerekir.
  languageSelect.addEventListener("change", () => applyLanguageAndRefresh(languageSelect.value));

  checkUpdateNowBtn.addEventListener("click", async () => {
    checkUpdateNowBtn.disabled = true;
    updateCheckStatus.textContent = t("Kontrol ediliyor…");
    updateCheckStatus.className = "hint";
    try {
      // Otomatik kontrol (`updateCheck=false`) kapalıyken de çalışır:
      // kullanıcı açıkça bastı. Sonuç şeride (varsa) + durum metnine gider.
      const result = await manualCheckForUpdate(updateHooks);
      refreshUpdateCheckUi();
      if (result.outcome === "error") {
        toast(tt`Güncelleme kontrolü başarısız: ${result.error ?? t("bilinmeyen hata")}`, "error");
      } else if (result.outcome === "none") {
        toast(t("Yeni sürüm yok — güncel"), "success");
      } else if (result.outcome === "skipped") {
        toast(tt`Sürüm atlandı: ${result.version ?? ""}`, "info");
      }
      // "available": şerit zaten gösterildi (updateHooks.onAvailable).
    } catch (err) {
      toast(String(err), "error");
      refreshUpdateCheckUi();
    } finally {
      checkUpdateNowBtn.disabled = false;
    }
  });

  showSkippedBtn.addEventListener("click", () => {
    clearSkippedVersion();
    refreshUpdateCheckUi();
    toast(t("Atlanan sürüm gösterilecek — bir sonraki kontrolde şerit çıkar"), "info");
  });

  $("#settings-btn").addEventListener("click", (event) =>
    void openSettings(event.currentTarget as HTMLElement),
  );
  $("#capture-pill").addEventListener("click", (event) =>
    void openSettings(event.currentTarget as HTMLElement),
  );
  $("#settings-close").addEventListener("click", closeSettings);
  $("#cancel-settings").addEventListener("click", closeSettings);
  overlay.addEventListener("click", closeSettings);
  saveSettingsBtn.addEventListener("click", () => void saveSettings());

  setWeb.addEventListener("change", () => {
    // G5: yalnız kapalı→açık geçişinde (bu olay yalnız kullanıcı
    // tıklamasında ateşlenir; programatik atama ateşlemez) ve token
    // fiilen boşsa güvenli anahtar üretilir, alanda seçili gösterilir.
    // Sunucu zaten açıkken token boş bırakılmışsa üretim yapılmaz —
    // koşullu uyarı kalır. Arka uç aynı kuralı `PUT /settings`'de uygular.
    if (setWeb.checked && effectiveWebToken().length === 0) {
      setWebToken.value = generateWebToken();
      markDirty(setWebToken);
      webTokenGenerated.textContent = t(
        "LAN ilk açılışında güvenli erişim token'ı üretildi — kopyalamak için alanı seçip kopyala. Bu token telefondan erişirken gerekir.",
      );
      webTokenGenerated.hidden = false;
      setWebToken.select();
    }
    refreshWebTokenWarning();
  });
  setWebTls.addEventListener("change", refreshWebTokenWarning);
  setWebToken.addEventListener("input", refreshWebTokenWarning);

  $("#gen-token").addEventListener("click", () => {
    setWebToken.value = generateWebToken();
    markDirty(setWebToken);
    refreshWebTokenWarning();
  });

  $("#copy-web").addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(webUrl.value);
      toast(t("Web adresi kopyalandı"), "success");
    } catch {
      webUrl.select();
      toast(t("Kopyalanamadı — elle seçip Ctrl+C kullan"), "info");
    }
  });

  installYtdlpBtn.addEventListener("click", async () => {
    if (!deps) return;
    installYtdlpBtn.disabled = true;
    ytdlpInstallStatus.textContent = t("Başlatılıyor…");
    ytdlpInstallStatus.className = "hint";
    try {
      const status = await api.installYtdlp();
      if (status.available) {
        toast(t("yt-dlp kuruldu"), "success");
        await deps.loadInfo();
        const s = deps.getSettings();
        if (s) bindSettingsForm(s, deps.getInfo(), { preserveDirty: true });
      }
    } catch (err) {
      ytdlpInstallStatus.textContent = String(err);
      ytdlpInstallStatus.className = "hint warn";
      toast(String(err), "error");
    } finally {
      installYtdlpBtn.disabled = false;
    }
  });

  checkYtdlpBtn.addEventListener("click", async () => {
    checkYtdlpBtn.disabled = true;
    updateYtdlpBtn.disabled = true;
    ytdlpUpdateStatus.textContent = t("Kontrol ediliyor…");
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
    if (!deps || !pendingUpdate) return;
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
        await deps.loadInfo();
        const s = deps.getSettings();
        if (s) bindSettingsForm(s, deps.getInfo(), { preserveDirty: true });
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
      toast(t("Test bildirimi gönderildi"), "success");
    } catch (err) {
      toast(tt`Bildirim gönderilemedi: ${String(err)}`, "error");
    } finally {
      notifyTestBtn.disabled = false;
    }
  });

  $("#export-settings").addEventListener("click", async () => {
    const button = $<HTMLButtonElement>("#export-settings");
    button.disabled = true;
    try {
      const chosen = await save({
        defaultPath: `hydra-ayarlar-${new Date().toISOString().slice(0, 10)}.json`,
        filters: [{ name: "JSON", extensions: ["json"] }],
        title: t("Ayarları dışa aktar"),
      });
      if (typeof chosen !== "string" || !chosen.trim()) {
        setBackupStatus(t("Vazgeçildi."));
        return;
      }
      const written = await api.exportSettingsTo(chosen, exportTokenBox.checked);
      const withToken = exportTokenBox.checked ? t(" (erişim anahtarı dahil)") : "";
      // G3: yedeğe girmeyen hassas türü kullanıcıya söyle (proxy kimliği
      // token bayrağından bağımsız ayıklanır; i18n-en'de karşılığı var).
      setBackupStatus(
        tt`Aktarıldı${withToken}: ${written}` +
          " · " +
          t("Proxy kimlik bilgileri yedeğe dahil edilmez."),
        "ok",
      );
      toast(t("Ayarlar dışa aktarıldı"), "success");
    } catch (err) {
      setBackupStatus(String(err), "warn");
      toast(String(err), "error");
    } finally {
      button.disabled = false;
    }
  });

  $("#import-settings").addEventListener("click", async () => {
    if (!deps) return;
    const button = $<HTMLButtonElement>("#import-settings");
    button.disabled = true;
    try {
      const chosen = await open({
        multiple: false,
        filters: [{ name: "JSON", extensions: ["json"] }],
        title: t("Ayar dosyası seç"),
      });
      if (typeof chosen !== "string" || !chosen.trim()) {
        setBackupStatus(t("Vazgeçildi."));
        return;
      }
      const report = await api.importSettingsFrom(chosen);
      // Uygulanan ayarları forma yansıt ve bilgi durumunu tazele.
      deps.setSettings(report.settings);
      deps.applyClipboardWatch?.(Boolean(report.settings.clipboardWatch));
      await deps.loadInfo();
      dirtyFields.clear();
      bindSettingsForm(report.settings, deps.getInfo());

      const parts: string[] = [];
      if (report.changed.length > 0) {
        parts.push(tt`${report.changed.length} ayar güncellendi (${report.changed.map(labelOf).join(", ")})`);
      } else {
        parts.push(t("Dosyadaki ayarlar zaten geçerliydi"));
      }
      if (report.warnings.length > 0) parts.push(report.warnings.join(" "));
      setBackupStatus(parts.join(" · "), report.warnings.length > 0 ? "warn" : "ok");
      toast(
        report.changed.length > 0 ? t("Ayarlar içe aktarıldı") : t("Değişiklik yok"),
        report.warnings.length > 0 ? "info" : "success",
      );
    } catch (err) {
      setBackupStatus(String(err), "warn");
      toast(String(err), "error");
    } finally {
      button.disabled = false;
    }
  });

  $("#browse-btn").addEventListener("click", async () => {
    try {
      const chosen = await open({
        directory: true,
        multiple: false,
        defaultPath: setDir.value || undefined,
        title: t("İndirme klasörü seç"),
      });
      if (typeof chosen === "string") {
        setDir.value = chosen;
        markDirty(setDir);
      }
    } catch (err) {
      toast(String(err), "error");
    }
  });

  $("#copy-capture").addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(captureUrl.value);
      toast(t("Adres kopyalandı"), "success");
    } catch {
      captureUrl.select();
      toast(t("Kopyalanamadı — elle seçip Ctrl+C kullan"), "info");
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
}
