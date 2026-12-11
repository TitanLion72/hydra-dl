/* Seçim barı + toplu işlemler. `main.ts`'ten ayrıldı; davranış aynı. */
import { api, type Download } from "../api";
import { tt } from "../i18n";
import { toast } from "./toast";
import { $ } from "./dom";

type GetDownloads = () => Download[];

const selectbar = $<HTMLElement>("#selectbar");
const selectCount = $("#select-count");

/** Seçim barını ve düğmelerin uygunluğunu tazeler. */
export function renderSelectionBar(getDownloads: GetDownloads, selection: Set<string>) {
  const downloads = getDownloads();
  // Silinen kayıtlar seçimde kalmasın.
  for (const id of [...selection]) {
    if (!downloads.some((item) => item.id === id)) selection.delete(id);
  }
  const count = selection.size;
  selectbar.hidden = count === 0;
  if (count === 0) return;

  selectCount.textContent = tt`${count} kayıt seçili`;
  const picked = downloads.filter((item) => selection.has(item.id));
  const canPause = picked.some((d) => d.status === "downloading" || d.status === "queued");
  const canResume = picked.some(
    (d) => d.status === "paused" || d.status === "failed" || d.status === "cancelled",
  );
  const canCancel = picked.some(
    (d) => d.status === "downloading" || d.status === "queued" || d.status === "paused",
  );
  for (const button of selectbar.querySelectorAll<HTMLButtonElement>("button[data-bulk]")) {
    const action = button.dataset.bulk;
    // Her turda sıfırla: `runBulk` çalışırken hepsini kilitliyor, aksi hâlde
    // "Seçimi temizle" kilitli kalırdı.
    button.disabled = false;
    if (action === "pause") button.disabled = !canPause;
    if (action === "resume") button.disabled = !canResume;
    if (action === "cancel") button.disabled = !canCancel;
  }
}

/** Seçili kayıtları etkiler; uygun olmayanları sayar. */
export async function runBulk(
  action: "pause" | "resume" | "cancel" | "remove",
  getDownloads: GetDownloads,
  selection: Set<string>,
) {
  const downloads = getDownloads();
  const picked = downloads.filter((item) => selection.has(item.id));
  if (picked.length === 0) return;

  const eligible = picked.filter((item) => {
    switch (action) {
      case "pause":
        return item.status === "downloading" || item.status === "queued";
      case "resume":
        return item.status === "paused" || item.status === "failed" || item.status === "cancelled";
      case "cancel":
        return item.status === "downloading" || item.status === "queued" || item.status === "paused";
      case "remove":
        return true;
    }
  });

  if (eligible.length === 0) {
    toast("Seçilenler bu işlem için uygun değil", "info");
    return;
  }

  for (const button of selectbar.querySelectorAll<HTMLButtonElement>("button[data-bulk]")) {
    button.disabled = true;
  }

  let failed = 0;
  // Sırayla: kuyruk yöneticisi zaten kendi eşzamanlılığını yönetiyor; biz
  // yalnız komutları gönderiyoruz (200 kayıtta 200 paralel çağrı yapmayalım).
  for (const item of eligible) {
    try {
      if (action === "pause") await api.pause(item.id);
      else if (action === "resume") await api.resume(item.id);
      else if (action === "cancel") await api.cancel(item.id);
      else await api.remove(item.id, false);
    } catch {
      failed += 1;
    }
  }

  const done = eligible.length - failed;
  const labels: Record<typeof action, string> = {
    pause: "duraklatıldı",
    resume: "devam ettirildi",
    cancel: "iptal edildi",
    remove: "listeden çıkarıldı",
  };
  const skipped = picked.length - eligible.length;
  const bits = [`${done} kayıt ${labels[action]}`];
  if (skipped > 0) bits.push(`${skipped} atlandı`);
  if (failed > 0) bits.push(`${failed} başarısız`);
  toast(bits.join(" · "), failed > 0 ? "error" : done > 0 ? "success" : "info");

  if (action === "remove") {
    for (const item of eligible) selection.delete(item.id);
  }
  renderSelectionBar(getDownloads, selection);
}
