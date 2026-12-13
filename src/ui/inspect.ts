/* İnceleme paneli (format / kalite seçimi). `main.ts`'ten ayrıldı; davranış aynı.
   Dış bağımlılıklar `initInspect` ile verilir (oturum klasörü, URL alanı, klasör seçici). */
import {
  api,
  type AddOptionsResult,
  type ProbeResult,
  type TorrentFile,
  type TorrentListing,
} from "../api";
import { t, tt } from "../i18n";
import { $, escapeAttr, escapeHtml } from "./dom";
import { renderFileList, selectedIndexes } from "./filelist";
import { formatBytes, formatDuration, kindLabel, shortenUrl } from "./format";
import { hostOf } from "./rows";
import { closeModal, openModal } from "./modal";
import { toast } from "./toast";

export interface InspectDeps {
  getSessionDir(): string | null;
  getFallbackDir(): string;
  clearUrl(): void;
  pickDir(): Promise<boolean>;
  /**
   * Ekleme çubuğundaki indirme-başı seçenekler. Bağlı değilse (ya da sonuçta
   * hata varsa) İndir ya hiç seçenek göndermez ya da hatada durur — panel
   * açıkken çubukta geçersiz başlık yazmak sessizce yutulmaz.
   */
  getOptions?(): AddOptionsResult | undefined;
}

let deps: InspectDeps | null = null;

const probeSheet = $<HTMLElement>("#probe-sheet");
const probeTitle = $("#probe-title");
const probeSub = $("#probe-sub");
const probeSummary = $("#probe-summary");
const probeFormats = $("#probe-formats");
const probeExtra = $("#probe-extra");
const probeFilename = $<HTMLInputElement>("#probe-filename");
const probeDir = $<HTMLInputElement>("#probe-dir");
const probeFilesBox = $<HTMLElement>("#probe-files");
const overlay = $("#overlay");

let probeState: ProbeResult | null = null;
let probeSelected: string | null = null;
/** Probe edilen torrent'in dosya listesi ve secimi. */
let probeFiles: TorrentFile[] | null = null;
/**
 * Torrent dosya listesinin durumu. `probeFiles === null` tek başına doğruluk
 * kaynağı değildir: "henüz yüklenmedi" ile "hepsi seçildi" aynı `undefined`
 * değerine iniyordu ve İndir, liste gelmeden tüm torrent'i indirebiliyordu.
 * İndir düğmesi yalnız `loaded` iken etkindir.
 */
type ProbeFilesState = "none" | "loading" | "loaded" | "error" | "empty";
let probeFilesState: ProbeFilesState = "none";
let probeFilesToken = 0;

const probeDownloadBtn = $<HTMLButtonElement>("#probe-download");

/** Torrent'te liste `loaded` olmadan İndir kapalı; torrent dışı türde açık. */
function syncProbeDownload() {
  probeDownloadBtn.disabled =
    probeState?.kind === "torrent" && probeFilesState !== "loaded";
}
let probeCloseTimer: ReturnType<typeof setTimeout> | null = null;

export function closeProbe() {
  closeModal(probeSheet);
  probeSheet.classList.remove("open");
  probeCloseTimer = setTimeout(() => {
    probeSheet.hidden = true;
    probeCloseTimer = null;
  }, 200);
  overlay.hidden = true;
}

/** Panel açık mı? (Esc yönlendirmesi için) */
export function probeIsOpen(): boolean {
  return !probeSheet.hidden;
}

/** İnceleme panelindeki klasör alanını tazeler (alan yalan söylemesin). */
export function syncProbeDir(value: string) {
  probeDir.value = value;
}

