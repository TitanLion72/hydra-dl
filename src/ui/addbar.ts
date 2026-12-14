/* Ekleme çubuğu: URL ekleme, Seçenekler menüsü ve klasör seçimi.
   `main.ts`'ten ayrıldı; davranış aynı. Oturum klasörü bağlamla gelir. */
import { open } from "@tauri-apps/plugin-dialog";
import { api, type AddOptionsInput, type AddOptionsResult } from "../api";
import { parseLinkList } from "../links";
import { t, tt } from "../i18n";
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
const optSpeed = $<HTMLInputElement>("#opt-speed");
const optConnections = $<HTMLInputElement>("#opt-connections");
const optStartPaused = $<HTMLInputElement>("#opt-start-paused");
const optNotBefore = $<HTMLInputElement>("#opt-not-before");
const optProxyMode = $<HTMLSelectElement>("#opt-proxy-mode");
const optProxy = $<HTMLInputElement>("#opt-proxy");
const optHeaders = $<HTMLTextAreaElement>("#opt-headers");
const optKeep = $<HTMLInputElement>("#opt-keep");

/** Ek başlık satırlarının üst sınırı (backend de 32 üstünü reddeder). */
export const MAX_HEADER_LINES = 32;

/**
 * "Ad: değer" satırlarını başlık nesnesine çevirir (saf). Boş satırlar
 * atlanır; ilk `:` iki noktadan bölünür (değerin kendisi `:` içerebilir).
 * Biçimi bozuk satır, geçersiz ad ya da 32 satır üstü sessizce yutulmaz:
 * hata metni döner ve çağıran gönderimi durdurur. Yinelenen ad son satırda
 * kalan değerle yazılır.
 */
export function parseHeadersText(
  text: string,
): { headers: Record<string, string> } | { error: string } {
  const headers: Record<string, string> = {};
  let count = 0;
  const lines = text.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i].trim();
    if (!line) continue;
    count += 1;
    const lineNo = i + 1;
    if (count > MAX_HEADER_LINES) {
      return { error: t("En fazla 32 ek başlık gönderilebilir") };
    }
    const idx = line.indexOf(":");
    if (idx <= 0) {
      return { error: tt`Ek başlık satırı ${lineNo} geçersiz: Ad: değer biçimi gerekli` };
    }
    const name = line.slice(0, idx).trim();
    const value = line.slice(idx + 1).trim();
    // HTTP token karakterleri: backend de boşluk/`:`/NUL içeren adı reddeder.
    if (!/^[!#$%&'*+\-.^_`|~0-9A-Za-z]+$/.test(name)) {
      return { error: tt`Ek başlık adı geçersiz (satır ${lineNo}): ${name}` };
    }
    if (value.length > 8 * 1024) {
      return { error: tt`Ek başlık değeri çok uzun (satır ${lineNo})` };
    }
    headers[name] = value;
  }
  return { headers };
}

/** Herhangi bir indirme-başı seçenek alanı dolu mu? (gösterge noktası için) */
function hasOptionValues(): boolean {
  return (
    optSpeed.value.trim() !== "" ||
    optConnections.value.trim() !== "" ||
    optStartPaused.checked ||
    optNotBefore.value !== "" ||
    optProxyMode.value !== "global" ||
    optHeaders.value.trim() !== ""
  );
}

/**
 * Popover'daki alanları okur. Boş alanlar gönderilmez (küresel ayar geçerli
 * kalır); dolu ama geçersiz alan hata döner — sessizce düşürülmez.
 * Proxy üç durumludur: Genel (alan yok) · Yok (`""`) · Özel (metin).
 */
export function tryGetAddOptions(): AddOptionsResult {
  const options: AddOptionsInput = {};

  const speedRaw = optSpeed.value.trim();
  if (speedRaw !== "") {
    const speed = Number(speedRaw);
    if (!Number.isInteger(speed) || speed < 0 || speed > 10_000_000) {
      return { error: t("Hız limiti 0–10000000 aralığında tam sayı olmalı") };
    }
    options.speedLimitKbps = speed;
  }

  const connRaw = optConnections.value.trim();
  if (connRaw !== "") {
    const conn = Number(connRaw);
    if (!Number.isInteger(conn) || conn < 1 || conn > 16) {
      return { error: t("Bağlantı sayısı 1–16 aralığında tam sayı olmalı") };
    }
    options.connections = conn;
  }

  if (optStartPaused.checked) options.startPaused = true;

  if (optNotBefore.value !== "") {
    const when = new Date(optNotBefore.value);
    if (Number.isNaN(when.getTime())) {
      return { error: t("Başlangıç zamanı geçerli bir tarih olmalı") };
    }
    options.notBefore = when.toISOString();
  }

  if (optProxyMode.value === "none") {
    options.proxyUrl = "";
  } else if (optProxyMode.value === "custom") {
    const proxy = optProxy.value.trim();
    if (proxy === "") {
      return { error: t("Özel proxy seçildi ama adres boş — adres yaz ya da Genel ayar'ı seç") };
    }
    options.proxyUrl = proxy;
  }

  const parsed = parseHeadersText(optHeaders.value);
  if ("error" in parsed) return { error: parsed.error };
  if (Object.keys(parsed.headers).length > 0) options.headers = parsed.headers;

  return { options: Object.keys(options).length > 0 ? options : undefined };
}

