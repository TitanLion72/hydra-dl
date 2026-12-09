/* DOM yardımcıları — zorunlu öğe sorgusu ve HTML kaçışları (tek kaynak). */

/** Sorgu boş dönerse hata atar; seçici yazım hatası sessizce geçmesin. */
export const $ = <T extends Element = HTMLElement>(selector: string): T => {
  const found = document.querySelector<T>(selector);
  if (!found) throw new Error(`Element yok: ${selector}`);
  return found;
};

/** Metni HTML gövdesine gömerken kaçırır. */
export function escapeHtml(value: string): string {
  return value
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;");
}

/** Metni HTML özniteliğine gömerken kaçırır (tek tırnak dahil). */
export function escapeAttr(value: string): string {
  return escapeHtml(value).replaceAll("'", "&#39;");
}
