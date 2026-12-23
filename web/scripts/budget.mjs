// SPDX-License-Identifier: AGPL-3.0-only
// Fails when a shopper's first load, or the lack of a mock, breaks its promise.
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { gzipSync } from "node:zlib";

const dist = new URL("../dist/", import.meta.url);
const file = (path) => readFileSync(new URL(path.replace(/^\//, ""), dist));
const budgets = { "index.html": 130, "desk.html": 190, "trade-desk.html": 150, "operator.html": 150, ...(existsSync(new URL("welcome.html", dist)) ? { "welcome.html": 130 } : {}) };
let failed = false;
for (const [html, limit] of Object.entries(budgets)) {
  const page = file(html).toString();
  const scripts = [...page.matchAll(/(?:src|href)="(\/assets\/[^"]+\.js)"/g)].map((m) => m[1]);
  const kb = scripts.reduce((sum, path) => sum + gzipSync(file(path)).length, 0) / 1024;
  if (!scripts.length || kb > limit) failed = true;
  console.log(`${html.padEnd(17)} ${kb.toFixed(1)} KB of JavaScript, limit ${limit} KB${kb > limit ? "  TOO LARGE" : ""}`);
  if (/<script(?![^>]*\bsrc=)(?![^>]*json)/.test(page) || /\son\w+=/.test(page)) { failed = true; console.error(`${html} has an inline script`); }
}
for (const name of readdirSync(new URL("assets/", dist))) {
  if (name.endsWith(".js") && file(`assets/${name}`).includes("lynerrum-mock")) { failed = true; console.error(`${name} contains the mock server`); }
}
process.exit(failed ? 1 : 0);
