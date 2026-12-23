// SPDX-License-Identifier: AGPL-3.0-only
// Desk and Trade inside a frame of another site. The rules are in docs/embedding.md. Everything
// that arrives here may come from an attacker, so each message is checked field by field.
import type { HostToPanel, PanelToHost } from "@lynerrum/client";

export const PANEL_BASE = "/panel/";
const under = (path: string, base: string) => path === base || path.startsWith(`${base}/`);
/** The same build answers at `/desk` and at `/panel/desk`, so the address decides. */
export const baseOf = (pathname: string, plain: string, panel: string): string => (under(pathname, panel) ? panel : plain);

/** Whole origins only. A line that is not one is left out, and so can never become a target. */
export function originsOf(value: unknown): string[] {
  const list = typeof value === "object" && value !== null && "origins" in value ? value.origins : null;
  if (!Array.isArray(list)) return [];
  return [...new Set(list.filter((o): o is string => {
    if (typeof o !== "string") return false;
    try { const url = new URL(o); return url.origin === o && o !== "null"; } catch { return false; }
  }))];
}
/** The route inside this panel, or null. A path that a browser would rewrite, such as one with
    `%2e%2e`, is refused: it could name another place than the one that was checked. */
export function routeOf(path: unknown, base: string): string | null {
  if (typeof path !== "string" || path.length > 500 || !path.startsWith(PANEL_BASE) || path.includes("//") || path.includes("\\")) return null;
  let url: URL;
  try { url = new URL(path, "https://panel.test"); } catch { return null; }
  if (url.pathname + url.search + url.hash !== path || !under(url.pathname, base)) return null;
  return path.slice(base.length).replace(/^(?=[?#]|$)/, "/");
}
/** Null for everything that is not a message of the contract. */
export function readHost(data: unknown): HostToPanel | null {
  if (typeof data !== "object" || data === null) return null;
  const m = data as Record<string, unknown>;
  if (m["lynerrum"] !== 1) return null;
  if (m["type"] === "session") { const t = m["token"]; return typeof t === "string" && /^[\w.~+/=:-]{16,4096}$/.test(t) ? { lynerrum: 1, type: "session", token: t } : null; }
  if (m["type"] === "mode") return m["mode"] === "light" || m["mode"] === "dark" ? { lynerrum: 1, type: "mode", mode: m["mode"] } : null;
  if (m["type"] === "open") return typeof m["path"] === "string" ? { lynerrum: 1, type: "open", path: m["path"] } : null;
  return null;
}

export interface Panel { send: (message: PanelToHost) => void; stop: () => void }
export function openPanel(origins: readonly string[], hear: (message: HostToPanel) => void, self: Window = window): Panel {
  const host = self.parent;
  const listen = (event: MessageEvent) => {
    if (event.source !== host || !origins.includes(event.origin)) return;
    const message = readHost(event.data);
    if (message) hear(message);
  };
  // The panel cannot learn which listed site holds it, so it names each one. The browser
  // delivers only to the one that fits, and reports the others in its console.
  const send = (message: PanelToHost) => { for (const origin of origins) host.postMessage(message, origin); };
  self.addEventListener("message", listen);
  return { send, stop: () => self.removeEventListener("message", listen) };
}
/** False when somebody opens the panel as a page of its own. */
export const framed = (base: string): boolean => base.startsWith(PANEL_BASE) && window.parent !== window;
