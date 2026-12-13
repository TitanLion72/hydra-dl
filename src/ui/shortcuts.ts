/* Klavye kısayolları ve Esc yönlendirmesi. `main.ts`'ten ayrıldı; davranış aynı. */
import type { Download } from "../api";
import { $ } from "./dom";
import { bulkIsOpen, closeBulk, openBulk } from "./bulk";
import { closeOptions, optionsIsOpen } from "./addbar";
import { closeDetail, detailIsOpen } from "./detail";
import { closeProbe, probeIsOpen } from "./inspect";
import { resetRows, syncRowChecks } from "./list";
import { renderSelectionBar } from "./selection";
import { closeSettings, openSettings } from "./settings";
import { clearQuery, render, visibleDownloads } from "./toolbar";

export interface ShortcutsDeps {
  getDownloads(): Download[];
  selection: Set<string>;
  probeAndOpen(): void;
}

const searchInput = $<HTMLInputElement>("#search-input");
const urlInput = $<HTMLInputElement>("#url-input");
const drawer = $<HTMLElement>("#settings-drawer");

/** Olay dinleyicisini bir kez kurar (main.ts bir kez çağırır). */
export function initShortcuts(deps: ShortcutsDeps) {
  window.addEventListener("keydown", (event) => {
    const target = event.target as HTMLElement | null;
    const typing =
      target instanceof HTMLInputElement ||
      target instanceof HTMLTextAreaElement ||
      target?.isContentEditable === true;

    if (event.key === "Escape") {
      // Pencereler `closeBulk`/`closeProbe` üzerinden kapanır; ikisi de
      // `closeModal` çağırır (odak açan öğeye döner, `inert` kalkar).
      if (bulkIsOpen()) {
        closeBulk();
        return;
      }
      if (probeIsOpen()) {
        closeProbe();
        return;
      }
      if (detailIsOpen()) {
        closeDetail();
        return;
      }
      if (!drawer.hidden) closeSettings();
      if (optionsIsOpen()) {
        closeOptions();
        return;
      }
      if (document.activeElement === searchInput && searchInput.value.length > 0) {
        searchInput.value = "";
        clearQuery();
        resetRows();
        render();
      }
    }
    // Ctrl+F ya da tek başına "/" → geçmişte arama kutusuna git.
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "f") {
      event.preventDefault();
      searchInput.focus();
      searchInput.select();
      return;
    }
    if (event.key === "/" && !typing) {
      event.preventDefault();
      searchInput.focus();
      return;
    }
    if ((event.ctrlKey || event.metaKey) && event.key === "Enter") {
      event.preventDefault();
      deps.probeAndOpen();
    }
    if ((event.ctrlKey || event.metaKey) && (event.key === "," || event.key === "ö")) {
      event.preventDefault();
      void openSettings();
    }
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "l") {
      event.preventDefault();
      urlInput.focus();
      urlInput.select();
    }
    // Ctrl+A (yazı alanında değilken) → görünen tüm kayıtları seç.
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "a" && !typing) {
      event.preventDefault();
      for (const item of visibleDownloads()) deps.selection.add(item.id);
      syncRowChecks(deps.selection);
      renderSelectionBar(deps.getDownloads, deps.selection);
    }
    // Toplu içe aktarma: Ctrl+Shift+V (panoda liste varsa pencere hazır gelir).
    if ((event.ctrlKey || event.metaKey) && event.shiftKey && event.key.toLowerCase() === "v") {
      event.preventDefault();
      void (async () => {
        let text = "";
        try {
          text = await navigator.clipboard.readText();
        } catch {
          text = "";
        }
        openBulk(text);
      })();
    }
  });
}
