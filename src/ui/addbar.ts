/* Ekleme çubuğu: URL ekleme, Seçenekler menüsü ve klasör seçimi.
   `main.ts`'ten ayrıldı; davranış aynı. Oturum klasörü bağlamla gelir. */
import { open } from "@tauri-apps/plugin-dialog";
import { api } from "../api";
import { parseLinkList } from "../links";
import { t } from "../i18n";
import { $ } from "./dom";
import { openBulk } from "./bulk";
import { syncProbeDir } from "./inspect";
import { toast } from "./toast";

export interface AddBarDeps {
  getSessionDir(): string | null;
  setSessionDir(dir: string | null): void;
  getFallbackDir(): string;
}

let deps: AddBarDeps | null = null;
let adding = false;

const urlInput = $<HTMLInputElement>("#url-input");
const kindSelect = $<HTMLSelectElement>("#kind-select");
const addForm = $<HTMLFormElement>("#add-form");
const addBtn = $<HTMLButtonElement>("#add-btn");
const targetDirBtn = $<HTMLButtonElement>("#target-dir-btn");
const targetDirLabel = $<HTMLInputElement>("#target-dir-label");
const optionsBtn = $<HTMLButtonElement>("#options-btn");
const optionsPop = $<HTMLElement>("#options-pop");
const optionsLabel = $("#options-label");
const targetDirReset = $<HTMLButtonElement>("#target-dir-reset");

/** Seçilen klasörü gösterir; seçim yoksa varsayılan indirme klasörü yazılır. */
export function paintTargetDir() {
  const sessionDir = deps?.getSessionDir() ?? null;
  const fallback = deps?.getFallbackDir() ?? "";
  const shown = sessionDir ?? fallback;
  // Alan artık gerçek bir değer gösterir (salt-okunur): yalan söylemez.
  targetDirLabel.value = shown;
  targetDirLabel.title = shown || t("Varsayılan indirme klasörü");
  // Seçenekler düğmesi, varsayılandan farklı bir klasör seçiliyse bunu belli eder.
  const custom = Boolean(sessionDir) && sessionDir !== fallback;
  optionsLabel.textContent = custom
    ? (sessionDir!.split(/[\\/]/).filter(Boolean).pop() || t("Seçenekler"))
    : t("Seçenekler");
  optionsBtn.classList.toggle("has-value", custom);
  targetDirReset.hidden = !custom;
}

/**
 * Klasör seçtirir; iptal edilirse (`open()` null) mevcut seçim **korunur**.
 * Seçim yapıldıysa `true` döner.
 */
export async function pickTargetDir(): Promise<boolean> {
  if (!deps) return false;
  try {
    const picked = await open({
      directory: true,
      multiple: false,
      title: t("İndirme klasörü seç"),
    });
    if (typeof picked === "string" && picked.trim()) {
      deps.setSessionDir(picked);
      paintTargetDir();
      // İnceleme paneli açıksa alanı anında tazele (alan yalan söylemesin).
      syncProbeDir(picked);
      return true;
    }
  } catch {
    toast("Klasör seçilemedi", "error");
  }
  return false;
}

/**
 * Girdi açıkça torrent biçiminde mi (`magnet:` ya da `.torrent`)?
 * Saf yardımcı: bilinmeyen/şüpheli girdide `false` döner, çağıran mevcut
 * doğrudan ekleme davranışını korur.
 */
export function isTorrentSource(value: string): boolean {
  const v = value.trim().toLowerCase();
  return v.startsWith("magnet:") || /\.torrent($|[?#])/.test(v);
}

function setOptionsOpen(open: boolean) {
  optionsPop.hidden = !open;
  optionsBtn.setAttribute("aria-expanded", open ? "true" : "false");
}

async function addFromForm() {
  if (!deps) return;
  const url = urlInput.value.trim();
  if (!url || adding) return;
  adding = true;
  addBtn.disabled = true;
  addBtn.classList.add("busy");
  const kind = kindSelect.value;
  try {
    // Torrent'te doğrudan Ekle, tüm torrent'i sessizce indirmesin: girdi
    // açıkça torrent ise İncele paneline yönlendir (dosya seçimi orada).
    // `probe-btn` tıklaması `main.ts`'teki `probeAndOpen` yoludur; tür ve
    // klasör seçimi tek yerden geçsin diye aynı yol kullanılır.
    if (isTorrentSource(url)) {
      document.querySelector<HTMLButtonElement>("#probe-btn")?.click();
      return;
    }
    const media = kind === "file" ? false : kind === "media" ? true : undefined;
    // Kisa yoldan ekleme: kullanici format secmezse en iyi kaliteyle iner.
    // Panel istenirse "Seçenekler" düğmesi probe akışını açar.
    await api.add({
      url,
      ...(media === undefined ? {} : { media }),
      dir: deps.getSessionDir() ?? undefined,
    });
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

/** Olay dinleyicilerini bir kez kurar (main.ts bir kez çağırır). */
export function initAddBar(d: AddBarDeps) {
  deps = d;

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
  targetDirReset.addEventListener("click", () => {
    if (!deps) return;
    deps.setSessionDir(null);
    paintTargetDir();
    syncProbeDir(deps.getFallbackDir());
  });
  paintTargetDir();

  addForm.addEventListener("submit", (event) => {
    event.preventDefault();
    void addFromForm();
  });

  $("#bulk-btn").addEventListener("click", () => {
    setOptionsOpen(false);
    openBulk();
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
}
