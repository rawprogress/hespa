/// <reference types="vitest/config" />
import fs from "node:fs";
import path from "node:path";
import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

const outDir = path.resolve(__dirname, "../assets");

/** Daemon the dev server proxies to (`HESPA_DEV_DAEMON=127.0.0.1:17666 pnpm dev` for a
 * scratch daemon); defaults to the standard local port. */
const devDaemon = process.env.HESPA_DEV_DAEMON || "127.0.0.1:7420";
const chunksDir = path.join(outDir, "chunks");

/** Radix UI primitives and the helpers they bundle (positioning, scroll lock, focus). */
const RADIX_PACKAGES =
  /node_modules\/(\.pnpm\/[^/]+\/node_modules\/)?(@radix-ui|@floating-ui|react-remove-scroll|react-remove-scroll-bar|react-style-singleton|use-callback-ref|use-sidecar|aria-hidden|get-nonce|detect-node-es|tslib)\//;

/** Large third-party packages get their own long-lived chunks (stable across app updates);
 * everything else is placed by Rollup next to the code that uses it (e.g. `cmdk` in the
 * command palette chunk, tree-shaken `lucide-react` icons in the views that draw them). */
function vendorChunk(id: string): string | undefined {
  if (!id.includes("node_modules")) return undefined;
  if (/node_modules\/(\.pnpm\/[^/]+\/node_modules\/)?(react|react-dom|scheduler)\//.test(id)) {
    return "vendor-react";
  }
  if (RADIX_PACKAGES.test(id)) return "vendor-radix";
  return undefined;
}

export default defineConfig({
  plugins: [
    react(),
    tailwindcss(),
    {
      // `emptyOutDir` stays off (assets/ also holds sw.js, icons and the manifest), so drop
      // the previous build's hashed chunks before writing the new ones.
      name: "hespa-clean-chunks",
      apply: "build",
      buildStart() {
        fs.rmSync(chunksDir, { recursive: true, force: true });
      },
    },
  ],
  resolve: {
    alias: {
      "@": path.resolve(__dirname, "./src"),
    },
  },
  build: {
    outDir,
    emptyOutDir: false,
    sourcemap: false,
    cssCodeSplit: false,
    assetsInlineLimit: 0,
    rollupOptions: {
      output: {
        // The entry keeps its fixed name (index.html and the service worker load
        // `/app.js`); lazy views/dialogs and vendor code go to content-hashed chunks the
        // daemon serves from `/chunks/` with immutable caching.
        entryFileNames: "app.js",
        chunkFileNames: "chunks/[name]-[hash].js",
        manualChunks: vendorChunk,
        assetFileNames: (assetInfo) => {
          const name = assetInfo.names?.[0] ?? assetInfo.name ?? "";
          if (name.endsWith(".css")) return "app.css";
          return "[name][extname]";
        },
      },
    },
  },
  test: {
    // Unit tests only; the Playwright suite in e2e/ runs via `pnpm e2e`.
    include: ["src/**/*.{test,spec}.{ts,tsx}"],
  },
  server: {
    port: 5173,
    proxy: {
      "/ws": {
        target: `ws://${devDaemon}`,
        ws: true,
      },
      "/upload": `http://${devDaemon}`,
      "/deliverables": `http://${devDaemon}`,
      "/attachments": `http://${devDaemon}`,
      "/hooks": `http://${devDaemon}`,
      "/manifest.webmanifest": `http://${devDaemon}`,
    },
  },
});
