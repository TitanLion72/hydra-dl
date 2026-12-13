// Güncelleme kararı mantığı — saf, yan etkisiz, bağımlılıksız.
//
// Neden ayrı dosya: kararlar (şerit gösterilsin mi, kurulum başarısız mı,
// yüzde kaç) ağdan ve arayüzden bağımsız test edilebilsin diye. `tools/
// test-updater.mjs` bu dosyayı node'un tip sıyırmasıyla doğrudan yükler;
// bu yüzden burada **hiç import yok**.

/** Depolama soyutlaması: tarayıcıda `localStorage` uyar. */
export type Storage = {
  getItem(k: string): string | null;
  setItem(k: string, v: string): void;
  removeItem(k: string): void;
};

/** Kullanıcının "Sonra" dediği sürüm. */
const SKIPPED_KEY = "hydra.update.skipped";
/** Kurulum başlatıldı ama tamamlanmadı işareti. */
const PENDING_KEY = "hydra.update.pending";
/** Son güncelleme kontrolünün sonucu (JSON). */
const LAST_CHECK_KEY = "hydra.update.lastCheck";
/** Hata metni üst sınırı: depolama ve ayar metni şişmesin. */
const MAX_ERROR_CHARS = 300;

/** Okuma; boş metin "işaret yok" sayılır. */
const read = (storage: Storage, key: string): string | null => {
  const value = storage.getItem(key);
  return value && value.length > 0 ? value : null;
};

export function readSkipped(storage: Storage): string | null {
  return read(storage, SKIPPED_KEY);
}

export function writeSkipped(storage: Storage, version: string): void {
  storage.setItem(SKIPPED_KEY, version);
}

/** "Atlananı göster": kayıt temizlenir, bir sonraki kontrolde şerit çıkar. */
export function clearSkipped(storage: Storage): void {
  storage.removeItem(SKIPPED_KEY);
}

export function readPending(storage: Storage): string | null {
  return read(storage, PENDING_KEY);
}

export function writePending(storage: Storage, version: string): void {
  storage.setItem(PENDING_KEY, version);
}

export function clearPending(storage: Storage): void {
  storage.removeItem(PENDING_KEY);
}

/** Şerit gösterilmeli mi? ("Sonra" denmiş sürüm için hayır.) */
export function shouldPrompt(version: string, skipped: string | null): boolean {
  if (!skipped) return true;
  return skipped !== version;
}

/** İndirme yüzdesi; toplam bilinmiyorsa null. Yuvarlanır, 0..100'e kırpılır. */
export function percent(downloaded: number, total: number | null): number | null {
  if (total === null || !Number.isFinite(total) || total <= 0) return null;
  if (!Number.isFinite(downloaded)) return null;
  const raw = Math.round((downloaded / total) * 100);
  if (raw < 0) return 0;
  if (raw > 100) return 100;
  return raw;
}

/**
 * İşaret varsa ve uygulama hâlâ işaretli sürümde değilse (yükseltme
 * gerçekleşmedi) kurulum başarısız sayılır. Sürüm işaretli sürüme ulaştıysa
 * `false` döner ve çağıran `clearPending` yapmalı.
 */
/** Son kontrolün sonucu: zaman damgası (epoch ms) + ne olduğu. */
export type LastCheckOutcome = "available" | "none" | "skipped" | "error";

export type LastCheck = {
  at: number;
  outcome: LastCheckOutcome;
  /** Bulunan sürüm (`available`/`skipped`); yoksa null. */
  version: string | null;
  /** Hata metni (`error`); yoksa null. */
  error: string | null;
  /** Kullanıcı düğmeyle mi istedi? (otomatik kontrol kapalıyken de çalışır) */
  manual: boolean;
};

const LAST_CHECK_OUTCOMES: ReadonlySet<string> = new Set([
  "available",
  "none",
  "skipped",
  "error",
]);

function cleanText(value: unknown, max: number): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed.slice(0, max) : null;
}

/**
 * Son kontrol kaydını yazar (saf olmayan tek nokta: verilen depolama).
 * Bozuk alanlar kırpılır; hata metni üst sınırı uygulanır.
 */
export function writeLastCheck(storage: Storage, record: LastCheck): void {
  const clean: LastCheck = {
    at: Number.isFinite(record.at) ? Math.floor(record.at) : 0,
    outcome: LAST_CHECK_OUTCOMES.has(record.outcome) ? record.outcome : "none",
    version: cleanText(record.version, 64),
    error: cleanText(record.error, MAX_ERROR_CHARS),
    manual: record.manual === true,
  };
  storage.setItem(LAST_CHECK_KEY, JSON.stringify(clean));
}

/** Son kontrol kaydını okur; kayıt yoksa/bozuksa null. */
export function readLastCheck(storage: Storage): LastCheck | null {
  const raw = storage.getItem(LAST_CHECK_KEY);
  if (!raw) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (typeof parsed !== "object" || parsed === null) return null;
  const value = parsed as Record<string, unknown>;
  if (typeof value.at !== "number" || !Number.isFinite(value.at)) return null;
  if (typeof value.outcome !== "string" || !LAST_CHECK_OUTCOMES.has(value.outcome)) return null;
  return {
    at: value.at,
    outcome: value.outcome as LastCheckOutcome,
    version: cleanText(value.version, 64),
    error: cleanText(value.error, MAX_ERROR_CHARS),
    manual: value.manual === true,
  };
}

export function installLooksFailed(pending: string | null, currentVersion: string): boolean {
  if (!pending) return false;
  return pending !== currentVersion;
}
