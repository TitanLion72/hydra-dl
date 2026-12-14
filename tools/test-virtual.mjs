// Sanal liste yerleşim matematiği — birim testleri (`src/virtual.ts` saf).
//
// Node 26 TypeScript'i tip-sıyırmasıyla doğrudan çalıştırır; `virtual.ts`
// yalnız tip + saf fonksiyon içerdiği için ayrı derleme gerekmez.

import {
  buildLayout,
  visibleRange,
  clampScroll,
  firstRowWithBottomAfter,
  firstRowWithTopAtOrAfter,
  pruneRowHeights,
  LayoutCache,
  DEFAULT_ROW_HEIGHT,
  ROW_GAP,
  VIRTUAL_THRESHOLD,
} from "../src/virtual.ts";

let pass = 0;
let fail = 0;
const ok = (name) => {
  pass += 1;
  console.log(`OK   ${name}`);
};
const bad = (name, extra = "") => {
  fail += 1;
  console.error(`FAIL ${name}${extra ? ` — ${extra}` : ""}`);
};
const eq = (name, actual, expected) => {
  const a = JSON.stringify(actual);
  const e = JSON.stringify(expected);
  if (a === e) ok(name);
  else bad(name, `beklenen ${e}, gelen ${a}`);
};
const check = (name, cond, extra = "") => (cond ? ok(name) : bad(name, extra));

const ids = (n) => Array.from({ length: n }, (_, i) => `id-${i}`);

// --- yerleşim ---------------------------------------------------------------
{
  const layout = buildLayout(ids(3), () => 100);
  eq("ilk satır 0'da", layout.offsets[0], 0);
  eq("ikinci satır yükseklik + boşluk", layout.offsets[1], 100 + ROW_GAP);
  eq("üçüncü satır", layout.offsets[2], 2 * (100 + ROW_GAP));
  eq("toplam yükseklik (son boşluk hariç)", layout.total, 3 * 100 + 2 * ROW_GAP);
}

{
  const layout = buildLayout([], () => 100);
  eq("boş liste toplam 0", layout.total, 0);
  eq("boş liste ofset yok", layout.offsets, []);
}

{
  // Bilinmeyen kayıt tahmini kullanır, bilinen kendi yüksekliğini.
  const heights = new Map([["id-1", 120]]);
  const layout = buildLayout(ids(3), (id) => heights.get(id));
  eq("bilinmeyen tahmin", layout.heights[0], DEFAULT_ROW_HEIGHT);
  eq("bilinen yükseklik", layout.heights[1], 120);
  eq("ofset birikimli", layout.offsets[2], DEFAULT_ROW_HEIGHT + ROW_GAP + 120 + ROW_GAP);
}

// --- pencere ---------------------------------------------------------------
{
  const layout = buildLayout(ids(100), () => 100);
  const range = visibleRange(layout, 0, 500, 0);
  check("başlangıçta ilk satır dahil", range.start === 0, String(range.start));
  check("500 px'te ~6 satır", range.end === 5, String(range.end));

  const scrolled = visibleRange(layout, 1080, 500, 0);
  check("kaydırınca pencere kayar", scrolled.start === 10, String(scrolled.start));
  // 1080 + 500 = 1580; 15. satır 1500–1600 aralığında, kısmen görünür → dahil.
  check("pencere sınırlı", scrolled.end === 16, String(scrolled.end));
}

{
  const layout = buildLayout(ids(100), () => 100);
  const range = visibleRange(layout, 0, 500, 6);
  eq("overscan öncesi yok (başta)", range.start, 0);
  eq("overscan sonrası eklenir", range.end, 5 + 6);
}

{
  const layout = buildLayout(ids(100), () => 100);
  const range = visibleRange(layout, 0, 500, 6);
  check("son indeks sınırı aşmaz", range.end <= 100, String(range.end));
}

{
  const layout = buildLayout(ids(10), () => 100);
  const range = visibleRange(layout, 100_000, 500, 3);
  check("listenin sonunda son satır görünür", range.end === 10, String(range.end));
  check("başlangıç negatif olmaz", range.start >= 0, String(range.start));
}

