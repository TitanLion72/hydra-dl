/* Erişilebilir modal: odak tuzağı + arkayı `inert` yapma + odak geri dönüşü.
   `main.ts`'ten ayrıldı; davranış aynı. */

let appRootEl: HTMLElement | null = null;

/** Uygulamanın tamamı; pencereler (sheet) bunun **kardeşi**, yani inert etkilemez. */
function appRoot(): HTMLElement {
  appRootEl ??= document.querySelector<HTMLElement>(".app")!;
  return appRootEl;
}

/** Odaklanabilir öğeler: her çağrıda canlı sorgu, önbellek yok. */
const FOCUSABLE =
  'button:not([disabled]), [href], input:not([disabled]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex]:not([tabindex="-1"])';

/** Görünür odaklanabilir öğeler (sıra DOM sırasıdır). */
function focusablesIn(root: HTMLElement): HTMLElement[] {
  return [...root.querySelectorAll<HTMLElement>(FOCUSABLE)].filter(
    // `getClientRects` — `offsetParent` sabit konumlu (position:fixed) kabukta güvenilmez.
    (el) => el.getClientRects().length > 0,
  );
}

/** Açık modaller ve onları açan öğe (kapanınca odak oraya döner). */
const modalOpeners = new WeakMap<HTMLElement, HTMLElement | null>();
const openModals = new Set<HTMLElement>();

/** Tab / Shift+Tab modal içinde döner (son → ilk, ilk → son). */
function trapFocus(event: KeyboardEvent): void {
  if (event.key !== "Tab") return;
  const sheet = event.currentTarget as HTMLElement;
  const items = focusablesIn(sheet);
  if (items.length === 0) {
    event.preventDefault();
    return;
  }
  const first = items[0];
  const last = items[items.length - 1];
  const active = document.activeElement as HTMLElement | null;
  // Odak pencerenin dışına kaçtıysa (ör. body) uygun uca geri al.
  if (!active || !sheet.contains(active)) {
    event.preventDefault();
    (event.shiftKey ? last : first).focus();
    return;
  }
  if (event.shiftKey && active === first) {
    event.preventDefault();
    last.focus();
  } else if (!event.shiftKey && active === last) {
    event.preventDefault();
    first.focus();
  }
}

/** Modal açar: odak tuzağı kurar, arkadaki içeriği inert yapar. */
export function openModal(el: HTMLElement, opener: HTMLElement | null): void {
  // İsim başlıktan gelir: `aria-label` + `aria-labelledby` birlikte olmaz.
  const title = el.querySelector<HTMLElement>("h2[id]");
  el.setAttribute("role", "dialog");
  el.setAttribute("aria-modal", "true");
  el.removeAttribute("aria-label");
  if (title?.id) el.setAttribute("aria-labelledby", title.id);
  else el.removeAttribute("aria-labelledby");

  modalOpeners.set(el, opener ?? (document.activeElement as HTMLElement | null));
  openModals.add(el);
  // `aria-hidden` yerine `inert`: odaklanan öğenin atasını gizlemek a11y hatasıdır.
  appRoot().setAttribute("inert", "");
  el.addEventListener("keydown", trapFocus);

  const preferred = el.querySelector<HTMLElement>("[data-autofocus]");
  const target = preferred ?? focusablesIn(el)[0] ?? el;
  target.focus();
}

/** Modal kapatır: odağı açan öğeye döndürür, tuzağı kaldırır. */
export function closeModal(el: HTMLElement): void {
  el.removeEventListener("keydown", trapFocus);
  el.removeAttribute("role");
  el.removeAttribute("aria-modal");
  el.removeAttribute("aria-labelledby");
  openModals.delete(el);
  // Başka bir pencere açık kaldıysa arka planı serbest bırakma.
  if (openModals.size === 0) appRoot().removeAttribute("inert");

  const opener = modalOpeners.get(el) ?? null;
  modalOpeners.delete(el);
  opener?.focus();
}