export function openProbe(result: ProbeResult, opener: HTMLElement | null = null) {
  probeState = result;
  probeSelected = result.formats[0]?.id ?? null;
  probeTitle.textContent = result.title || t("İndirme seçenekleri");
  probeSub.textContent = hostOf(result.finalUrl || result.url);
  probeFilename.value = result.filename ?? "";
  probeDir.value = deps?.getSessionDir() ?? deps?.getFallbackDir() ?? "";

  const bits: string[] = [];
  if (result.size) bits.push(formatBytes(result.size));
  if (result.kind) bits.push(kindLabel(result.kind));
  if (result.resumable) bits.push("devam ettirilebilir");
  if (result.durationSecs) bits.push(formatDuration(result.durationSecs));
  probeSummary.textContent = bits.join(" · ");
  probeSummary.hidden = bits.length === 0;

  const rows: string[] = [];
  for (const format of result.formats) {
    const checked = format.id === probeSelected ? "checked" : "";
    rows.push(
      `<label class="format-row${checked ? " selected" : ""}">
        <input type="radio" name="probe-format" value="${escapeAttr(format.id)}" ${checked} />
        <span class="format-label">${escapeHtml(format.label)}</span>
        ${format.note ? `<span class="format-note">${escapeHtml(format.note)}</span>` : ""}
      </label>`,
    );
  }
  if (rows.length === 0) {
    rows.push(
      `<p class="hint">${
        result.kind === "torrent"
          ? "Torrent tek parça olarak iner; hangi dosyaların ineceğini aşağıdan seçersin."
          : "Bu bağlantı için kalite listesi yok; dosya olduğu gibi indirilecek."
      }</p>`,
    );
  }
  probeFormats.innerHTML = rows.join("");

  const extra: string[] = [];
  if (result.candidates.length > 1) {
    extra.push(
      `<details class="candidates"><summary>Diğer kaynaklar (${result.candidates.length})</summary>${result.candidates
        .map(
          (candidate) =>
            `<div class="candidate"><span>${escapeHtml(candidate.label)}</span><code title="${escapeAttr(candidate.url)}">${escapeHtml(shortenUrl(candidate.url))}</code></div>`,
        )
        .join("")}</details>`,
    );
  }
  for (const warning of result.warnings) {
    extra.push(`<p class="hint warn">${escapeHtml(warning)}</p>`);
  }
  if (result.needsYtdlp) {
    extra.push(`<p class="hint">Kalite listesi yt-dlp'den alındı.</p>`);
  }
  probeExtra.innerHTML = extra.join("");

  // Torrent: dosya listesi ve secim (arka planda getirilir).
  probeFiles = null;
  const token = ++probeFilesToken;
  if (result.kind === "torrent") {
    probeFilesState = "loading";
    probeFilesBox.hidden = false;
    probeFilesBox.innerHTML = `<p class="hint">${escapeHtml(t("Torrent dosyaları okunuyor… (magnet ise peer beklenir)"))}</p>`;
    void loadTorrentFiles(result.url, token);
  } else {
    probeFilesState = "none";
    probeFilesBox.hidden = true;
    probeFilesBox.replaceChildren();
  }
  syncProbeDownload();

  probeSheet.hidden = false;
  overlay.hidden = false;
  if (probeCloseTimer) {
    clearTimeout(probeCloseTimer);
    probeCloseTimer = null;
  }
  requestAnimationFrame(() => probeSheet.classList.add("open"));
  openModal(probeSheet, opener);
}

/** Probe penceresi icin torrent dosya listesini getirir. */
async function loadTorrentFiles(source: string, token: number) {
  try {
    const listing: TorrentListing = await api.listTorrentFiles(source);
    if (token !== probeFilesToken) return;
    probeFiles = listing.files;
    if (listing.files.length === 0) {
      probeFilesState = "empty";
      probeFilesBox.hidden = false;
      probeFilesBox.innerHTML = `<p class="hint warn">${escapeHtml(t("Torrent'te indirilecek dosya bulunamadı; İndir kapalı."))}</p>`;
      syncProbeDownload();
      return;
    }
    probeFilesState = "loaded";
    syncProbeDownload();
    if (probeState?.kind === "torrent") {
      const newTotal = listing.files.reduce((sum, f) => sum + f.length, 0);
      const bits: string[] = [];
      if (newTotal) bits.push(formatBytes(newTotal));
      bits.push(`${listing.files.length} dosya`);
      bits.push("torrent");
      if (probeState.resumable) bits.push("devam ettirilebilir");
      probeSummary.textContent = bits.join(" · ");
      probeSummary.hidden = false;
      if (listing.name) probeTitle.textContent = listing.name;
      if (!probeFilename.value.trim()) probeFilename.value = listing.name;
    }
    renderFileList(probeFilesBox, listing.files);
  } catch (err) {
    if (token !== probeFilesToken) return;
    probeFilesState = "error";
    probeFilesBox.hidden = false;
    probeFilesBox.innerHTML = `<p class="hint warn">${escapeHtml(tt`Dosya listesi alınamadı: ${String(err)}`)}</p><p class="hint warn">${escapeHtml(t("Dosya listesi alınamadığı için İndir kapalı."))}</p>`;
    syncProbeDownload();
  }
}

