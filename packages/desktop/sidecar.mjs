// Build the `sumo` CLI and stage it as the desktop app's bundled
// command-line tool: crates/desktop/binaries/sumo-<target triple>, the name
// Tauri's `bundle.externalBin` expects. The target is the one Tauri is
// building for (TAURI_ENV_TARGET_TRIPLE, set for its before-build hook),
// else this machine's. Windows gets the release workflow's feature set
// (no embedded Vampire).
import { execFileSync } from "node:child_process";
import { chmodSync, copyFileSync, mkdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join } from "node:path";

const root = fileURLToPath(new URL("../..", import.meta.url));
const host = /host: (\S+)/.exec(
  execFileSync("rustc", ["-vV"], { encoding: "utf8" }),
)[1];
const triple = process.env.TAURI_ENV_TARGET_TRIPLE || host;
const windows = triple.includes("windows");
const exe = windows ? "sumo.exe" : "sumo";

const args = ["build", "-p", "sigmakee", "--release", "--locked"];
if (triple !== host) args.push("--target", triple);
if (windows)
  args.push("--no-default-features", "--features", "ask,parallel,alloc-mi");
execFileSync("cargo", args, { cwd: root, stdio: "inherit" });

const built = join(
  root,
  "target",
  ...(triple === host ? [] : [triple]),
  "release",
  exe,
);
const dir = join(root, "crates", "desktop", "binaries");
const staged = join(dir, windows ? `sumo-${triple}.exe` : `sumo-${triple}`);
mkdirSync(dir, { recursive: true });
copyFileSync(built, staged);
chmodSync(staged, 0o755);
console.log(`staged ${staged}`);
