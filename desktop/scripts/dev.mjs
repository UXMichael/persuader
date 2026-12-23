// Runs before `pnpm tauri dev`: starts the development server and builds the
// CLI, because the app runs `target/debug/persuader` as its agent. Without
// this the app would keep using the CLI of the last `cargo build`, however old.
//
// Both run at the same time: Tauri gives up when the server takes too long.
// The app still starts after the CLI is built, because its own build waits for
// Cargo's lock.
import { spawn } from "node:child_process";
import { resolve } from "node:path";

const desktop = resolve(import.meta.dirname, "..");
const root = resolve(desktop, "..");

const outdated = (reason) =>
  console.error(
    `\nThe persuader CLI was not built (${reason}). The app uses the last one that was, if any.\n`,
  );
spawn("cargo", ["build", "--bin", "persuader"], { cwd: root, stdio: "inherit" })
  .on("error", (error) => outdated(error.message))
  .on("exit", (code) => code !== 0 && outdated(`cargo ended with ${code}`));

const vite = resolve(desktop, "node_modules", "vite", "bin", "vite.js");
spawn(process.execPath, [vite], { cwd: desktop, stdio: "inherit" }).on("exit", (code) =>
  process.exit(code ?? 1),
);
