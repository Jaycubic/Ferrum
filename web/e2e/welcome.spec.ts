// SPDX-License-Identifier: AGPL-3.0-only
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { expect, sound, test } from "./help";

const REPO = "https://github.com/Jaycubic/lynerrum";
const kept = (path: string) => existsSync(fileURLToPath(new URL(`../../${path}`, import.meta.url)));

test.beforeEach(async ({ page }) => { await page.goto("/welcome"); });

for (const mode of ["light", "dark"] as const) test(`the page is sound in ${mode} mode`, async ({ page }) => {
  await page.emulateMedia({ colorScheme: mode }); await page.reload();
  await expect(page.locator("html")).toHaveAttribute("data-mode", mode);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("A shop that can prove its prices, stock and orders");
  await page.getByText("Compare the plans in full").click();
  await sound(page);
  await page.getByText("Sign in", { exact: true }).click();
  await sound(page);
});

test("nothing is wider than a screen of 320 pixels", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 640 }); await page.reload();
  await sound(page);
});

test("every link leads somewhere true", async ({ page, request }) => {
  const links = await page.locator("a").evaluateAll((all) => all.map((a) => a.getAttribute("href") ?? ""));
  expect(links.length).toBeGreaterThan(30);
  for (const href of new Set(links)) {
    if (href.startsWith("#")) { await expect(page.locator(href), href).toHaveCount(1); continue; }
    if (href.startsWith("/")) { expect((await request.get(href, { headers: { accept: "text/html" } })).status(), href).toBe(200); continue; }
    expect(href.startsWith(REPO), `${href} is not the project's own`).toBe(true);
    const rest = href.slice(REPO.length);
    if (rest.startsWith("/blob/main/")) expect(kept(rest.slice(11)), `${rest} is in the repository`).toBe(true);
    else expect(["", "#quick-start", "/issues/new/choose"], href).toContain(rest);
  }
});

test("every picture loads and keeps its place", async ({ page }) => {
  for (const image of await page.locator("img:visible").all()) {
    await image.scrollIntoViewIfNeeded();
    await expect.poll(() => image.evaluate((i: HTMLImageElement) => i.complete && i.naturalWidth > 0)).toBe(true);
    expect(await image.evaluate((i: HTMLImageElement) => [Boolean(i.alt), i.hasAttribute("width"), i.hasAttribute("height")])).toEqual([true, true, true]);
  }
  await expect(page.getByText("Photographs are AI-generated illustrations.")).toBeVisible();
});

test("the proof follows the order", async ({ page }) => {
  const order = page.getByRole("form", { name: "Sample order" }), total = page.locator("[data-out=total]"), gst = page.locator("[data-out=gst]");
  await expect(total).toHaveText("₹1,409.00");
  await expect(order.getByRole("button", { name: "One fewer" })).toBeDisabled();
  await order.getByRole("button", { name: "One more" }).click();
  await expect(total).toHaveText("₹2,758.00"); await expect(page.locator("[data-said]")).toHaveText("You pay ₹2,758.00");
  await order.getByLabel("Offer is running").uncheck(); await expect(total).toHaveText("₹3,058.00");
  await order.getByLabel("Deliver it").uncheck(); await expect(total).toHaveText("₹2,998.00"); await expect(gst).toHaveText("₹457.32");
  await expect(page.locator("dt[data-row=offer]")).toBeHidden();
  await order.getByRole("button", { name: "One fewer" }).click();
  await expect(order.getByRole("button", { name: "One more" })).toBeFocused();
});

test("an altered entry breaks every seal", async ({ page }) => {
  const verdict = page.locator("[data-verdict]");
  await page.getByRole("button", { name: "Alter the first entry" }).click();
  await expect(verdict).toHaveText("The entry was altered: 3 of 3 seals no longer match.");
  await sound(page);
  await page.getByRole("button", { name: "Put the first entry back" }).click();
  await expect(verdict).toHaveText("All 3 sample entries match.");
});

