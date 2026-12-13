// Güncelleme çalışma zamanı — `@tauri-apps/plugin-updater` sarmalayıcısı.
//
// Kararlar `updater-logic.ts`'te (saf, testli); burada yalnız eklenti, ağ ve
// arayüz bağlantısı var. Tauri dışında (düz tarayıcı, UI harness) eklenti
// yüklenemez ve her çağrı sessizce döner: tarayıcı asla patlamamalı.

import { getVersion } from "@tauri-apps/api/app";
import { check, type DownloadEvent, type Update } from "@tauri-apps/plugin-updater";
import { api } from "./api";
import {
  clearPending,
  clearSkipped,
  installLooksFailed,
  percent,
  readLastCheck,
  readPending,
  readSkipped,
  shouldPrompt,
  writeLastCheck,
  writePending,
  writeSkipped,
  type LastCheck,
  type Storage,
} from "./updater-logic";

/** Açılıştan sonra ilk kontrol gecikmesi (ms). Harness aynı değeri bekler. */
export const STARTUP_CHECK_DELAY_MS = 3000;
/** Açılış kontrolü hata verirse tek gecikmeli tekrar deneme (ms). */
export const RETRY_DELAY_MS = 60_000;

/** Kısa, kullanıcıya gösterilecek mesajlar (i18n anahtarı olarak da geçer). */
const DOWNLOAD_FAILED = "Güncelleme indirilemedi — internet bağlantını kontrol et";

/** Arayüzün güncelleme şeridi için bağladığı geri çağrılar. */
export type UpdaterHooks = {
  onAvailable(version: string, notes: string): void;
  onProgress(percent: number | null): void;
  onInstalling(): void;
  onError(message: string): void;
  onFailedBefore(pendingVersion: string): void;
  /**
   * Kontrol (ağ) hatası. Açılışta şerit ASLA zorla açılmaz; hata kayda
   * yazılır ve yalnız ayarlar/manuel denemede kullanıcıya gösterilir.
   */
  onCheckError?(message: string): void;
};

/**
 * `localStorage` sarmalayıcısı: gizli sekmede ya da kapalı depolamada
 * erişim hata atabilir; güncelleme yüzünden uygulama düşmesin.
 */
const storage: Storage = {
  getItem(key) {
    try {
      return window.localStorage.getItem(key);
    } catch {
      return null;
    }
  },
  setItem(key, value) {
    try {
      window.localStorage.setItem(key, value);
    } catch {
      // tercih kaydedilemedi; akış yine çalışır
    }
  },
  removeItem(key) {
    try {
      window.localStorage.removeItem(key);
    } catch {
      // sessiz
    }
  },
};

/** Son kontrolün bulduğu güncelleme; "Güncelle" düğmesi bunu kullanır. */
let available: Update | null = null;
/** Son kontrolün bağladığı arayüz; ilerleme/hata buraya gider. */
let hooks: UpdaterHooks | null = null;
/** Kurulum sürüyor mu? İkinci `installUpdate()` çağrısı erken döner. */
let installing = false;
/** Açılış hatasındaki tek seferlik gecikmeli tekrar planlandı mı? */
let retryScheduled = false;

/** `Update` kaynağını sessizce bırakır. */
async function closeQuietly(update: Update): Promise<void> {
  try {
    await update.close();
  } catch {
    // kaynak zaten bırakılmış olabilir
  }
}

/**
 * Çalışan uygulamanın sürümü; Tauri dışında `null`.
 *
 * **Neden `api.appInfo()` değil:** eklenti, sürümü `app.package_info().version`
 * üzerinden okur (bkz. `tauri-plugin-updater/src/updater.rs:228`), yani
 * `tauri.conf.json`'daki sürümü. Bizim `get_app_info` komutu ise
 * `env!("CARGO_PKG_VERSION")` kullanıyor (`src-tauri/src/commands.rs:168`).
 * İkisi ayrı kaynak; `Cargo.toml` ile `tauri.conf.json` sürümleri kayarsa
 * başarılı kurulum "tamamlanmadı" gibi görünürdü. Aynı kaynağı okumak için
 * `getVersion()` kullanıyoruz.
 */
