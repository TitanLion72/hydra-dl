/* Güncelleme şeridi ("v… hazır · Güncelle / Sonra"). `main.ts`'ten ayrıldı. */
import { installUpdate, skipVersion, type UpdaterHooks } from "../updater";
import { t, tt } from "../i18n";
import { $ } from "./dom";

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

export const updateHooks: UpdaterHooks = {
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
  onCheckError() {
    // Bilinçli olarak boş: açılıştaki sessiz kontrolün hatası şeridi
    // zorla açmaz. Hata son-kontrol kaydında durur; ayarlarda görünür ve
    // manuel denemede kullanıcıya söylenir.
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
