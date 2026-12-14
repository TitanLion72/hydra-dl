/* Sanal liste yerleşim matematiği — **saf**, DOM yok.
 *
 * Neden ayrı: 200+ kayıtta tüm satırları DOM'a basmak arayüzü kilitliyor.
 * Yalnız görünen pencereyi çizeriz; konum hesabı burada, testle sabitlenir.
 *
 * Satır yükseklikleri **değişkendir** (hata satırı olan kayıt daha yüksek), bu
 * yüzden sabit yükseklik varsayımı yapmıyoruz: bilinmeyen kayıt için tahmin
 * kullanılır, ölçülen gerçek yükseklik önbelleğe yazılır. Ölçüm bir sonraki
 * karede yerleşimi düzeltir; kullanıcı bunu fark etmez (overscan payı var).
 */

/** Bir kaydın bilinmeyen yüksekliği için tahmin (px). */
export const DEFAULT_ROW_HEIGHT = 68;
/** Satırlar arası boşluk (`styles.css` → `.list { gap }`). Düz listede 0. */
export const ROW_GAP = 0;
/** Görünür alanın üstünde/altında hazır tutulan satır sayısı. */
export const OVERSCAN = 6;
/** Bu sayıya kadar tüm satırlar normal (flex) akışta çizilir. */
export const VIRTUAL_THRESHOLD = 150;

export interface Layout {
  /** Her kaydın üst kenarı (px), giriş sırasıyla aynı. */
  offsets: number[];
  /** Her kaydın yüksekliği (px). */
  heights: number[];
  /** Listenin toplam yüksekliği (son boşluk hariç). */
  total: number;
}

/**
 * Kayıt listesi için konumları hesaplar.
 *
 * `heightOf` bilinmeyen kayıt için `DEFAULT_ROW_HEIGHT` döner.
 */
export function buildLayout(
  ids: readonly string[],
  heightOf: (id: string) => number | undefined,
  gap: number = ROW_GAP,
): Layout {
  const offsets: number[] = new Array(ids.length);
  const heights: number[] = new Array(ids.length);
  let cursor = 0;
  for (let i = 0; i < ids.length; i += 1) {
    const height = heightOf(ids[i]) ?? DEFAULT_ROW_HEIGHT;
    offsets[i] = cursor;
    heights[i] = height;
    cursor += height + gap;
  }
  // Son satırdan sonra boşluk yok.
  const total = ids.length === 0 ? 0 : Math.max(0, cursor - gap);
  return { offsets, heights, total };
}

export interface Range {
  /** İlk çizilecek indeks (dahil). */
  start: number;
  /** Son çizilecek indeks (hariç). */
  end: number;
}

/**
 * Alt kenarı `top`'u geçen (yani `top`'un altında kalan) ilk satırın indeksi.
 * Ofsetler monoton olduğu için ikili arama yeterli: O(log n). Hiçbiri
 * uymazsa satır sayısı döner.
 */
export function firstRowWithBottomAfter(layout: Layout, top: number): number {
  let lo = 0;
  let hi = layout.offsets.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (layout.offsets[mid] + layout.heights[mid] > top) hi = mid;
    else lo = mid + 1;
  }
  return lo;
}

/**
 * Üst kenarı `bottom`'a eşit ya da altında olan ilk satırın indeksi
 * (ikili arama ile). Hiçbiri yoksa satır sayısı döner.
 */
export function firstRowWithTopAtOrAfter(layout: Layout, bottom: number): number {
  let lo = 0;
  let hi = layout.offsets.length;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if (layout.offsets[mid] >= bottom) hi = mid;
    else lo = mid + 1;
  }
  return lo;
}

/**
 * Önbellekteki satır yüksekliklerinden artık listede olmayan kayıtları
 * atar (silinen kayıt birikmesin). Atılan kimlikleri döner.
 */
export function pruneRowHeights(
  heights: Map<string, number>,
  keepIds: Iterable<string>,
): string[] {
  const keep = keepIds instanceof Set ? keepIds : new Set(keepIds);
  const removed: string[] = [];
  for (const id of heights.keys()) {
    if (!keep.has(id)) {
      heights.delete(id);
      removed.push(id);
    }
  }
  return removed;
}

export interface CachedLayout {
  ids: string[];
  layout: Layout;
}

/**
 * Layout önbelleği: veri değişmeden (aynı liste başvurusu + aynı
 * yükseklik sürümü) her kaydırma karesinde ofsetlerin yeniden
 * hesaplanmasını önler. Anahtar = üst katmanın verdiği liste kimliği
 * (nesne başvurusu), geçersizleşme = yeni liste ya da yükseklik sürümü
 * artışı. `build` yalnız önbellek ıskalayınca çağrılır.
 */
export class LayoutCache {
  private key: object | null = null;
  private version = -1;
  private cached: CachedLayout | null = null;

  get(
    key: object,
    heightsVersion: number,
    build: () => CachedLayout,
  ): { entry: CachedLayout; reused: boolean } {
    if (this.cached && this.key === key && this.version === heightsVersion) {
      return { entry: this.cached, reused: true };
    }
    this.cached = build();
    this.key = key;
    this.version = heightsVersion;
    return { entry: this.cached, reused: false };
  }

  invalidate(): void {
    this.key = null;
    this.version = -1;
    this.cached = null;
  }
}

/**
 * Kaydırma konumuna göre çizilecek pencereyi bulur.
 *
 * `viewport` görünür alanın yüksekliği, `overscan` pay satır sayısıdır.
 * Boş listede `{ start: 0, end: 0 }`.
 */
export function visibleRange(
  layout: Layout,
  scrollTop: number,
  viewport: number,
  overscan: number = OVERSCAN,
): Range {
  const count = layout.offsets.length;
  if (count === 0) return { start: 0, end: 0 };

  const top = Math.max(0, scrollTop);
  const bottom = top + Math.max(0, viewport);

  // İlk görünen: alt kenarı ekranın üstünü geçen ilk satır (ikili arama).
  // Hiçbiri uymazsa (kaydırma listenin altında) son satırda kalınır;
  // önceki doğrusal taramanın davranışı aynen korunur.
  const first = Math.min(firstRowWithBottomAfter(layout, top), count - 1);

  // Son görünen: üst kenarı ekranın altını geçen ilk satırdan öncekidir.
  const afterLast = firstRowWithTopAtOrAfter(layout, bottom);
  const last = Math.max(first, Math.min(count - 1, afterLast - 1));

  const start = Math.max(0, first - overscan);
  const end = Math.min(count, last + 1 + overscan);
  return { start, end };
}

/**
 * Kaydırma sonrası listenin toplam yüksekliği değiştiyse kaydırma konumunu
 * taşan miktar kadar düzeltir (son satırlar silinince boşluğa düşmesin).
 */
export function clampScroll(scrollTop: number, total: number, viewport: number): number {
  const max = Math.max(0, total - Math.max(0, viewport));
  if (scrollTop <= max) return scrollTop;
  return max;
}