{
  const layout = buildLayout(ids(10), () => 100);
  eq("boş listede pencere boş", visibleRange(buildLayout([], () => 100), 0, 500), {
    start: 0,
    end: 0,
  });
  check("küçük listede hepsi", visibleRange(layout, 0, 5000, 0).end === 10);
}

{
  // Değişken yükseklik: iki katı yüksek satır pencereyi doğru kaydırır.
  const heights = new Map([["id-0", 200]]);
  const layout = buildLayout(ids(10), (id) => heights.get(id));
  const range = visibleRange(layout, 208, 100, 0);
  // id-0: 0..200, id-1: 208..308
  check("yüksek satırdan sonra doğru satır", range.start === 1, String(range.start));
}

// --- kaydırma sınırı -------------------------------------------------------
eq("taşan kaydırma kırpılır", clampScroll(500, 300, 200), 100);
eq("taşmayan kaydırma korunur", clampScroll(50, 300, 200), 50);
eq("içerik ekrandan küçükse 0", clampScroll(50, 100, 200), 0);
eq("negatif kaydırma 0", clampScroll(-10, 300, 200), -10);

// --- eşik ------------------------------------------------------------------
check("eşik makul (100–1000)", VIRTUAL_THRESHOLD >= 100 && VIRTUAL_THRESHOLD <= 1000, String(VIRTUAL_THRESHOLD));

// --- 300 kayıt: DOM'da tutulan satır sayısı sınırlı ------------------------
{
  const layout = buildLayout(ids(300), () => 100);
  const range = visibleRange(layout, 0, 800, 6);
  const rendered = range.end - range.start;
  check("300 kayıtta çizilen satır < 40", rendered < 40, `${rendered} satır`);
  check("toplam yükseklik tüm listeyi kapsar", layout.total === 300 * 100 + 299 * ROW_GAP);
}

// --- ikili arama (P4) --------------------------------------------------------
{
  const layout = buildLayout(ids(10), () => 100);
  eq("alt kenar: 0'da ilk satır", firstRowWithBottomAfter(layout, 0), 0);
  eq("alt kenar: sınır değerde sonraki satır", firstRowWithBottomAfter(layout, 100), 1);
  eq("alt kenar: 250'de üçüncü satır", firstRowWithBottomAfter(layout, 250), 2);
  eq("alt kenar: listenin altında sayı döner", firstRowWithBottomAfter(layout, 100_000), 10);
  eq("üst kenar: 0'da ilk satır", firstRowWithTopAtOrAfter(layout, 0), 0);
  eq("üst kenar: tam sınırda o satır", firstRowWithTopAtOrAfter(layout, 300), 3);
  eq("üst kenar: 301 ilk geçen", firstRowWithTopAtOrAfter(layout, 301), 4);
  eq("üst kenar: listenin altında sayı döner", firstRowWithTopAtOrAfter(layout, 100_000), 10);
  eq("boş listede alt kenar 0", firstRowWithBottomAfter(buildLayout([], () => 100), 0), 0);
  eq("boş listede üst kenar 0", firstRowWithTopAtOrAfter(buildLayout([], () => 100), 500), 0);
}

{
  // Tek satırlık liste ve değişken yüksekliklerde pencere hâlâ doğru.
  const single = buildLayout(ids(1), () => 80);
  eq("tek satırda pencere", visibleRange(single, 0, 500, 6), { start: 0, end: 1 });
  eq("tek satırda uzakta pencere yine o satır", visibleRange(single, 99_999, 500, 6), {
    start: 0,
    end: 1,
  });
  const heights = new Map([
    ["id-0", 50],
    ["id-1", 200],
    ["id-2", 30],
  ]);
  const layout = buildLayout(ids(5), (id) => heights.get(id));
  // Ofsetler: 0, 50, 250, 280, 348 (sonraki tahmin 68).
  eq("değişken yükseklikte ofsetler", layout.offsets, [0, 50, 250, 280, 348]);
  eq("değişken yükseklikte alt kenar araması", firstRowWithBottomAfter(layout, 249), 1);
  eq("değişken yükseklikte üst kenar araması", firstRowWithTopAtOrAfter(layout, 251), 3);
  const range = visibleRange(layout, 260, 100, 0);
  // 260..360: id-2 (250..280) kısmen, id-3 ve id-4 (348..416) kısmen görünür.
  eq("değişken yükseklikte pencere", range, { start: 2, end: 5 });
}

