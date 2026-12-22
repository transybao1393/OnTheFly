import { defineConfig } from "vite";
// @ts-expect-error type error without @types/node package
import process from "node:process";
const host = process.env.TAURI_DEV_HOST;

// https://vite.dev/config/
export default defineConfig(() => ({
  // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
  //
  // 1. prevent Vite from obscuring rust errors
  clearScreen: false,
  // 2. tauri expects a fixed port, fail if that port is not available
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    watch: {
      // 3. tell Vite to ignore watching `src-tauri`, `crates` and Cargo's output
      ignored: ["**/src-tauri/**", "**/crates/**", "**/target/**"],
    },
  },
  build: {
    // The system webviews Tauri 2 can run on: WebView2 (Chromium) and WKWebView.
    target: ["chrome105", "safari15"],
    // No inline <style>/<script> and no preload polyfill script, so the strict CSP holds.
    modulePreload: { polyfill: false },
    assetsInlineLimit: 0,
    rollupOptions: {
      // Three pages: the bar (index.html), the settings window and the ghost-pointer overlay.
      input: {
        bar: "index.html",
        settings: "settings.html",
        overlay: "overlay.html",
      },
    },
  },
}));
