/* Bildirim (toast) — `main.ts`'ten ayrıldı; davranış aynı. */
import type { Notice } from "../api";
import { t } from "../i18n";

export function toast(message: string, level: Notice["level"] = "info") {
  const toasts = document.querySelector<HTMLElement>("#toasts");
  if (!toasts) return;
  // En fazla iki bildirim görünsün: birikim eylem alanlarını örtmesin
  // (Astra UI turu bulgusu — ayar/detay çekmecesinde üst üste binen
  // bildirimler Kaydet/Duraklat düğmelerini kapatıyordu).
  while (toasts.children.length >= 2) {
    toasts.firstElementChild?.remove();
  }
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