// İkili arama ile eski doğrusal tarama aynı pencereyi vermeli (tüm konumlar).
{
  const linear = (layout, scrollTop, viewport) => {
    const count = layout.offsets.length;
    const top = Math.max(0, scrollTop);
    const bottom = top + Math.max(0, viewport);
    let first = count - 1;
    for (let i = 0; i < count; i += 1) {
      if (layout.offsets[i] + layout.heights[i] > top) {
        first = i;
        break;
      }
    }
    let last = first;
    for (let i = first; i < count; i += 1) {
      if (layout.offsets[i] < bottom) last = i;
      else break;
    }
    return { start: first, end: last + 1 };
  };
  const heights = new Map([
    ["id-3", 17],
    ["id-40", 240],
  ]);
  const layout = buildLayout(ids(80), (id) => heights.get(id));
  let mismatch = "";
  for (let st = 0; st <= layout.total + 500 && !mismatch; st += 37) {
    for (const vp of [0, 1, 200, 913]) {
      const a = visibleRange(layout, st, vp, 0);
      const b = linear(layout, st, vp);
      if (a.start !== b.start || a.end !== b.end) {
        mismatch = `st=${st} vp=${vp}: ${JSON.stringify(a)} != ${JSON.stringify(b)}`;
        break;
      }
    }
  }
  check("ikili arama doğrusal taramayla aynı pencereyi verir", mismatch === "", mismatch);
}

// --- ölü yükseklik budaması (P4) ---------------------------------------------
{
  const heights = new Map([
    ["id-0", 90],
    ["id-1", 91],
    ["id-2", 92],
    ["id-9", 99],
  ]);
  const removed = pruneRowHeights(heights, ["id-0", "id-2", "id-5"]);
  eq("silinenlerin yükseklikleri atılır", [...heights.keys()].sort(), ["id-0", "id-2"]);
  eq("atılanlar raporlanır", removed.sort(), ["id-1", "id-9"]);
  eq("ikinci budama boş", pruneRowHeights(heights, new Set(["id-0", "id-2"])), []);
  eq("boş liste her şeyi atar", pruneRowHeights(heights, []).sort(), ["id-0", "id-2"]);
  check("budama sonrası harita boş", heights.size === 0, String(heights.size));
}

// --- layout önbelleği geçersizleşmesi (P4) -----------------------------------
{
  const cache = new LayoutCache();
  let builds = 0;
  const build = () => {
    builds += 1;
    return { ids: ["a"], layout: buildLayout(["a"], () => 68) };
  };
  const keyA = [];
  const keyB = [];
  const first = cache.get(keyA, 0, build);
  const second = cache.get(keyA, 0, build);
  check("aynı anahtar+sürümde önbellek tutar", second.reused && !first.reused && builds === 1, `builds=${builds}`);
  check("önbellek aynı girdiyi döner", first.entry === second.entry);
  const third = cache.get(keyA, 1, build);
  check("sürüm artışı yeniden hesaplatır", !third.reused && builds === 2, `builds=${builds}`);
  const fourth = cache.get(keyB, 1, build);
  check("yeni liste başvurusu yeniden hesaplatır", !fourth.reused && builds === 3, `builds=${builds}`);
  cache.invalidate();
  const fifth = cache.get(keyB, 1, build);
  check("invalidate sonrası yeniden hesaplanır", !fifth.reused && builds === 4, `builds=${builds}`);
  eq("önbellek girdisi doğru layout taşır", fifth.entry.layout.total, 68);
}

console.log(`\nSONUC: ${fail === 0 ? "PASS" : `FAIL (${fail})`} (${pass} geçti, ${fail} kaldı)`);
process.exit(fail === 0 ? 0 : 1);
