/* Sağ detay paneli: satira tiklaninca acilir. Dosya secimi yalniz buradadir. */
import { api, type Download, type TorrentFile } from "../api";
import { t, tt } from "../i18n";
import { $ } from "./dom";
import { renderFileList } from "./filelist";
import { formatBytes, formatEta } from "./format";
import { hostOf, STATUS_TEXT } from "./rows";
import { toast } from "./toast";

const detailPanel = $<HTMLElement>("#detail-panel");
const detailTitle = $("#detail-title");
const detailSub = $("#detail-sub");
const detailMeta = $<HTMLElement>("#detail-meta");
const detailFilesWrap = $<HTMLElement>("#detail-files-wrap");
const detailFiles = $<HTMLElement>("#detail-files");
const detailApply = $<HTMLButtonElement>("#detail-apply");
const detailPauseBtn = $<HTMLButtonElement>("#detail-pause");
const detailOpenBtn = $<HTMLButtonElement>("#detail-open");
const detailRevealBtn = $<HTMLButtonElement>("#detail-reveal");
const detailCopyBtn = $<HTMLButtonElement>("#detail-copy");
const detailRemoveBtn = $<HTMLButtonElement>("#detail-remove");
let detailId: string | null = null;
let detailOpener: HTMLElement | null = null;
let detailItem: Download | null = null;
let detailSelection: TorrentFile[] = [];
let detailCloseTimer: ReturnType<typeof setTimeout> | null = null;

/**
 * Eylem düğmelerini `hidden` yerine `display` ile gizler: `.detail-foot`
 * kuralı (`:has([hidden])`) tek düğme gizliyken tüm ayağı saklardı.
 */
function showBtn(btn: HTMLButtonElement, on: boolean) {
  btn.removeAttribute("hidden");
  btn.style.display = on ? "" : "none";
}
for (const btn of [detailPauseBtn, detailOpenBtn, detailRevealBtn, detailCopyBtn, detailRemoveBtn, detailApply]) {
  showBtn(btn, false);
}

/** Panelde gosterilecek meta satirlari: [anahtar, etiket, deger]. */
function detailRows(item: Download): Array<[string, string, string]> {
  const remaining =
    item.totalBytes && item.speedBps > 0
      ? Math.max(0, item.totalBytes - item.downloadedBytes) / item.speedBps
      : 0;
  const rows: Array<[string, string, string]> = [
    ["name", t("Ad"), item.filename],
    ["source", t("Kaynak"), hostOf(item.url)],
    [
      "size",
      t("Boyut"),
      item.totalBytes
        ? `${formatBytes(item.downloadedBytes)} / ${formatBytes(item.totalBytes)}`
        : formatBytes(item.downloadedBytes),
    ],
    ["status", t("Durum"), t(STATUS_TEXT[item.status])],
    [
      "speed",
      t("Hız"),
      item.status === "downloading" && item.speedBps > 0 ? `${formatBytes(item.speedBps)}/s` : "—",
    ],
    ["eta", t("Kalan"), remaining > 0 ? formatEta(remaining) : "—"],
  ];
  // Tam yolu ve hatayi yalnizca varken goster.
  rows.push(["path", t("Konum"), item.filePath ?? item.dir]);
  if (item.error) rows.push(["error", t("Hata"), item.error]);
  if (item.retry) {
    const wait = Math.max(1, Math.round(item.retry.waitMs / 1000));
    rows.push(["retry", t("Yeniden deneme"), tt`Yeniden deneniyor ${item.retry.attempt}/${item.retry.max} · ${wait} sn`]);
  }
  if (item.kind === "torrent" && item.swarm) {
    rows.push([
      "swarm",
      t("Kaynak durumu"),
      tt`${item.swarm.peers} peer · ${item.swarm.seeders} seeder`,
    ]);
  }
  if (item.speedLimitKbps != null) {
    rows.push(["speedlimit", t("Hız limiti (bu indirme)"), `${item.speedLimitKbps} KB/s`]);
  }
  if (item.notBefore) {
    const when = new Date(item.notBefore);
    rows.push([
      "notbefore",
      t("Başlama zamanı"),
      Number.isNaN(when.getTime()) ? item.notBefore : when.toLocaleString(),
    ]);
  }
  if (item.segments.length > 0) {
    const doneCount = item.segments.filter(
      (seg) => seg.end !== null && seg.done >= seg.end - seg.start + 1,
    ).length;
    rows.push(["segments", t("Parçalar"), `${doneCount}/${item.segments.length}`]);
  }
  return rows;
}

function renderDetailMeta(item: Download) {
  const fragment = document.createDocumentFragment();
  for (const [key, label, value] of detailRows(item)) {
    if (!value) continue;
    const dt = document.createElement("dt");
    dt.textContent = label;
    const dd = document.createElement("dd");
    // Disaridan gelen metin: `textContent` (asla innerHTML).
    dd.textContent = value;
    if (key === "name" || key === "path") dd.title = value;
    fragment.append(dt, dd);
  }
  detailMeta.replaceChildren(fragment);
}

/** Duruma göre eylem düğmelerini boyar (canlı tazeleme de bunu kullanır). */
function paintDetailActions(item: Download | null) {
  if (!item) {
    for (const btn of [detailPauseBtn, detailOpenBtn, detailRevealBtn, detailCopyBtn, detailRemoveBtn]) {
      showBtn(btn, false);
    }
    return;
  }
  const pausable = item.status === "downloading" || item.status === "queued";
  const resumable = item.status === "paused" || item.status === "failed" || item.status === "cancelled";
  showBtn(detailPauseBtn, pausable || resumable);
  detailPauseBtn.textContent = item.status === "failed" ? t("Yeniden dene") : pausable ? t("Duraklat") : t("Devam et");
  showBtn(detailOpenBtn, item.status === "completed");
  showBtn(detailRevealBtn, item.status === "completed" || item.status === "failed");
  showBtn(detailCopyBtn, true);
  showBtn(detailRemoveBtn, true);
  detailRemoveBtn.textContent =
    item.status === "completed" ? t("Dosyayla birlikte sil") : t("Listeden çıkar");
}

