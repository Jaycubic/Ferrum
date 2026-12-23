// SPDX-License-Identifier: AGPL-3.0-only
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";

const here = (path: string) => fileURLToPath(new URL(path, import.meta.url));
const api = process.env["LYNERRUM_API"];
export const API_PATHS = ["/shop", "/v1", "/trade", "/console", "/media", "/hooks"];
const isApi = (path: string) => API_PATHS.some((p) => path === p || path.startsWith(`${p}/`));
/** Which page answers a path. The server follows the same rules. */
const pageOf = (path: string) =>
  /^(\/panel)?\/desk(\/|$)/.test(path) ? "/desk.html"
    : /^\/(trade-desk|panel\/trade)(\/|$)/.test(path) ? "/trade-desk.html"
      : path === "/operator" || path.startsWith("/operator/") ? "/operator.html"
        : path === "/welcome" ? "/welcome.html" : "/index.html";

function lynerrumDev(): Plugin {
  return {
    name: "lynerrum-dev",
    apply: "serve",
    async configureServer(server) {
      if (!api) {
        // Loaded only here, so the mock can never reach a build.
        const { mock } = await import("./mock/server.ts");
        server.middlewares.use((req, res, next) => { if (isApi((req.url ?? "/").split("?")[0] ?? "/")) mock(req, res); else next(); });
      }
      server.middlewares.use((req, _res, next) => {
        const path = (req.url ?? "/").split("?")[0] ?? "/";
        if (req.headers.accept?.includes("text/html") && !isApi(path) && !path.includes(".")) req.url = pageOf(path);
        next();
      });
    },
  };
}

export default defineConfig({
  plugins: [react(), lynerrumDev()],
  appType: "mpa",
  resolve: {
    alias: [
      { find: /^@lynerrum\/client\/(.*)$/, replacement: here("../clients/ts/src/$1.ts") },
      { find: "@lynerrum/client", replacement: here("../clients/ts/src/index.ts") },
    ],
  },
  server: {
    host: "127.0.0.1", port: 7411, strictPort: true,
    fs: { allow: [here("..")] },
    ...(api ? { proxy: Object.fromEntries(API_PATHS.map((p) => [`^${p}/`, { target: api, changeOrigin: false }])) } : {}),
  },
  build: {
    target: "es2022", sourcemap: false, assetsInlineLimit: 0,
    rollupOptions: { input: { store: here("index.html"), desk: here("desk.html"), trade: here("trade-desk.html"), operator: here("operator.html"), ...(existsSync(here("welcome.html")) ? { welcome: here("welcome.html") } : {}) } },
  },
});