async function currentVersion(): Promise<string | null> {
  try {
    return (await getVersion()) || null;
  } catch {
    return null;
  }
}

function recordLastCheck(record: LastCheck): LastCheck {
  writeLastCheck(storage, record);
  return record;
}

function errorMessage(err: unknown): string {
  return err instanceof Error && err.message ? err.message : String(err);
}

/**
 * Güncelleme kontrolü (açılışta sessiz; düğmeyle `manual`).
 *
 * Her sonuç (var/yok/atlandı/hata) son-kontrol kaydına yazılır; yollar
 * `main.ts`'ten bağımsız burada kalır. Ağ hatasında şerit açılmaz: hata
 * `onCheckError` ile bildirilir (şerit bunu yutar) ve ayarlarda görünür.
 * Açılış (manuel olmayan) hatasında **bir kez** 60 sn sonra tekrar denenir;
 * tekrar da hata verirse döngü yok, kurulum akışı etkilenmez.
 */
export async function checkForUpdate(
  consumer: UpdaterHooks,
  options?: { manual?: boolean },
): Promise<LastCheck> {
  hooks = consumer;
  const manual = options?.manual === true;
  const at = Date.now();

  let update: Update | null;
  try {
    update = await check();
  } catch (err) {
    const message = errorMessage(err);
    const record = recordLastCheck({
      at,
      outcome: "error",
      version: null,
      error: message,
      manual,
    });
    consumer.onCheckError?.(message);
    if (!manual && !retryScheduled) {
      retryScheduled = true;
      setTimeout(() => {
        // Tek seferlik deneme: manuel sayılır ki hata yine olursa ikinci
        // zamanlayıcı kurulmasın (sonsuz döngü yok).
        void checkForUpdate(consumer, { manual: true }).catch(() => {});
      }, RETRY_DELAY_MS);
    }
    return record;
  }
  if (!update) {
    available = null;
    return recordLastCheck({ at, outcome: "none", version: null, error: null, manual });
  }
  if (!shouldPrompt(update.version, readSkipped(storage))) {
    await closeQuietly(update);
    available = null;
    return recordLastCheck({
      at,
      outcome: "skipped",
      version: update.version,
      error: null,
      manual,
    });
  }

  available = update;
  const record = recordLastCheck({
    at,
    outcome: "available",
    version: update.version,
    error: null,
    manual,
  });
  consumer.onAvailable(update.version, update.body ?? "");
  return record;
}

/** Ayarlar düğmesi: kullanıcı açıkça bastı, otomatik kontrol kapalıyken de koşar. */
export async function manualCheckForUpdate(consumer: UpdaterHooks): Promise<LastCheck> {
  return checkForUpdate(consumer, { manual: true });
}

/** Ayarlar ekranı için son kontrol kaydı (yoksa null). */
export function getLastCheck(): LastCheck | null {
  return readLastCheck(storage);
}

/** Ayarlar ekranı için "Sonra" denilen sürüm (yoksa null). */
export function getSkippedVersion(): string | null {
  return readSkipped(storage);
}

/** "Atlananı göster": kaydı temizler; bir sonraki kontrolde şerit çıkar. */
export function clearSkippedVersion(): void {
  clearSkipped(storage);
}

/**
 * Şeritteki "Güncelle": indirir ve kurar.
 *
 * Kurulumdan **önce** `pending` işareti yazılır; uygulama yeniden açıldığında
 * `reportPendingFailure` işarete bakıp yükseltmenin gerçekleşip
 * gerçekleşmediğini anlar.
 */
export async function installUpdate(): Promise<void> {
  // Yeniden giriş koruması: iki tıklama/iki çağrı iki paralel kurulum
  // başlatmasın (ikinci `downloadAndInstall` ölü kaynakla uğraşırdı).
  if (installing) return;
  installing = true;
  try {
    await runInstall();
  } finally {
    installing = false;
  }
}

