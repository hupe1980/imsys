import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import type { Plugin } from "vite";
import { defineConfig } from "vitest/config";

// `npm run dev` proxies to a running desk (`gwad ui 127.0.0.1:8080`), so the
// API, sign-in and the desk's mode come from gwad itself.
const gwad = process.env.GWAD_URL ?? "http://127.0.0.1:8080";
const proxy = { target: gwad, changeOrigin: true };

/** The component gallery, on the development server only: the build has one page, the desk. */
const gallery: Plugin = {
  name: "gallery",
  apply: "serve",
  configureServer(server) {
    server.middlewares.use((request, _response, next) => {
      if (request.url?.split("?")[0] === "/dev/gallery") request.url = "/gallery.html";
      next();
    });
  },
};

export default defineConfig({
  plugins: [react(), tailwindcss(), gallery],
  server: {
    proxy: { "/api": proxy, "/auth": proxy, "/desk.json": proxy },
  },
  build: {
    // gwad serves the build under the CSP `script-src 'self'`: no inline
    // scripts, and hashed file names under assets/ for immutable caching.
    assetsInlineLimit: 0,
    modulePreload: { polyfill: false },
    sourcemap: false,
    // One script: React Aria's dialog and menu share most of their code, so a split saves nothing.
    chunkSizeWarningLimit: 600,
  },
  test: {
    environment: "jsdom",
    setupFiles: ["src/test-setup.ts"],
    env: { TZ: "America/New_York" },
  },
});
