/**
 * `vite build` writes dist/index.html, dist/assets/app.js and dist/assets/app.css with fixed names (the desktop app
 * embeds the folder and serves files by exact name). No sourcemaps, no inline assets: the page's CSP allows only
 * 'self' sources, so fonts or images must stay separate files.
 */
import { fileURLToPath } from "node:url";
import vue from "@vitejs/plugin-vue";
import { defineConfig } from "vite";

const here = (p: string) => fileURLToPath(new URL(p, import.meta.url));

export default defineConfig({
  plugins: [vue()],
  resolve: {
    // The copied AgentSummary sources import "@maomi/core"; it resolves to the trimmed copy in src/core.
    alias: { "@maomi/core": here("./src/core/index.ts") },
  },
  define: { "process.env.NODE_ENV": JSON.stringify("production"), __VUE_OPTIONS_API__: "false" },
  server: { port: 5175, proxy: { "/api": "http://127.0.0.1:7400", "/ws": { target: "ws://127.0.0.1:7400", ws: true } } },
  build: {
    outDir: here("./dist"),
    emptyOutDir: true,
    sourcemap: false,
    target: "es2022",
    cssCodeSplit: false,
    assetsInlineLimit: 0,
    modulePreload: false,
    rollupOptions: {
      output: {
        entryFileNames: "assets/app.js",
        chunkFileNames: "assets/[name].js",
        codeSplitting: false,
        assetFileNames: (info) => {
          const name = info.names?.[0] ?? "";
          return name.endsWith(".css") ? "assets/app.css" : "assets/[name][extname]";
        },
      },
    },
  },
});