test("themes change the brand and keep the layout", async ({ page }) => {
  const names = { "Prussian, wide": "Lohar Kitchen", "Terracotta, round": "Terra Studio", "Forest, square": "Vana Baskets", "Plum, serif": "Pital House" };
  for (const [theme, shop] of Object.entries(names)) {
    await page.getByRole("radio", { name: theme }).check();
    await expect(page.locator(".shop:visible")).toHaveCount(1);
    await expect(page.getByRole("article", { name: `Sample shop: ${shop}` }).getByText("Why this price")).toBeVisible();
    await sound(page);
  }
});

test("plans show monthly and yearly prices, and say that they are samples", async ({ page }) => {
  const plans = page.locator("#plans"), shop = plans.locator("li.plan", { has: page.getByRole("heading", { name: "Shop", exact: true }) });
  await expect(plans.getByText("Sample prices for this demonstration. Hosted plans are not on sale yet.")).toBeVisible();
  await expect(plans.getByText("Recommended")).toHaveCount(1);
  await expect(shop.getByText("₹1,499")).toBeVisible();
  await plans.getByRole("radio", { name: /Yearly/ }).check();
  await expect(shop.getByText("₹14,990")).toBeVisible(); await expect(shop.getByText("₹1,499")).toBeHidden();
  await plans.getByText("Compare the plans in full").click();
  await expect(plans.getByRole("rowheader", { name: "Products" })).toBeVisible();
});

test("the menus open and close from the keyboard", async ({ page, isMobile }) => {
  const signIn = page.locator(".signin"), entry = page.getByRole("link", { name: "Sign in as operator" });
  await signIn.locator("summary").focus(); await page.keyboard.press("Enter");
  await expect(entry).toBeVisible(); await expect(entry).toHaveAttribute("href", "/operator");
  await page.keyboard.press("Tab"); await expect(entry).toBeFocused();
  await page.keyboard.press("Escape"); await expect(entry).toBeHidden(); await expect(signIn.locator("summary")).toBeFocused();
  if (!isMobile) return;
  await page.locator(".menu summary").click();
  await page.getByRole("navigation", { name: "Menu" }).getByRole("link", { name: "Plans" }).click();
  await expect(page.locator(".menu")).not.toHaveAttribute("open"); await expect(page.locator("#plans-title")).toBeInViewport();
});

test("the colour button goes round its three modes", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "light" }); await page.reload();
  const html = page.locator("html");
  await page.getByRole("button", { name: /Switch to light/ }).click(); await expect(html).toHaveAttribute("data-mode", "light");
  await page.getByRole("button", { name: /Switch to dark/ }).click(); await expect(html).toHaveAttribute("data-mode", "dark");
  await page.reload(); await expect(html).toHaveAttribute("data-mode", "dark");
  await page.getByRole("button", { name: /Follow your device/ }).click(); await expect(html).toHaveAttribute("data-mode", "light");
});

test("the code sample can be copied and questions open", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.getByRole("button", { name: "Copy" }).click();
  await expect(page.getByRole("button", { name: "Copied" })).toBeVisible();
  expect(await page.evaluate(() => navigator.clipboard.readText())).toContain("<lynerrum-product");
  await page.getByText("Does it work outside India?").click();
  await expect(page.getByText("It is built for India first")).toBeVisible();
});

test.describe("without JavaScript", () => {
  test.use({ javaScriptEnabled: false });
  test("everything can be read, and the switches still work", async ({ page }) => {
    for (const title of ["A shop that can prove its prices, stock and orders", "Four workspaces, one set of books", "Straight answers"]) await expect(page.getByRole("heading", { name: title })).toBeVisible();
    await expect(page.locator("img:visible").first()).toBeVisible();
    await expect(page.locator("[data-controls]:visible")).toHaveCount(0);
    await page.getByRole("radio", { name: /Yearly/ }).check(); await expect(page.getByText("₹14,990")).toBeVisible();
    await page.getByRole("radio", { name: "Forest, square" }).check(); await expect(page.getByRole("article", { name: "Sample shop: Vana Baskets" })).toBeVisible();
    await page.locator(".signin summary").click(); await expect(page.getByRole("link", { name: "Sign in as operator" })).toBeVisible();
  });
});
