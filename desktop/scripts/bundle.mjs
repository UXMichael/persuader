// Builds the installers with the CLI inside: `pnpm bundle`.
//
// Tauri expects the CLI as `binaries/persuader-<target>` and fails without it,
// so this is configured in tauri.bundle.conf.json, which only this script uses:
// `pnpm tauri dev`, `build` and `cargo test` work without a bundled CLI.
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import { join, resolve } from "node:path";

const desktop = resolve(import.meta.dirname, "..");
const root = resolve(desktop, "..");
const windows = process.platform === "win32";
const run = (program, args, cwd) => execFileSync(program, args, { cwd, stdio: "inherit" });

// MSI needs a second tool and offers nothing more here.
const targets = { win32: "nsis", darwin: "dmg", linux: "deb,appimage" }[process.platform];
if (!targets) throw new Error(`no installer for ${process.platform}`);

const version = execFileSync("rustc", ["-vV"], { encoding: "utf8" });
const host = /^host: (.+)$/m.exec(version)[1].trim();

run("cargo", ["build", "--release", "--bin", "persuader"], root);
const metadata = execFileSync("cargo", ["metadata", "--format-version", "1", "--no-deps"], {
  cwd: root,
  encoding: "utf8",
  maxBuffer: 1 << 26,
});
const suffix = windows ? ".exe" : "";
const binaries = join(desktop, "src-tauri", "binaries");
mkdirSync(binaries, { recursive: true });
copyFileSync(
  join(JSON.parse(metadata).target_directory, "release", `persuader${suffix}`),
  join(binaries, `persuader-${host}${suffix}`),
);

const tauri = join(desktop, "node_modules", "@tauri-apps", "cli", "tauri.js");
const config = join("src-tauri", "tauri.bundle.conf.json");
run(process.execPath, [tauri, "build", "--bundles", targets, "--config", config], desktop);
