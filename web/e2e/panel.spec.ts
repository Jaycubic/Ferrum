// SPDX-License-Identifier: AGPL-3.0-only
// Trade and Desk in a frame of another site. A small server here plays the host; Lynerrum's own policy decides
// whether the browser shows the frame at all.
import { randomUUID } from "node:crypto";
import { createServer, type Server } from "node:http";
import type { Page } from "@playwright/test";
import { expect, sound, test } from "./help";

const LISTED = "http://localhost:7413", STRANGER = "http://localhost:7414";
test.skip(Boolean(process.env["E2E_BASE_URL"]), "the host tokens and the listed site exist only in the mock");

const hosts: Server[] = [];
test.afterEach(async () => { for (const s of hosts.splice(0)) { s.closeAllConnections(); await new Promise((done) => s.close(done)); } });
async function host(page: Page, origin: string, path: string, baseURL: string, who: "kitchen" | "known" | null = "kitchen") {
  // A real server: Chrome keeps pages of unknown origin away from this machine's own addresses.
  const body = `<!doctype html><html lang="en"><title>Host</title><main><h1>Our own app</h1><iframe title="Orders" src="${baseURL}${path}" style="width:100%;height:300px;border:0"></iframe></main><script>
    window.heard = []; let sent = 0;
    const frame = document.querySelector("iframe");
    window.tell = (m) => frame.contentWindow.postMessage({ lynerrum: 1, ...m }, ${JSON.stringify(baseURL)});
    addEventListener("message", (e) => { if (e.origin !== ${JSON.stringify(baseURL)} || e.source !== frame.contentWindow) return; heard.push(e.data);
      if (${String(who !== null)} && (e.data.type === "ready" || e.data.type === "signed_out")) tell({ type: "session", token: "mock-host-token-${who ?? ""}-${randomUUID()}-" + ++sent });
      if (e.data.type === "resize") frame.style.height = e.data.height + "px"; });
  </script></html>`;
  const server = createServer((_req, res) => res.writeHead(200, { "Content-Type": "text/html" }).end(body));
  hosts.push(server); await new Promise<void>((ready) => server.listen(Number(new URL(origin).port), "localhost", ready));
  await page.goto(`${origin}/`);
}
const heard = (page: Page) => page.evaluate(() => (window as unknown as { heard: { type: string; path?: string; height?: number }[] }).heard);
const tell = (page: Page, message: object) => page.evaluate((m) => (window as unknown as { tell: (m: object) => void }).tell(m), message);

// The browser itself reports each listed origin that is not the host, so the quiet rule of the other tests cannot hold here.
test.use({ quiet: undefined });
test("a host signs its user in to Trade, and both sides follow each other", async ({ page, baseURL }) => {
  await host(page, LISTED, "/panel/trade", baseURL ?? "");
  const frame = page.frameLocator("iframe");
  await expect(frame.getByRole("heading", { level: 1, name: "Write an order" })).toBeVisible(); await sound(page);
  await tell(page, { type: "open", path: "/panel/trade/orders" });
  await expect(frame.getByRole("heading", { level: 1, name: "Past orders" })).toBeVisible();
  await expect.poll(async () => (await heard(page)).filter((m) => m.type === "navigate").at(-1)?.path).toBe("/panel/trade/orders");
  await tell(page, { type: "open", path: "/panel/trade/%2e%2e/desk" }); await tell(page, { type: "open", path: "//evil.example.test" });
  await tell(page, { type: "mode", mode: "dark" });
  await expect(frame.locator("html")).toHaveAttribute("data-mode", "dark");
  await expect(frame.getByRole("heading", { level: 1, name: "Past orders" })).toBeVisible();
  // The frame took the height it asked for, and does not keep growing.
  const height = () => page.evaluate(() => document.querySelector("iframe")?.clientHeight ?? 0);
  await expect.poll(height).toBeGreaterThan(400); const before = await height(); await page.waitForTimeout(600); expect(await height()).toBe(before);
  expect(await page.evaluate(() => JSON.stringify(window.location.href))).not.toContain("mock-host-token");
});
test("without a session the panel asks for one and shows its own form", async ({ page, baseURL }) => {
  await host(page, LISTED, "/panel/trade", baseURL ?? "", null);
  await expect(page.frameLocator("iframe").getByLabel("Email")).toBeVisible();
  await expect.poll(async () => (await heard(page)).map((m) => m.type)).toEqual(expect.arrayContaining(["ready", "signed_out", "resize"]));
});
test("an address with an account is opened by a code, once", async ({ page, baseURL }) => {
  await host(page, LISTED, "/panel/trade", baseURL ?? "", "known");
  const frame = page.frameLocator("iframe");
  await expect(frame.getByRole("heading", { name: "Confirm your email" })).toBeVisible(); await sound(page);
  await frame.getByLabel("Email").fill("kitchen@sahyadri.example.test"); await frame.getByRole("button", { name: "Send me a code" }).click();
  await frame.getByLabel("Code", { exact: true }).fill("111111"); await frame.getByRole("button", { name: "Sign in" }).click();
  await expect(frame.getByText(/That code is not right/)).toBeVisible();
  await frame.getByLabel("Code", { exact: true }).fill("424242"); await frame.getByRole("button", { name: "Sign in" }).click();
  await expect(frame.getByRole("heading", { level: 1, name: "Write an order" })).toBeVisible();
});
test("card payment is not offered inside a frame", async ({ page, baseURL }) => {
  await host(page, LISTED, "/panel/trade", baseURL ?? "");
  const frame = page.frameLocator("iframe");
  await frame.locator("input[aria-label^=Quantity]:enabled").first().fill("24");
  await frame.getByRole("link", { name: "Review order" }).click();
  await expect(frame.getByText(/on the shop's own website/)).toBeVisible();
  await expect(frame.getByText("Test payment")).toHaveCount(0);
});
test("a site that is not on the list gets no panel, and no other page stands in a frame", async ({ page, baseURL }) => {
  await host(page, STRANGER, "/panel/trade", baseURL ?? ""); await page.waitForTimeout(1500);
  expect(await heard(page)).toEqual([]);
  await host(page, LISTED, "/trade-desk", baseURL ?? ""); await page.waitForTimeout(1500);
  expect(await heard(page)).toEqual([]);
});
test("Desk opens at its panel address", async ({ page }) => {
  await page.goto("/panel/desk/orders"); await expect(page.getByLabel("Email")).toBeVisible();
});
