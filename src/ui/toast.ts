/* Bildirim (toast) — `main.ts`'ten ayrıldı; davranış aynı. */
import type { Notice } from "../api";
import { t } from "../i18n";

export function toast(message: string, level: Notice["level"] = "info") {
  const toasts = document.querySelector<HTMLElement>("#toasts");
  if (!toasts) return;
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
