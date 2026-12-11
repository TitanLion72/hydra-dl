/* Toplu içe aktarma penceresi. `main.ts`'ten ayrıldı; davranış aynı. */
import { api } from "../api";
import { MAX_LINKS, parseLinkList } from "../links";
import { t, tt } from "../i18n";
import { $ } from "./dom";
import { closeModal, openModal } from "./modal";
import { toast } from "./toast";

export interface BulkDeps {
  getKind(): string;
  getSessionDir(): string | null;
  getOpener(): HTMLElement | null;
}

let deps: BulkDeps | null = null;

const bulkSheet = $<HTMLElement>("#bulk-sheet");
const bulkText = $<HTMLTextAreaElement>("#bulk-text");
const bulkSummary = $("#bulk-summary");
const bulkRejected = $<HTMLElement>("#bulk-rejected");
const bulkAddBtn = $<HTMLButtonElement>("#bulk-add");
const overlay = $("#overlay");

let bulkCloseTimer: ReturnType<typeof setTimeout> | null = null;
let bulkAdding = false;

export function openBulk(initial = "") {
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
  // gizlenir ve odak kaybolur. Odagi menuyu acan dugmeye bagla.
  openModal(bulkSheet, deps?.getOpener() ?? null);
}

export function closeBulk() {
  if (bulkAdding) return;
  closeModal(bulkSheet);
  bulkSheet.classList.remove("open");
  bulkCloseTimer = setTimeout(() => {
    bulkSheet.hidden = true;
    bulkCloseTimer = null;
  }, 200);
  overlay.hidden = true;
}

/** Panel acik mi? (Esc yonlendirmesi icin) */
export function bulkIsOpen(): boolean {
  return !bulkSheet.hidden;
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
  const kind = deps?.getKind() ?? "auto";
  const media = kind === "file" ? false : kind === "media" ? true : undefined;
  const failed: string[] = [];
  const total = result.links.length;

  try {
    for (let index = 0; index < total; index += 1) {
      const url = result.links[index];
      bulkAddBtn.textContent = tt`Ekleniyor ${index + 1}/${total}…`;
      try {
        await api.add({
          url,
          ...(media === undefined ? {} : { media }),
          dir: deps?.getSessionDir() ?? undefined,
        });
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

/** Olay dinleyicilerini bir kez kurar (main.ts bir kez çağırır). */
export function initBulk(d: BulkDeps) {
  deps = d;
  $("#bulk-close").addEventListener("click", closeBulk);
  $("#bulk-cancel").addEventListener("click", closeBulk);
  bulkAddBtn.addEventListener("click", () => void addBulk());
  bulkText.addEventListener("input", renderBulkPreview);
  bulkText.addEventListener("paste", () => {
    // Yapıştırma sonrası metni oku (input olayı da gelir, burada garantiye alıyoruz).
    setTimeout(renderBulkPreview, 0);
  });
}
