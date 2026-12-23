import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    // Fixed: tauri.conf.json names this address.
    port: 1420,
    strictPort: true,
    // The config schema lives in ../config.
    fs: { allow: [".."] },
    watch: { ignored: ["**/src-tauri/**"] },
  },
  test: { environment: "jsdom" },
});
