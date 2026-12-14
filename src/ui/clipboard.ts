/* Pano izleme: kullanıcı bağlantı kopyalayınca adres alanını doldurur.
   `main.ts`'ten ayrıldı; davranış aynı. Yaşam döngüsü idempotenttir:
   ayar oturum içinde açılıp kapatılabilir (G10). */
import { pickClipboardLink, shouldFillLink } from "../clipboard-watch";
import { $ } from "./dom";

const urlInput = $<HTMLInputElement>("#url-input");

let lastSeen: string | null = null;
let timer: number | null = null;
let installed = false;
let enabled = false;

async function poll() {
  if (!enabled) return;
  if (document.hidden) return;
  // Kullanıcı alana yazıyorsa dokunma: sürpriz metin değişimi en kötü deneyim.
  if (document.activeElement === urlInput && urlInput.value.trim()) return;
  let text = "";
  try {
    text = await navigator.clipboard.readText();
  } catch {
    return;
  }
  const picked = pickClipboardLink(text);
  if (!shouldFillLink(picked, lastSeen, urlInput.value)) return;
  lastSeen = picked;
  urlInput.value = picked!;
  urlInput.focus();
  urlInput.select();
}

function startTimer() {
  if (timer !== null || !enabled) return;
  timer = window.setInterval(() => void poll(), 1500);
}

function stopTimer() {
  if (timer === null) return;
  window.clearInterval(timer);
  timer = null;
}

// Referanslar sabit: kapatırken aynı işlevler kaldırılabilsin.
function onFocus() {
  if (!enabled) return;
  void poll();
  startTimer();
}

function onBlur() {
  stopTimer();
}

/**
 * Pano izlemeyi anında açar/kapar (idempotent).
 *
 * Gizlilik: varsayılan **kapalı** (ayar açık değilse hiç pano okunmaz).
 * Pano yalnız pencere odaktayken okunur — arka planda çalışan bir uygulamanın
 * kullanıcının kopyaladığı her şeyi görmesi doğru değil. Kapatılınca
 * interval + focus/blur dinleyicilerinin tamamı kaldırılır.
 */
export function setClipboardWatchEnabled(next: boolean) {
  enabled = next;
  if (!next) {
    stopTimer();
    if (installed) {
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("blur", onBlur);
      installed = false;
    }
    return;
  }
  if (!installed) {
    window.addEventListener("focus", onFocus);
    window.addEventListener("blur", onBlur);
    installed = true;
  }
  if (!document.hidden) startTimer();
}

/** Açılış kurulumu için geriye uyumlu takma ad. */
export function startClipboardWatch(enabledFlag: boolean) {
  setClipboardWatchEnabled(enabledFlag);
}
