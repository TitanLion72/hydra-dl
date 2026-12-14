/* Liste çizimi: sanal pencere (>150 kayıt) + satır durumu. `main.ts`'ten ayrıldı. */
import type { Download } from "../api";
import {
  buildLayout,
  clampScroll,
  LayoutCache,
  pruneRowHeights,
  visibleRange,
  VIRTUAL_THRESHOLD,
  type Layout,
} from "../virtual";
import { createRow, updateRow, type RowRefs } from "./rows";

const listEl = document.querySelector<HTMLUListElement>("#list")!;
const contentEl = document.querySelector<HTMLElement>(".content")!;

const rows = new Map<string, RowRefs>();

/** Sanal liste: satır yükseklikleri ölçüldükçe burada birikir. */
const rowHeights = new Map<string, number>();

let virtualMode = false;
let scrollScheduled = false;

/**
 * Layout önbelleği (P4): anahtar `visible` dizisinin başvurusu — üst
 * katman (toolbar) veri değişmeden aynı diziyi döndürdüğü için kaydırma
 * karelerinde ofsetler yeniden hesaplanmaz. Ölçülen yükseklikler
 * değişince sürüm artar ve layout bir kez yenilenir.
 */
const layoutCache = new LayoutCache();
let heightsVersion = 0;
/** Hangi `visible` başvurusu için budamanın yapıldığı (veri değişimi başına bir kez). */
let prunedFor: Download[] | null = null;

/** Tüm satırları DOM'dan ve kayıttan kaldırır. */
export function resetRows() {
  for (const refs of rows.values()) refs.root.remove();
  rows.clear();
}

/** Seçim kutularını seçim kümesiyle eşitler (toplu seçim sonrası). */
export function syncRowChecks(selection: ReadonlySet<string>) {
  for (const [id, refs] of rows) refs.pick.checked = selection.has(id);
}

/** Bir satırın üst kenarını mutlak konumla belirler (sanal mod). */
function positionRow(refs: RowRefs, top: number) {
  refs.root.style.transform = `translateY(${top}px)`;
}

/** Sanal modda inline stilleri kurar/temizler. */
function setVirtualMode(enabled: boolean) {
  if (enabled === virtualMode) return;
  virtualMode = enabled;
  // Mod değişince satırlar yeniden kurulur: eski inline stiller karışmasın.
  resetRows();
  listEl.classList.toggle("virtual", enabled);
  listEl.style.height = "";
}

/**
 * Görünen kayıtları çizer.
 *
 * 150 kayda kadar hepsi DOM'da (basit, animasyonlu akış). Üstünde yalnız
 * görünen pencere + overscan çizilir; kaydırma `requestAnimationFrame` ile
 * yeniden pencerelenir. Yükseklikler ölçülüp önbelleğe yazılır.
 */
export function renderList(visible: Download[], selection: ReadonlySet<string>) {
  const useVirtual = visible.length >= VIRTUAL_THRESHOLD;
  setVirtualMode(useVirtual);

  let ids: string[];
  let layout: Layout | null = null;
  if (useVirtual) {
    // Yeni veri geldiğinde (yeni `visible` başvurusu) bir kez: silinen
    // kayıtların yüksekliklerini at. Kaydırma karelerinde tekrarlanmaz.
    if (prunedFor !== visible) {
      pruneRowHeights(
        rowHeights,
        visible.map((item) => item.id),
      );
      prunedFor = visible;
    }
    ({ entry: { ids, layout } } = layoutCache.get(visible, heightsVersion, () => {
      const builtIds = visible.map((item) => item.id);
      return { ids: builtIds, layout: buildLayout(builtIds, (id) => rowHeights.get(id)) };
    }));
    // Liste kısaldıysa kaydırma boşluğa düşmesin.
    const maxScroll = clampScroll(contentEl.scrollTop, layout.total, contentEl.clientHeight);
    if (Math.abs(maxScroll - contentEl.scrollTop) > 1) contentEl.scrollTop = maxScroll;
  } else {
    ids = visible.map((item) => item.id);
    prunedFor = visible;
  }

  const range = layout
    ? visibleRange(layout, contentEl.scrollTop, contentEl.clientHeight)
    : { start: 0, end: visible.length };
  const needed = new Set(ids.slice(range.start, range.end));

  // Filtre/sıralama dışında kalanları da, pencereden çıkanları da at.
  for (const [id, refs] of rows) {
    if (!needed.has(id)) {
      refs.root.remove();
      rows.delete(id);
    }
  }

  for (let index = range.start; index < range.end; index += 1) {
    const item = visible[index];
    let refs = rows.get(item.id);
    if (!refs) {
      refs = createRow(item, selection);
      rows.set(item.id, refs);
      refs.pick.checked = selection.has(item.id);
      refs.root.classList.toggle("selected", selection.has(item.id));
    } else {
      updateRow(refs, item, selection);
    }
    if (layout) {
      if (refs.root.parentElement !== listEl) listEl.append(refs.root);
      positionRow(refs, layout.offsets[index]);
    } else {
      const current = listEl.children[index];
      if (current !== refs.root) listEl.insertBefore(refs.root, current ?? null);
    }
  }

  if (!layout) return;

  listEl.style.height = `${layout.total}px`;

  // Ölçülen yükseklik tahminden farklıysa konumları bir kez düzelt.
  let changed = false;
  for (let index = range.start; index < range.end; index += 1) {
    const id = ids[index];
    const refs = rows.get(id);
    if (!refs) continue;
    const measured = refs.root.offsetHeight;
    if (measured > 0 && Math.abs((rowHeights.get(id) ?? -1) - measured) > 0.5) {
      rowHeights.set(id, measured);
      changed = true;
    }
  }
  if (changed) {
    // Sürüm artışı önbelleği ıskalatır; düzeltilmiş layout bir kez hesaplanır.
    heightsVersion += 1;
    ({ entry: { layout: layout } } = layoutCache.get(visible, heightsVersion, () => ({
      ids,
      layout: buildLayout(ids, (id) => rowHeights.get(id)),
    })));
    listEl.style.height = `${layout.total}px`;
    for (let index = range.start; index < range.end; index += 1) {
      const refs = rows.get(ids[index]);
      if (refs) positionRow(refs, layout.offsets[index]);
    }
  }
}

/** Kaydırma sırasında pencereyi tazele (kare başına en fazla bir kez). */
export function scheduleScrollRender(
  getVisible: () => Download[],
  selection: ReadonlySet<string>,
) {
  if (!virtualMode || scrollScheduled) return;
  scrollScheduled = true;
  requestAnimationFrame(() => {
    scrollScheduled = false;
    if (virtualMode) renderList(getVisible(), selection);
  });
}
