// SPDX-License-Identifier: AGPL-3.0-only
// Signing out ends the session on the screen too: the sign-in page comes back at once, and nothing of the
// person who left is drawn again, by the Back button, by a reload or in another tab.
import type { Page } from "@playwright/test";
import { expect, signInToDesk, signInWithCode, sound, test } from "./help";

interface Place { name: string; private: RegExp; enter: (page: Page) => Promise<void>; second: string; heading: string }
const PLACES: Place[] = [
  { name: "Desk", private: /LK-\d+/, second: "/desk/orders", heading: "Orders", enter: (page) => signInToDesk(page) },
  { name: "Console", private: /Little Press/, second: "/operator?q=Little", heading: "Shops", enter: async (page) => {
    await page.goto("/operator"); await page.getByLabel("Email").fill("operator@example.test"); await page.getByLabel("Password").fill("lynerrum-demo"); await page.getByLabel(/Code/).fill("123456");
    await page.getByRole("button", { name: "Sign in", exact: true }).click(); await expect(page.getByRole("heading", { name: "Shops", level: 1 })).toBeVisible();
  } },
  { name: "Trade", private: /LK-\d+/, second: "/trade-desk/orders", heading: "Past orders", enter: async (page) => { await page.goto("/trade-desk"); await signInWithCode(page, "kitchen@sahyadri.example.test"); await expect(page.getByRole("heading", { level: 1 })).toHaveText("Write an order"); } },
];
const signOut = async (page: Page) => { await page.getByRole("button", { name: /^Your account/ }).click(); await page.getByRole("button", { name: "Sign out" }).click(); };
const outside = async (page: Page, secret: RegExp) => {
  await expect(page.getByLabel("Email")).toBeVisible(); await expect(page.getByRole("navigation")).toHaveCount(0); await expect(page.getByText(secret)).toHaveCount(0);
};
/** Keeps every text that the page draws from now on, however short. */
const watch = (page: Page) => page.evaluate(() => {
  const seen = window as unknown as { drawn: string }; seen.drawn = "";
  new MutationObserver((all) => { for (const m of all) for (const n of m.addedNodes) seen.drawn += ` ${n.textContent ?? ""}`; }).observe(document.body, { childList: true, subtree: true });
});
const drawn = (page: Page) => page.evaluate(() => (window as unknown as { drawn: string }).drawn);

for (const place of PLACES) test(`${place.name}: signing out shows the sign-in page, and Back and reload keep it`, async ({ page }) => {
  await place.enter(page); await page.goto(place.second);
  await expect(page.getByRole("heading", { level: 1, name: place.heading })).toBeVisible(); await expect(page.getByText(place.private).first()).toBeVisible();
  await page.getByRole("button", { name: /^Your account/ }).click(); await sound(page); await page.keyboard.press("Escape");
  await signOut(page); await outside(page, place.private); await sound(page);
  await watch(page); await page.goBack(); await outside(page, place.private);
  expect(await drawn(page)).not.toMatch(place.private);
  await page.reload(); await outside(page, place.private);
});
test("Store: signing out leaves the account, and Back does not open it again", async ({ page }) => {
  await page.goto("/sign-in"); await signInWithCode(page, "asha@example.test");
  await expect(page.getByRole("heading", { level: 1, name: /Hello/ })).toBeVisible(); await expect(page.getByText(/LK-\d+/).first()).toBeVisible();
  await page.getByRole("link", { name: /^LK-/ }).first().click(); await expect(page.getByText(/^Order LK-/)).toBeVisible(); await page.goBack();
  await page.getByRole("link", { name: "Addresses", exact: true }).click(); await expect(page.getByRole("heading", { name: "Addresses" })).toBeVisible();
  await page.getByRole("button", { name: "Sign out" }).click(); await expect(page.getByLabel("Email")).toBeVisible(); await expect(page.getByText(/LK-\d+/)).toHaveCount(0);
  await watch(page);
  await page.goBack(); await expect(page.getByLabel("Email")).toBeVisible(); expect(await drawn(page)).not.toMatch(/LK-\d+|Hello/);
  await page.goto("/account"); await expect(page.getByLabel("Email")).toBeVisible();
});
test("a sign-out that does not arrive says so, and can be repeated", async ({ page }) => {
  await signInToDesk(page);
  await page.route("**/v1/session", (route) => route.request().method() === "DELETE" ? route.fulfill({ status: 503, contentType: "application/problem+json", body: JSON.stringify({ type: "about:blank", title: "Busy", status: 503, code: "busy", detail: "Busy", request_id: "r1" }) }) : route.continue());
  await signOut(page); await expect(page.getByRole("alert")).toBeVisible({ timeout: 20_000 }); await expect(page.getByRole("heading", { level: 1 })).toHaveText("Today");
  await page.unroute("**/v1/session"); await page.getByRole("button", { name: "Sign out" }).click(); await expect(page.getByLabel("Email")).toBeVisible();
});
test("a second tab leaves with the first, and the next person starts clean", async ({ page, context }) => {
  await signInToDesk(page); await page.goto("/desk/orders"); await expect(page.getByText(/LK-\d+/).first()).toBeVisible();
  const other = await context.newPage(); await other.goto("/desk/orders"); await expect(other.getByText(/LK-\d+/).first()).toBeVisible();
  await signOut(page); await expect(page.getByLabel("Email")).toBeVisible(); await outside(other, /LK-\d+/);
  await page.getByLabel("Email").fill("packer@example.test"); await page.getByLabel("Password").fill("lynerrum-demo"); await page.getByRole("button", { name: "Sign in", exact: true }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Welcome"); await page.getByRole("button", { name: /^Your account/ }).click(); await expect(page.getByText("packer@example.test")).toBeVisible();
});