function paintDetail(item: Download, resetSelection: boolean) {
  detailTitle.textContent = item.filename;
  detailSub.textContent = hostOf(item.url);
  renderDetailMeta(item);
  paintDetailActions(item);

  // Dosya secimi yalniz torrent'te ve liste geldiyse.
  const hasFiles = item.kind === "torrent" && Boolean(item.torrentFiles?.length);
  detailFilesWrap.hidden = !hasFiles;
  showBtn(detailApply, hasFiles);
  if (hasFiles) {
    const files = item.torrentFiles!;
    const sameShape =
      detailSelection.length === files.length &&
      detailSelection.every((f, i) => f.index === files[i].index);
    // Canlı tazelemede kullanıcının işaretleri korunur; yapı değiştiyse yenilenir.
    if (resetSelection || !sameShape) {
      detailSelection = files.map((f) => ({ ...f }));
      renderFileList(detailFiles, detailSelection);
    }
  } else {
    detailSelection = [];
    detailFiles.replaceChildren();
  }
}

export function openDetail(item: Download, openerEl?: HTMLElement | null) {
  detailId = item.id;
  detailItem = item;
  detailOpener =
    openerEl ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
  paintDetail(item, true);

  detailPanel.hidden = false;
  if (detailCloseTimer) {
    clearTimeout(detailCloseTimer);
    detailCloseTimer = null;
  }
  requestAnimationFrame(() => detailPanel.classList.add("open"));
  $("#detail-close").focus();
}

/**
 * Açık paneli en güncel kayıtla yeniden çizer (`downloads:changed` yolu).
 * Kayıt bulunamazsa panel kapanmaz; eksik durumu gösterilir.
 */
export function refreshDetail(downloads: Download[]) {
  if (detailPanel.hidden || !detailId) return;
  const item = downloads.find((d) => d.id === detailId);
  if (!item) {
    detailItem = null;
    detailTitle.textContent = t("Kayıt bulunamadı");
    detailSub.textContent = "";
    detailMeta.replaceChildren();
    const dt = document.createElement("dt");
    dt.textContent = t("Durum");
    const dd = document.createElement("dd");
    dd.textContent = t("Kayıt bulunamadı");
    detailMeta.append(dt, dd);
    detailFilesWrap.hidden = true;
    showBtn(detailApply, false);
    paintDetailActions(null);
    return;
  }
  detailItem = item;
  paintDetail(item, false);
}

export function closeDetail() {
  if (detailPanel.hidden) return;
  detailPanel.classList.remove("open");
  detailCloseTimer = setTimeout(() => {
    detailPanel.hidden = true;
    detailCloseTimer = null;
  }, 200);
  detailId = null;
  detailItem = null;
  const opener = detailOpener;
  detailOpener = null;
  opener?.focus();
}

/** Panel acik mi? (Esc yonlendirmesi icin) */
export function detailIsOpen(): boolean {
  return !detailPanel.hidden;
}

/** Dil değişiminde açık paneli saklı kayıtla yeniden boyar (seçim korunur). */
export function refreshOpenDetailTexts() {
  if (detailPanel.hidden || !detailItem) return;
  paintDetail(detailItem, false);
}

$("#detail-close").addEventListener("click", closeDetail);

async function runAction(fn: () => Promise<void>) {
  try {
    await fn();
  } catch (err) {
    toast(String(err), "error");
  }
}

detailPauseBtn.addEventListener("click", () => {
  const item = detailItem;
  if (!item) return;
  void runAction(async () => {
    if (item.status === "downloading" || item.status === "queued") await api.pause(item.id);
    else await api.resume(item.id);
  });
});

detailOpenBtn.addEventListener("click", () => {
  if (detailItem) void runAction(() => api.openDownload(detailItem!.id));
});

detailRevealBtn.addEventListener("click", () => {
  if (detailItem) void runAction(() => api.revealDownload(detailItem!.id));
});

detailCopyBtn.addEventListener("click", () => {
  const item = detailItem;
  if (!item) return;
  void runAction(async () => {
    await navigator.clipboard.writeText(item.url);
    toast(t("Adres kopyalandı"), "success");
  });
});

detailRemoveBtn.addEventListener("click", () => {
  const item = detailItem;
  if (!item) return;
  void runAction(async () => {
    // rows'taki desen: bitmişte diskten silme onayı, diğerinde yalnız kayıt.
    if (item.status === "completed") {
      if (!confirm(t("Dosya diskten de silinsin mi?"))) return;
      await api.remove(item.id, true);
      toast(t("Dosya ve kayıt silindi"), "info");
    } else {
      await api.remove(item.id, false);
    }
    closeDetail();
  });
});

detailApply.addEventListener("click", async () => {
  const id = detailId;
  if (!id) return;
  const picked = detailSelection.filter((f) => f.included).map((f) => f.index);
  if (picked.length === 0) {
    toast(t("En az bir dosya seçmelisin"), "error");
    return;
  }
  detailApply.disabled = true;
  try {
    await api.setTorrentFiles(id, picked);
    toast(tt`${picked.length} dosya seçildi`, "success");
    closeDetail();
  } catch (err) {
    toast(String(err), "error");
  } finally {
    detailApply.disabled = false;
  }
});
