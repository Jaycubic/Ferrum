// SPDX-License-Identifier: AGPL-3.0-only
// Serves web/dist the way Lynerrum does: the same pages, content policies and first data as
// crates/lynerrum-http/src/storefront/web.rs. Change both together. The API behind it is the mock. Tests run against this, so the policy is tested too.
import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { createServer } from "node:http";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { themeCss } from "../src/lib/theme.ts";
import { embedOrigins, mock, shopInfo, shopProduct } from "./server.ts";

const dist = fileURLToPath(new URL("../dist/", import.meta.url)), port = Number(process.env["PORT"] ?? 7411);
const elements = fileURLToPath(new URL("../../elements/", import.meta.url));
const API = ["/shop/", "/v1/", "/trade/", "/console/", "/media/", "/hooks/"];
const TYPES: Record<string, string> = { ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".woff2": "font/woff2", ".txt": "text/plain", ".html": "text/html; charset=utf-8" };
type Kind = "store" | "pays" | "staff" | "panel" | "welcome";
function policy(kind: Kind, style: string | null): string {
  const pays = kind === "pays", hash = style === null ? "" : ` 'sha256-${createHash("sha256").update(style).digest("base64")}'`;
  return `default-src 'none'; script-src 'self'${pays ? " https://checkout.razorpay.com" : ""}; style-src 'self'${hash}; img-src 'self' data:${kind === "staff" || kind === "panel" ? " blob:" : ""}; font-src 'self'; connect-src 'self'${pays ? " https://api.razorpay.com" : ""}; `
    + `frame-src ${pays ? "https://api.razorpay.com https://checkout.razorpay.com" : "'none'"}; manifest-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors ${kind === "panel" && embedOrigins().length ? embedOrigins().join(" ") : "'none'"}`;
}
/** Address, file, title and policy. The first that fits wins; every other address is the Store. */
const PAGES: [root: string, file: string, title: string, kind: Kind][] = [
  ["/desk", "desk", "Desk", "staff"], ["/trade-desk", "trade-desk", "Trade", "pays"], ["/operator", "operator", "Console", "staff"],
  // Lynerrum's own page. The server answers with it at / of the Console's address.
  ["/welcome", "welcome", "Lynerrum", "welcome"],
  ["/panel/desk", "desk", "Desk", "panel"], ["/panel/trade", "trade-desk", "Trade", "panel"],
];
/** `text` with everything from the first `start` to the end of the next `end` replaced. */
const between = (text: string, start: string, end: string, by: string) => {
  const from = text.indexOf(start), to = from < 0 ? -1 : text.indexOf(end, from);
  return to < 0 ? text : text.slice(0, from) + by + text.slice(to + end.length);
};
const under = (path: string, root: string) => path === root || path.startsWith(`${root}/`);
const escape = (t: string) => t.replace(/[&<>"]/g, (c) => `&#${c.charCodeAt(0)};`);
/** A product page carries its product too. An unknown one gets the page that says so. */
const productAt = (path: string): Record<string, unknown> => {
  const slug = /^\/p\/([^/]+)$/.exec(path)?.[1];
  try { return slug ? { [`/shop/products/${slug}`]: shopProduct(slug) } : {}; } catch { return {}; }
};
/** `<` is the only character that can end a data block early. */
const data = (value: unknown) => JSON.stringify(value).replace(/</g, "\\u003c");

createServer((req, res) => {
  const path = decodeURIComponent((req.url ?? "/").split("?")[0] ?? "/");
  if (API.some((p) => path.startsWith(p))) return mock(req, res);
  const root = path.startsWith("/elements/") ? elements : dist;
  // The built file has the short address; the demo sits beside it.
  const file = normalize(join(root, root === elements ? path.slice(10).replace(/^(?=[^/]+\.js$)/, "dist/") : path));
  if (file.startsWith(normalize(root)) && extname(file) && existsSync(file)) {
    res.writeHead(200, { "Content-Type": TYPES[extname(file)] ?? "application/octet-stream", "X-Content-Type-Options": "nosniff", "Cache-Control": path.startsWith("/assets/") ? "public, max-age=31536000, immutable" : "no-cache" });
    return void res.end(readFileSync(file));
  }
  const page = PAGES.find(([root]) => under(path, root));
  // A missing file must fail as a file. A page in its place would be cached as a script.
  if (path.startsWith("/assets/") || path.startsWith("/elements/") || path.split("/").at(-1)?.includes(".") || (under(path, "/panel") && !page)) { res.writeHead(404, { "Content-Type": "text/plain" }); return void res.end("Not found"); }
  const kind = page?.[3] ?? (under(path, "/checkout") ? "pays" : "store"), info = shopInfo();
  let html = readFileSync(join(dist, `${page?.[1] ?? "index"}.html`), "utf8"), style: string | null = null;
  let head = page ? `<title>${page[2]}</title><meta name="robots" content="noindex">` : `<title>${escape(info.name)}</title><meta name="description" content="${escape(info.tagline ?? "")}">`;
  if (kind === "store" || !page || kind === "panel") {
    style = themeCss(info.theme, info.theme_css); head += `<style>${style}</style>`;
    html = html.replace("<!--lynerrum:data-->", () => `<script type="application/json" id="lynerrum-data">${data({ "/shop/info": info, ...productAt(path), ...(kind === "panel" ? { panel: { origins: embedOrigins() } } : {}) })}</script>`);
  }
  // The landing page brings its own title and description.
  if (kind !== "welcome") html = html.includes("<!--lynerrum:head-->") ? between(html, "<!--lynerrum:head-->", "<!--/lynerrum:head-->", head) : between(html, '<meta name="robots"', "</title>", head);
  res.writeHead(200, { "Content-Type": "text/html; charset=utf-8", "Cache-Control": "no-cache", "Content-Security-Policy": policy(kind, style), "Referrer-Policy": "same-origin", "Cross-Origin-Resource-Policy": "same-origin", "X-Content-Type-Options": "nosniff" });
  res.end(html);
}).listen(port, "127.0.0.1", () => console.log(`Lynerrum with mock data: http://127.0.0.1:${port}`));
