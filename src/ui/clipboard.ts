/* Pano izleme: kullanıcı bağlantı kopyalayınca adres alanını doldurur.
   `main.ts`'ten ayrıldı; davranış aynı. */
import { pickClipboardLink, shouldFillLink } from "../clipboard-watch";
import { $ } from "./dom";

const urlInput = $<HTMLInputElement>("#url-input");

/**
 * Pano izleme: kullanıcı bir bağlantı kopyaladığında adres alanını doldurur.
 *
 * Gizlilik: varsayılan **kapalı** (ayar açık değilse hiç pano okunmaz).
 * Pano yalnız pencere odaktayken okunur — arka planda çalışan bir uygulamanın
 * kullanıcının kopyaladığı her şeyi görmesi doğru değil.
 */
export function startClipboardWatch(enabled: boolean) {
  if (!enabled) return;
  let lastSeen: string | null = null;
  let timer: number | null = null;

  const poll = async () => {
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
  };

  const start = () => {
    if (timer !== null) return;
    timer = window.setInterval(() => void poll(), 1500);
  };
  const stop = () => {
    if (timer === null) return;
    window.clearInterval(timer);
    timer = null;
  };

  window.addEventListener("focus", () => {
    void poll();
    start();
  });
  window.addEventListener("blur", stop);
  if (!document.hidden) start();
}
