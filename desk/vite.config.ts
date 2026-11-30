import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

// `npm run dev` proxies to a running desk (`gwad ui 127.0.0.1:8080`), so the
// API, sign-in and the desk's mode come from gwad itself.
const gwad = process.env.GWAD_URL ?? "http://127.0.0.1:8080";
const proxy = { target: gwad, changeOrigin: true };

export default defineConfig({
  plugins: [react(), tailwindcss()],
  server: {
    proxy: { "/api": proxy, "/auth": proxy, "/desk.json": proxy },
  },
  build: {
    // gwad serves the build under the CSP `script-src 'self'`: no inline
    // scripts, and hashed file names under assets/ for immutable caching.
    assetsInlineLimit: 0,
    modulePreload: { polyfill: false },
    sourcemap: false,
  },
  test: {
    environment: "jsdom",
    setupFiles: ["src/test-setup.ts"],
    env: { TZ: "America/New_York" },
  },
});
