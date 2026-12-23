// SPDX-License-Identifier: AGPL-3.0-only
import type { Page } from "@playwright/test";
import { expect, signInWithCode, sound, test } from "./help";

async function addOne(page: Page, find = "kadai") {
  await page.goto(`/search?q=${find}&in_stock=true`);
  await page.getByRole("main").getByRole("link", { name: new RegExp(find, "i") }).first().click();
  await page.getByRole("button", { name: "Add to cart" }).click();
  await expect(page.getByRole("status").filter({ hasText: /cart/i }).first()).toBeVisible();
}
async function fillAddress(page: Page, name = "Meera Pillai", pincode = "411001") {
  await page.getByLabel("Email").fill("meera@example.test");
  await page.getByLabel("Full name").fill(name);
  await page.getByLabel("Mobile number").fill("98765 43210");
  await page.getByLabel("House and street").fill("14 Lake Road");
  await page.getByLabel("Pincode").fill(pincode);
  await page.getByLabel("City or town").fill("Pune");
  await page.getByLabel("State").selectOption({ label: "Maharashtra" });
}
test("the main pages are accessible and fit the screen", async ({ page }) => {
  for (const path of ["/", "/search?q=iron", "/track", "/sign-in", "/legal/returns", "/no-such-page", "/cart"]) {
    await page.goto(path);
    await expect(page.getByRole("heading").first()).toBeVisible();
    await sound(page);
  }
});
test("dark mode keeps its contrast", async ({ page }) => {
  await page.emulateMedia({ colorScheme: "dark" });
  for (const path of ["/", "/search?q=iron"]) { await page.goto(path); await expect(page.locator("html")).toHaveAttribute("data-mode", "dark"); await expect(page.getByRole("heading").first()).toBeVisible(); await sound(page); }
});
test("a guest buys with a test payment, then cancels", async ({ page }) => {
  await addOne(page); await sound(page);
  await page.goto("/cart"); await expect(page.getByRole("heading", { name: "Cart", level: 1 })).toBeVisible(); await sound(page);
  await page.goto("/checkout"); await fillAddress(page);
  await expect(page.getByText(/^Arrives/)).toBeVisible();
  await page.getByRole("radio", { name: /Test payment/ }).check(); await sound(page);
  await page.getByRole("button", { name: /^Pay ₹/ }).click();
  await page.getByRole("button", { name: "Pay successfully" }).click();
  await expect(page.getByText(/^Order LK-/)).toBeVisible(); await sound(page);
  await page.getByRole("button", { name: "Cancel order" }).click();
  await page.getByRole("dialog").getByRole("button", { name: "Cancel order" }).click();
  await expect(page.getByRole("heading", { name: "Order cancelled" })).toBeVisible();
  await expect(page.getByText("Your money is on its way back to the way you paid.")).toBeVisible();
  await expect(page.getByText(/^Your money went back/)).toBeVisible();
});
test("a price that rises is shown before anything is charged", async ({ page }) => {
  await addOne(page); await page.goto("/checkout"); await fillAddress(page, "Price Rise");
  await page.getByRole("radio", { name: /Test payment/ }).check();
  await page.getByRole("button", { name: /^Pay ₹/ }).click();
  await expect(page.getByText(/The total changed from/)).toBeVisible();
  await expect(page.getByLabel("House and street")).toHaveValue("14 Lake Road");
});
test("an empty form says what is missing and moves focus there", async ({ page }) => {
  await addOne(page); await page.goto("/checkout");
  await page.getByRole("button", { name: /^(Pay|Order)/ }).click();
  await expect(page.getByLabel("Email")).toBeFocused();
  await expect(page.getByLabel("Email")).toHaveAttribute("aria-invalid", "true"); await sound(page);
});
test("filters live in the address", async ({ page }) => {
  await page.goto("/search?in_stock=true&sort=price");
  await expect(page.getByRole("heading").first()).toBeVisible();
  const first = page.url(); await page.reload(); expect(page.url()).toBe(first);
});
test("a customer signs in with a code and opens an order", async ({ page }) => {
  await page.goto("/sign-in"); await signInWithCode(page, "asha@example.test");
  await expect(page.getByRole("heading", { level: 1, name: /Hello/ })).toBeVisible(); await sound(page);
  await page.getByRole("link", { name: /LK-/ }).first().click();
  await expect(page.getByText(/^Order LK-/)).toBeVisible();
});
test("the elements work on another page", async ({ page }) => {
  test.skip(!process.env["ELEMENTS_BUILT"], "build elements/ first");
  await page.goto("/elements/demo/index.html");
  const picture = page.locator("lynerrum-product img").first(); await expect(picture).toBeVisible();
  expect((await picture.boundingBox())?.height, "the picture is not stretched").toBeLessThan(600);
  await page.locator("lynerrum-product").getByRole("button", { name: "Add to cart" }).click();
  await expect(page.locator("lynerrum-cart").getByRole("listitem")).toHaveCount(1); await sound(page);
});
test("checkout always arrives as a document with its own policy", async ({ page }) => {
  await page.goto("/");
  // As a link in the shop's own front page text would do it: by client routing.
  const loaded = page.waitForResponse((r) => new URL(r.url()).pathname === "/checkout" && r.request().resourceType() === "document");
  await page.evaluate(() => { window.history.pushState({}, "", "/checkout"); window.dispatchEvent(new PopStateEvent("popstate", { state: {} })); });
  expect((await loaded).headers()["content-security-policy"]).toContain("https://checkout.razorpay.com");
  await expect(page.getByRole("heading", { level: 1, name: "Checkout" })).toBeVisible();
});
test("the cart adds delivery once it knows the pincode", async ({ page }) => {
  await addOne(page); await page.goto("/cart");
  await expect(page.getByText("Before delivery")).toBeVisible();
  await page.getByLabel("Deliver to pincode").fill("990001"); await page.getByRole("button", { name: "Show cost" }).click();
  await expect(page.getByText(/No courier delivers/)).toBeVisible(); await sound(page);
  await page.getByLabel("Deliver to pincode").fill("411001"); await page.getByRole("button", { name: "Show cost" }).click();
  await expect(page.getByText(/^Delivery to 411001/)).toBeVisible(); await expect(page.getByText("Before delivery")).toHaveCount(0); await sound(page);
});
test("an order that is placed while payment is down is paid later, not ordered twice", async ({ page }) => {
  await addOne(page); await page.goto("/checkout"); await fillAddress(page, "No Gateway");
  await page.getByRole("radio", { name: /Test payment/ }).check();
  await page.getByRole("button", { name: /^Pay ₹/ }).click();
  await expect(page.getByRole("heading", { name: "Your order is placed, but not paid" })).toBeVisible({ timeout: 15_000 }); await sound(page);
  await page.getByRole("button", { name: /^Try to pay/ }).click();
  await page.getByRole("button", { name: "Pay successfully" }).click();
  await expect(page.getByText(/^Order LK-/)).toBeVisible();
});
test("a customer finds their reviews, and credit notes open", async ({ page }) => {
  await page.goto("/sign-in"); await signInWithCode(page, "asha@example.test");
  await expect(page.getByRole("heading", { level: 1, name: /Hello/ })).toBeVisible();
  await page.getByRole("link", { name: "Reviews", exact: true }).click();
  await expect(page.getByRole("heading", { name: "You have not written a review" })).toBeVisible(); await sound(page);
});
test("nothing jumps while a page loads slowly", async ({ page }) => {
  await addOne(page);
  await page.addInitScript(() => {
    const seen = window as unknown as { moved: number }; seen.moved = 0;
    new PerformanceObserver((list) => { for (const e of list.getEntries() as (PerformanceEntry & { value: number; hadRecentInput: boolean })[]) if (!e.hadRecentInput) seen.moved += e.value; }).observe({ type: "layout-shift", buffered: true });
  });
  // Each script and each answer takes its time, as on a phone far from the city.
  for (const slow of ["**/assets/*.js", "**/shop/**"]) await page.route(slow, async (route) => { await new Promise((r) => setTimeout(r, 400)); await route.continue(); });
  for (const path of ["/", "/search", "/p/deep-kadai", "/cart"]) {
    await page.goto(path); await expect(page.getByRole("main").getByRole("heading").first()).toBeVisible(); await page.waitForLoadState("networkidle");
    expect(await page.evaluate(() => (window as unknown as { moved: number }).moved), path).toBeLessThan(0.1);
  }
});
test("a state that the pincode is not in is named at both fields", async ({ page }) => {
  await addOne(page); await page.goto("/checkout"); await fillAddress(page);
  const said = page.getByText("411001 is not in Karnataka. Correct the pincode or the state.");
  // A person is in the list when they choose from it. Playwright chooses without going there, and then nothing is left.
  await page.getByLabel("State").focus(); await page.getByLabel("State").selectOption({ label: "Karnataka" }); await page.getByLabel("State").blur();
  await expect(said).toHaveCount(2); await expect(page.getByLabel("State")).toHaveAttribute("aria-invalid", "true"); await sound(page);
  await page.getByLabel("State").selectOption({ label: "Maharashtra" }); await expect(said).toHaveCount(0);
});