/** Olay dinleyicilerini bir kez kurar (main.ts bir kez çağırır). */
export function initInspect(d: InspectDeps) {
  deps = d;

  probeFormats.addEventListener("change", (event) => {
    const input = event.target as HTMLInputElement;
    if (input.name !== "probe-format") return;
    probeSelected = input.value;
    for (const row of probeFormats.querySelectorAll(".format-row")) {
      row.classList.toggle("selected", row.contains(input));
    }
  });

  $("#probe-close").addEventListener("click", closeProbe);
  $("#probe-cancel").addEventListener("click", closeProbe);
  $("#probe-dir-change").addEventListener("click", () => void deps?.pickDir());

  $("#probe-download").addEventListener("click", async () => {
    if (!probeState) return;
    // Savunma derinliği: düğme görsel olarak kapalı olsa da erken çıkış.
    // `files=undefined` yalnız "loaded ve hepsi seçili" durumunda gönderilir;
    // liste yüklenmeden/hata/boş iken motorun tümünü indirmesi engellenir.
    if (probeState.kind === "torrent" && probeFilesState !== "loaded") {
      toast(t("Dosya listesi yüklenmeden indirilemez"), "error");
      return;
    }
    const button = $<HTMLButtonElement>("#probe-download");
    button.disabled = true;
    try {
      const format = probeSelected;
      let files: number[] | undefined;
      if (probeState.kind === "torrent") {
        if (!probeFiles || probeFiles.length === 0) {
          toast(t("Dosya listesi yüklenmeden indirilemez"), "error");
          return;
        }
        if (probeFiles.every((f) => !f.included)) {
          toast("En az bir dosya seçmelisin", "error");
          return;
        }
        files = selectedIndexes(probeFiles);
      }
      // Ekleme çubuğundaki indirme-başı seçenekler de buradan gitsin;
      // geçersiz alan (ör. bozuk başlık satırı) gönderimi durdurur.
      const optResult = deps?.getOptions?.();
      if (optResult?.error) {
        toast(optResult.error, "error");
        return;
      }
      await api.add({
        url: probeState.url,
        filename: probeFilename.value.trim() || undefined,
        // HLS/DASH kendi motorumuzla indirilir (yt-dlp yoluna sapmasın):
        // HLS'te seçili format bir varyant adresidir ve motor doğrudan onu
        // indirir; seçim yoksa gönderilmez, motor en yüksek varyantı seçer.
        // DASH'te temsil seçimi henüz yok, `format` aynen gönderilmez.
        // Eski yapay kimlikler ("hls"/"direct") de gönderilmez.
        media: probeState.kind === "media" ? true : undefined,
        format:
          probeState.kind === "dash"
            ? undefined
            : format && format !== "direct" && format !== "hls"
              ? format
              : undefined,
        files,
        dir: deps?.getSessionDir() ?? undefined,
        ...(optResult?.options ?? {}),
      });
      toast(files ? tt`${files.length} dosya indirilecek` : t("Kuyruğa eklendi"), "success");
      closeProbe();
      deps?.clearUrl();
    } catch (err) {
      toast(String(err), "error");
    } finally {
      syncProbeDownload();
    }
  });
}