/**
 * Dolu seçenekler; hiçbiri dolu değilse (ya da bir alan geçersizse)
 * `undefined`. Geçersiz alanı ayırt etmek için `tryGetAddOptions` kullanın —
 * İncele akışı engellemek için onu bağlar.
 */
export function getAddOptions(): AddOptionsInput | undefined {
  const result = tryGetAddOptions();
  return result.error ? undefined : result.options;
}

/**
 * İndirme-başı seçeneklerin tamamını sıfırlar (U6): hız, bağlantı, duraklat,
 * zaman, proxy seçimi+metni ve başlıklar. Tür + oturum klasörü bilinçli
 * kalıcıdır — dokunulmaz. "Seçenekleri koru" kutusunun kendisi meta
 * tercihtir, sıfırlamada kalır.
 */
export function resetAddOptions() {
  optSpeed.value = "";
  optConnections.value = "";
  optStartPaused.checked = false;
  optNotBefore.value = "";
  optProxyMode.value = "global";
  optProxy.value = "";
  optProxy.disabled = true;
  optHeaders.value = "";
  paintTargetDir();
}

/** "Seçenekleri koru" işaretli değilse sıfırlar; işaretliyse değerler kalır. */
export function resetAddOptionsIfNotKept() {
  if (!optKeep.checked) resetAddOptions();
}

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
  // İndirme-başı seçenek doluysa da gösterge işaretlensin (popover kapalıyken belli olsun).
  optionsBtn.classList.toggle("has-value", custom || hasOptionValues());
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

/** Seçenekler popover'ı açık mı? (Esc yönlendirmesi için) */
export function optionsIsOpen(): boolean {
  return !optionsPop.hidden;
}

/** Popover'ı kapatır ve odağı tetik düğmesine döndürür (Esc yolu). */
export function closeOptions() {
  setOptionsOpen(false);
  optionsBtn.focus();
}

/**
 * Diskteki `.torrent` dosyasını seçtirir; iptal sessiz çıkıştır.
 * Seçilen yol URL alanına yazılır ve İncele (`probeAndOpen`) akışına verilir.
 */
export async function pickTorrentFile(): Promise<boolean> {
  try {
    const picked = await open({
      multiple: false,
      filters: [{ name: "Torrent", extensions: ["torrent"] }],
      title: t(".torrent dosyası seç"),
    });
    if (typeof picked === "string" && picked.trim()) {
      urlInput.value = picked.trim();
      document.querySelector<HTMLButtonElement>("#probe-btn")?.click();
      return true;
    }
  } catch {
    toast(t(".torrent dosyası seçilemedi"), "error");
  }
  return false;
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
    // İndirme-başı seçenekler: geçersiz alan gönderimi durdurur (sessiz drop yok).
    const optResult = tryGetAddOptions();
    if (optResult.error) {
      toast(optResult.error, "error");
      return;
    }
    // Kisa yoldan ekleme: kullanici format secmezse en iyi kaliteyle iner.
    // Panel istenirse "Seçenekler" düğmesi probe akışını açar.
    await api.add({
      url,
      ...(media === undefined ? {} : { media }),
      dir: deps.getSessionDir() ?? undefined,
      ...(optResult.options ?? {}),
    });
    // Başarı sonrası seçenekler sıfırlanır (U6); hata yolunda kullanıcı
    // düzeltip tekrar denesin diye değerler korunur.
    resetAddOptionsIfNotKept();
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

  // Proxy modu "Özel" değilken adres alanı kilitli (üç durum gezinmesi net olsun).
  optProxyMode.addEventListener("change", () => {
    optProxy.disabled = optProxyMode.value !== "custom";
    paintTargetDir();
  });
  for (const field of [optSpeed, optConnections, optStartPaused, optNotBefore, optProxy, optHeaders]) {
    field.addEventListener("input", () => paintTargetDir());
    field.addEventListener("change", () => paintTargetDir());
  }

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

  $("#torrent-btn").addEventListener("click", () => void pickTorrentFile());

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
