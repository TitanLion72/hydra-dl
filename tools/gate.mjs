// Kalite kapisi: tum kontrolleri TEK komutta kosar; biri kirmiziyken exit 1.
//
// Kullanim:
//   node tools/gate.mjs            # tam kapı (tarayıcı harness'ları dahil)
//   node tools/gate.mjs --quick    # CI modu: tarayıcı gerektiren adımlar atlanır
//   node tools/gate.mjs --list     # adımları listele, hiçbirini koşma
//
// Kural: iş "bitti" sayılmazsa kapı yeşil olmak zorunda — bu betik
// AGENTS.md "Bitiş tanımı"ndaki komutların tek kaynağıdır; CI da aynısını
// `--quick` ile koşar (bkz. .github/workflows/ci.yml). Yeni kontrol
// eklenecekse buraya adım olarak girer, CI otomatik alır.
import { spawn } from "node:child_process";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const NPM = process.platform === "win32" ? "npm.cmd" : "npm";
const CARGO_TOML = path.join("src-tauri", "Cargo.toml");

/** Adım: { label, cmd, args, quick } — quick=false ise --quick'te atlanır. */
const STEPS = [
  { label: "cargo fmt --check", cmd: "cargo", args: ["fmt", "--manifest-path", CARGO_TOML, "--check"], quick: true },
  { label: "clippy -D warnings", cmd: "cargo", args: ["clippy", "--manifest-path", CARGO_TOML, "--all-targets", "--", "-D warnings"], quick: true },
  { label: "cargo test", cmd: "cargo", args: ["test", "--manifest-path", CARGO_TOML], quick: true },
  { label: "npm run build (tsc + vite)", cmd: NPM, args: ["run", "build"], quick: true },
  { label: "security-check", cmd: "node", args: ["tools/security-check.mjs"], quick: true },
  { label: "audit-i18n", cmd: "node", args: ["tools/audit-i18n.mjs"], quick: true },
  { label: "test-i18n", cmd: "node", args: ["tools/test-i18n.mjs"], quick: true },
  { label: "test-links", cmd: "node", args: ["tools/test-links.mjs"], quick: true },
  { label: "test-virtual", cmd: "node", args: ["tools/test-virtual.mjs"], quick: true },
  { label: "test-schedule", cmd: "node", args: ["tools/test-schedule.mjs"], quick: true },
  { label: "test-updater", cmd: "node", args: ["tools/test-updater.mjs"], quick: true },
  // test-extension, build/extensions/* paketlerinin varlığını da denetler;
  // taze checkout'ta (CI) önce üretmek gerekir (yerelde artık dosya vardı).
  { label: "npm run build:ext (eklenti paketleri)", cmd: NPM, args: ["run", "build:ext"], quick: true },
  { label: "test-extension", cmd: "node", args: ["tools/test-extension.mjs"], quick: true },
  { label: "web-ui-check (tarayıcı)", cmd: "node", args: ["tools/web-ui-check.mjs"], quick: false },
  { label: "ui-harness (tarayıcı)", cmd: "node", args: ["tools/ui-harness/run.mjs"], quick: false },
];

const args = process.argv.slice(2);
const quick = args.includes("--quick");
const listOnly = args.includes("--list");

function run(step) {
  return new Promise((resolve) => {
    const started = Date.now();
    const child = spawn(step.cmd, step.args, {
      cwd: ROOT,
      stdio: ["ignore", "pipe", "pipe"],
      shell: process.platform === "win32" && step.cmd.endsWith(".cmd"),
    });
    let tail = "";
    const collect = (chunk) => {
      tail += chunk.toString();
      if (tail.length > 8192) tail = tail.slice(-8192);
    };
    child.stdout.on("data", collect);
    child.stderr.on("data", collect);
    child.on("error", (err) => {
      resolve({ step, ok: false, ms: Date.now() - started, tail: tail + String(err) });
    });
    child.on("exit", (code) => {
      resolve({ step, ok: code === 0, ms: Date.now() - started, tail });
    });
  });
}

async function main() {
  const selected = STEPS.filter((s) => !quick || s.quick);
  console.log(`[gate] ${selected.length} adım${quick ? " (--quick)" : ""}`);
  if (listOnly) {
    for (const s of selected) console.log(`  - ${s.label}  [${s.cmd} ${s.args.join(" ")}]`);
    for (const s of STEPS.filter((s) => !selected.includes(s))) {
      console.log(`  - ${s.label}  (atlanır${quick ? " --quick" : ""})`);
    }
    return 0;
  }

  const results = [];
  for (const step of selected) {
    process.stdout.write(`[gate] koşuyor: ${step.label} ... `);
    const r = await run(step);
    results.push(r);
    console.log(r.ok ? `OK (${(r.ms / 1000).toFixed(1)} sn)` : `FAIL (${(r.ms / 1000).toFixed(1)} sn; ayrıntı aşağıda)`);
    if (!r.ok) {
      const lines = r.tail.trim().split("\n").slice(-25);
      console.log(lines.map((l) => `    ${l}`).join("\n"));
    }
  }

  console.log("\n[gate] özet:");
  let failed = 0;
  for (const r of results) {
    if (!r.ok) failed++;
    console.log(`  ${r.ok ? "OK  " : "FAIL"} ${r.step.label} (${(r.ms / 1000).toFixed(1)} sn)`);
  }
  console.log(
    failed === 0
      ? `\n[gate] SONUC: PASS (${results.length}/${results.length})`
      : `\n[gate] SONUC: FAIL (${failed}/${results.length} adım kırmızı)`,
  );
  return failed === 0 ? 0 : 1;
}

process.exit(await main());
