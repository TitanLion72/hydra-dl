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
let detailId: string | null = null;
let detailSelection: TorrentFile[] = [];
let detailCloseTimer: ReturnType<typeof setTimeout> | null = null;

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

export function openDetail(item: Download) {
  detailId = item.id;
  detailTitle.textContent = item.filename;
  detailSub.textContent = hostOf(item.url);
  renderDetailMeta(item);

  // Dosya secimi yalniz torrent'te ve liste geldiyse.
  const hasFiles = item.kind === "torrent" && Boolean(item.torrentFiles?.length);
  detailFilesWrap.hidden = !hasFiles;
  detailApply.hidden = !hasFiles;
  if (hasFiles) {
    detailSelection = item.torrentFiles!.map((f) => ({ ...f }));
    renderFileList(detailFiles, detailSelection);
  } else {
    detailSelection = [];
    detailFiles.replaceChildren();
  }

  detailPanel.hidden = false;
  if (detailCloseTimer) {
    clearTimeout(detailCloseTimer);
    detailCloseTimer = null;
  }
  requestAnimationFrame(() => detailPanel.classList.add("open"));
  $("#detail-close").focus();
}

export function closeDetail() {
  if (detailPanel.hidden) return;
  detailPanel.classList.remove("open");
  detailCloseTimer = setTimeout(() => {
    detailPanel.hidden = true;
    detailCloseTimer = null;
  }, 200);
  detailId = null;
}

/** Panel acik mi? (Esc yonlendirmesi icin) */
export function detailIsOpen(): boolean {
  return !detailPanel.hidden;
}

$("#detail-close").addEventListener("click", closeDetail);

detailApply.addEventListener("click", async () => {
  const id = detailId;
  if (!id) return;
  const picked = detailSelection.filter((f) => f.included).map((f) => f.index);
  if (picked.length === 0) {
    toast("En az bir dosya seçmelisin", "error");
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
