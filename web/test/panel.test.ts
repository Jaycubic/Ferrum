// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test, vi } from "vitest";
import { baseOf, openPanel, originsOf, readHost, routeOf } from "../src/lib/panel";

test("the address decides the base", () => {
  expect(baseOf("/panel/trade/orders", "/trade-desk", "/panel/trade")).toBe("/panel/trade");
  expect(baseOf("/panel/trader", "/trade-desk", "/panel/trade")).toBe("/trade-desk");
  expect(baseOf("/trade-desk", "/trade-desk", "/panel/trade")).toBe("/trade-desk");
});
test("only whole origins are kept", () => {
  expect(originsOf({ origins: ["https://a.example.test", "https://a.example.test/", "*", "null", 4, "https://a.example.test", "http://localhost:7413"] })).toEqual(["https://a.example.test", "http://localhost:7413"]);
  for (const odd of [undefined, null, "https://a.example.test", { origins: "https://a.example.test" }]) expect(originsOf(odd)).toEqual([]);
});
test("a path stays inside its panel", () => {
  expect(routeOf("/panel/trade", "/panel/trade")).toBe("/");
  expect(routeOf("/panel/trade/orders?state=paid#top", "/panel/trade")).toBe("/orders?state=paid#top");
  expect(routeOf("/panel/trade?x=1", "/panel/trade")).toBe("/?x=1");
  for (const bad of ["/panel/desk", "/panel/trader", "/panel/trade/../desk", "/panel/trade/%2e%2e/desk", "/panel/trade//evil.test", "/panel/trade\\x", "//evil.test", "https://evil.test/panel/trade", "/trade-desk", "javascript:alert(1)", 5, null, `/panel/trade/${"a".repeat(600)}`]) expect(routeOf(bad, "/panel/trade"), String(bad)).toBeNull();
});
test("messages are read field by field", () => {
  expect(readHost({ lynerrum: 1, type: "session", token: "abcdefghijklmnop.x" })).toEqual({ lynerrum: 1, type: "session", token: "abcdefghijklmnop.x" });
  for (const bad of [null, "x", {}, { type: "mode", mode: "dark" }, { lynerrum: "1", type: "mode", mode: "dark" }, { lynerrum: 1, type: "mode", mode: "red" }, { lynerrum: 1, type: "session", token: "short" }, { lynerrum: 1, type: "session", token: "with a space and\nline" }, { lynerrum: 1, type: "session" }, { lynerrum: 1, type: "open" }, { lynerrum: 1, type: "other" }]) expect(readHost(bad), JSON.stringify(bad)).toBeNull();
});
test("only the parent on a listed origin is heard, and each listed origin is told", () => {
  const listeners = new Set<(e: MessageEvent) => void>(), post = vi.fn(), host = { postMessage: post }, hear = vi.fn();
  const self = { parent: host, addEventListener: (_t: string, f: (e: MessageEvent) => void) => listeners.add(f), removeEventListener: (_t: string, f: (e: MessageEvent) => void) => listeners.delete(f) };
  const panel = openPanel(["https://a.example.test", "https://b.example.test"], hear, self as unknown as Window);
  const say = (source: unknown, origin: string) => { for (const f of listeners) f({ source, origin, data: { lynerrum: 1, type: "mode", mode: "dark" } } as MessageEvent); };
  say(host, "https://a.example.test.evil.test"); say({}, "https://a.example.test"); expect(hear).not.toHaveBeenCalled();
  say(host, "https://b.example.test"); expect(hear).toHaveBeenCalledOnce();
  panel.send({ lynerrum: 1, type: "ready" });
  expect(post.mock.calls.map((c) => c[1])).toEqual(["https://a.example.test", "https://b.example.test"]);
  panel.stop(); say(host, "https://b.example.test"); expect(hear).toHaveBeenCalledOnce();
});
