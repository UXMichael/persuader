import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [react()],
  // @uxmichael/glut is used from its source and must share the React of the app.
  resolve: { dedupe: ["react", "react-dom"] },
  clearScreen: false,
  // Small fonts stay files: the CSP allows no fonts in data: addresses.
  build: { assetsInlineLimit: 0 },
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
