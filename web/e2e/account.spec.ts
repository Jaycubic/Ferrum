// SPDX-License-Identifier: AGPL-3.0-only
// The shop opens on its goods, and a customer finds, repeats and follows what they bought.
import { expect, signInWithCode, sound, test } from "./help";

test("the first thing in the shop is products", async ({ page }) => {
  await page.goto("/"); const first = page.getByRole("main").getByRole("listitem").first();
  await expect(first).toBeInViewport(); await expect(first.getByRole("img")).toBeInViewport();
  await expect(page.getByRole("main").getByRole("heading").nth(1)).toHaveText("In the kitchen this week");
});
test("orders: all, not yet shipped, and buy again", async ({ page }) => {
  await page.goto("/sign-in"); await signInWithCode(page, "asha@example.test");
  await expect(page.getByRole("article").first()).toBeVisible(); const all = await page.getByRole("article").count();
  await page.getByRole("link", { name: /^Not yet shipped/ }).click(); await expect(page.getByRole("heading", { name: "Being packed" }).first()).toBeVisible();
  expect(await page.getByRole("article").count()).toBeLessThan(all); await sound(page);
  await page.getByRole("link", { name: "Buy again" }).click(); await page.getByRole("button", { name: "Add to cart" }).first().click();
  await expect(page.getByText("It is in your cart.")).toBeVisible(); await sound(page);
  await page.goto("/cart"); await expect(page.getByRole("button", { name: /^Remove/ })).toHaveCount(1);
});
test("a product shows every picture, how many there are, and goes straight to checkout", async ({ page }) => {
  await page.goto("/p/deep-kadai"); await expect(page.getByText(/^\d+ available$/)).toBeVisible();
  await page.getByRole("button", { name: "Next picture" }).click(); await expect(page.getByRole("button", { name: /^Picture 2 of/ })).toHaveAttribute("aria-pressed", "true");
  await page.getByRole("button", { name: "See the picture larger" }).click(); await expect(page.getByRole("dialog")).toBeVisible(); await sound(page); await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Buy now" }).click(); await expect(page.getByRole("heading", { level: 1 })).toHaveText("Checkout"); await sound(page);
});
