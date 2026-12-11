/* Yakalama durumu göstergesi (üst bar + alt bilgi). `main.ts`'ten ayrıldı. */
import type { AppInfo } from "../api";
import { t } from "../i18n";
import { $ } from "./dom";

const capturePill = $<HTMLButtonElement>("#capture-pill");
const captureDot = $("#capture-dot");
const captureLabel = $("#capture-label");
const captureFooter = $("#capture-footer");

function captureText(state: { enabled: boolean; running: boolean; url: string | null }): string {
  if (!state.enabled) return "yakalama kapalı";
  if (!state.running) return "yakalama bekliyor";
  return `yakalama :${state.url?.split(":").pop() ?? ""}`;
}

export function updateCapture(info: AppInfo | null) {
  if (!info) return;
  const state = info.capture;
  captureDot.className = `status-dot ${state.running ? "on" : state.enabled ? "warn" : "off"}`;
  captureLabel.textContent = captureText(state);
  captureFooter.textContent = state.running && state.url ? `Eklenti: ${state.url}/add` : "";
  capturePill.title = state.url ? `${state.url}/health` : t("Yakalama sunucusu kapalı");
}