async function runInstall(): Promise<void> {
  if (!available) {
    // Önceki oturumdan kalan "tamamlanmadı" işareti olabilir: önce yeniden bak.
    if (!hooks) return;
    await checkForUpdate(hooks);
  }
  const update = available;
  if (!update) return;

  const consumer = hooks;

  // Şerit hemen "çalışıyor" görünsün: temiz kapanış duraklatmadan önce
  // ilerleme alanı temizlenir (yoksa eski yüzde donmuş gibi durur).
  consumer?.onProgress(null);

  // Kurulumdan **önce** temiz kapanış: çalışan indirmeler duraklatılır ve
  // durum kaydedilir (iptal değil — parçalar diskte kalır, yeni sürüm
  // açılışta kaldığı yerden devam eder). Temizlik başarısız olursa kurulum
  // yine denenir: bu adım yükseltmeyi engellememeli.
  try {
    await api.pauseAllForShutdown();
  } catch {
    // sessiz: kapanış temizliği yapılamadı ama güncelleme sürmeli
  }

  writePending(storage, update.version);

  let downloaded = 0;
  let total: number | null = null;
  const onEvent = (event: DownloadEvent) => {
    if (event.event === "Started") {
      total = typeof event.data.contentLength === "number" ? event.data.contentLength : null;
      consumer?.onProgress(percent(downloaded, total));
      return;
    }
    if (event.event === "Progress") {
      // Toplam boyut yalnız `Started` olayında gelir; yoksa yüzde bilinmez.
      downloaded += event.data.chunkLength;
      consumer?.onProgress(percent(downloaded, total));
      return;
    }
    // Finished: indirme bitti, kurulum başlıyor (uygulama yeniden açılır).
    consumer?.onProgress(percent(downloaded, total));
    consumer?.onInstalling();
  };

  try {
    await update.downloadAndInstall(onEvent);
  } catch {
    // İndirme/kurulum tamamlanmadı: kapanış kilidini aç, kapanışın kuyruğa
    // aldığı işleri ve duraklattığı torrent'leri geri başlat — uygulama
    // "Güncelle"ye basılmadan önceki hâline dönsün. Kurtarma başarısız olsa
    // bile hata mesajını göstermeliyiz, bu yüzden hata yutuluyor.
    await api.cancelShutdown().catch(() => {});
    // Kullanıcıya hemen söyle, işareti temizle ki bir sonraki açılışta aynı
    // hata ikinci kez gösterilmesin.
    clearPending(storage);
    consumer?.onError(DOWNLOAD_FAILED);
  } finally {
    // `close()` kaynağı bırakır; `available` hâlâ o ölü kaynağı gösterirse
    // "Yeniden dene" serbest bırakılmış rid ile kurulum denemeye çalışıp
    // sonsuza dek başarısız olur. Bu yüzden her denemeden sonra sıfırla:
    // yeniden deneme `check()` ile taze bir kaynak alır. (Zaten yeniden
    // başlatılan süreçte de bu modül durumu sıfırdan kurulur.)
    available = null;
    await closeQuietly(update);
  }
}

/**
 * "Sonra": bu sürüm için bir daha sorulmasın.
 *
 * Sunulan kaynak da bırakılır: kullanıcı bu sürümü istemedi, `Update`
 * nesnesinin tuttuğu Rust tarafı rid açık kalmasın.
 */
export function skipVersion(version: string): void {
  writeSkipped(storage, version);
  if (available?.version === version) {
    const stale = available;
    available = null;
    void closeQuietly(stale);
  }
}

/**
 * Açılışta yarım kalan kurulumu bildirir.
 *
 * İşaret varsa ve çalışan sürüm hâlâ işaretli sürüm değilse yükseltme
 * gerçekleşmemiştir → şerit "Güncelleme tamamlanmadı" der. Sürüm işaretle
 * eşleşiyorsa yükseltme başarılıdır → işaret silinir.
 */
export function reportPendingFailure(consumer: UpdaterHooks): void {
  const pending = readPending(storage);
  if (!pending) return;

  hooks = consumer;
  void (async () => {
    const version = await currentVersion();
    // Sürüm okunamıyorsa (tarayıcı) karar veremeyiz; işareti bırak.
    if (version === null) return;
    if (installLooksFailed(pending, version)) consumer.onFailedBefore(pending);
    else clearPending(storage);
  })().catch(() => {
    // sessiz: açılış akışını asla düşürme
  });
}
