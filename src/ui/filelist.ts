/* Torrent dosya listesi (onay kutulu) — inceleme paneli ve detay paneli paylaşır. */
import type { TorrentFile } from "../api";
import { tt } from "../i18n";
import { escapeAttr, escapeHtml } from "./dom";
import { formatBytes } from "./format";

/** Dosya listesini onay kutulariyla cizer; secim degistikce `onChange` cagrilir. */
export function renderFileList(
  container: HTMLElement,
  files: TorrentFile[],
  onChange?: (files: TorrentFile[]) => void,
): void {
  /** Basligi secime gore gunceller. */
  const updateHead = (head: HTMLElement) => {
    const picked = files.filter((f) => f.included);
    const total = picked.reduce((sum, f) => sum + f.length, 0);
    const label = head.querySelector("strong");
    if (label) label.textContent = tt`${picked.length}/${files.length} dosya`;
    const amount = head.querySelector(".files-amount");
    if (amount) {
      amount.textContent =
        picked.length === files.length
          ? `· ${formatBytes(total)} (tümü)`
          : `· ${formatBytes(total)} seçili`;
    }
  };

  const head = document.createElement("div");
  head.className = "files-head";
  head.innerHTML = `<strong></strong><span class="files-amount"></span>
    <span class="files-actions">
      <button class="ghost" data-files="all" type="button">Tümü</button>
      <button class="ghost" data-files="none" type="button">Hiçbiri</button>
    </span>`;
  container.replaceChildren(head);
  updateHead(head);

  for (const file of files) {
    const row = document.createElement("label");
    row.className = `file-row${file.included ? " on" : ""}`;
    row.innerHTML = `
      <input type="checkbox" ${file.included ? "checked" : ""} />
      <span class="file-name" title="${escapeAttr(file.path)}">${escapeHtml(file.path)}</span>
      <span class="file-size">${formatBytes(file.length)}</span>`;
    const box = row.querySelector("input") as HTMLInputElement;
    box.addEventListener("change", () => {
      file.included = box.checked;
      row.classList.toggle("on", box.checked);
      updateHead(head);
      onChange?.(files);
    });
    container.append(row);
  }

  head.querySelector<HTMLButtonElement>('[data-files="all"]')?.addEventListener("click", () => {
    for (const file of files) file.included = true;
    renderFileList(container, files, onChange);
    onChange?.(files);
  });
  head.querySelector<HTMLButtonElement>('[data-files="none"]')?.addEventListener("click", () => {
    for (const file of files) file.included = false;
    renderFileList(container, files, onChange);
    onChange?.(files);
  });
}

/** Secili dosya indeksleri; hepsi seciliyse `undefined` (motor tumunu indirir). */
export function selectedIndexes(files: TorrentFile[]): number[] | undefined {
  const picked = files.filter((f) => f.included).map((f) => f.index);
  if (picked.length === 0 || picked.length === files.length) return undefined;
  return picked;
}
