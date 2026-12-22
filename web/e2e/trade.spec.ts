// SPDX-License-Identifier: AGPL-3.0-only
import { expect, signInWithCode, sound, test } from "./help";

test("a buyer types an order down the column and sends it", async ({ page }) => {
  test.setTimeout(90_000);
  await page.goto("/trade-desk"); await expect(page.getByLabel("Email")).toBeVisible(); await sound(page);
  await signInWithCode(page, "kitchen@sahyadri.example.test");
  const cells = page.getByRole("textbox", { name: /^Quantity of/ });
  await expect(cells.first()).toBeVisible(); await sound(page);
  await page.locator("input[aria-label^=Quantity]:enabled").first().focus();
  for (let i = 0; i < 4; i++) { await page.keyboard.type("24"); await page.keyboard.press("Enter"); }
  // Enter must step over a sold out row, so four entries make four lines.
  await expect(page.getByRole("status").filter({ hasText: /^4 lines/ })).toBeVisible();
  await page.getByRole("link", { name: "Review order" }).click();
  await expect(page.getByRole("button", { name: "Send order" })).toBeEnabled(); await sound(page);
  await page.getByLabel(/PO number/).fill("PO-77");
  if (await page.getByLabel("House and street").isVisible()) {
    await page.getByLabel("Full name").fill("Stores"); await page.getByLabel("Mobile number").fill("9876543210"); await page.getByLabel("House and street").fill("2 Mill Road");
    await page.getByLabel("Pincode").fill("411001"); await page.getByLabel("City or town").fill("Pune"); await page.getByLabel("State").selectOption({ label: "Maharashtra" });
  }
  await page.getByRole("button", { name: "Send order" }).click();
  await expect(page.getByText(/Order sent/)).toBeVisible(); await sound(page);
  for (const path of ["/orders", "/approvals", "/statement", "/members"]) { await page.goto(`/trade-desk${path}`); await expect(page.getByRole("heading", { level: 1 })).toBeVisible(); await sound(page); }
});
test("pasted lines are read, and bad ones are named", async ({ page }) => {
  await page.goto("/trade-desk"); await signInWithCode(page, "kitchen@sahyadri.example.test");
  await page.getByRole("button", { name: "Paste a list" }).click();
  await page.getByLabel("One product on each line").fill("NO-SUCH-CODE 5"); await page.getByRole("button", { name: "Add to order" }).click();
  await expect(page.getByRole("dialog").getByText("NO-SUCH-CODE 5")).toBeVisible(); await sound(page);
});
test("a supplier sees only orders to send", async ({ page }) => {
  await page.goto("/trade-desk"); await signInWithCode(page, "works@castings.example.test");
  await expect(page.getByRole("heading", { name: "Orders to send", level: 1 })).toBeVisible(); await sound(page);
  await expect(page.getByRole("link", { name: "Write an order" })).toHaveCount(0);
});
test("an approver refuses an order only with a reason", async ({ page }) => {
  await page.goto("/trade-desk"); await signInWithCode(page, "kitchen@sahyadri.example.test");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Write an order");
  await page.goto("/trade-desk/approvals");
  await page.getByRole("button", { name: "Refuse", exact: true }).first().click();
  const box = page.getByRole("dialog"), send = box.getByRole("button", { name: "Refuse order" });
  await expect(send).toBeDisabled(); await sound(page);
  await box.getByLabel("Tell the buyer why").fill("We have enough of these."); await expect(send).toBeEnabled();
  // The phone and the desktop run share one mock and one waiting order, so it stays undecided.
  await box.getByRole("button", { name: "Go back" }).click(); await expect(box).toHaveCount(0);
});
test("a person's email stays, and an admin has no limit", async ({ page }) => {
  await page.goto("/trade-desk"); await signInWithCode(page, "kitchen@sahyadri.example.test");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Write an order");
  await page.goto("/trade-desk/members");
  await page.getByRole("button", { name: /^Change Nila/ }).click();
  const box = page.getByRole("dialog");
  await expect(box.getByLabel("Email")).not.toBeEditable(); await expect(box.getByLabel(/^Limit for one order/)).toBeVisible();
  await box.getByLabel("Role").selectOption("admin");
  await expect(box.getByLabel(/^Limit for one order/)).toHaveCount(0); await sound(page);
});
test("a business on hold still sees its orders and what it owes", async ({ page }) => {
  await page.goto("/trade-desk"); await signInWithCode(page, "cafe@lantern.example.test");
  await expect(page.getByRole("heading", { name: "Past orders", level: 1 })).toBeVisible(); await sound(page);
  await expect(page.getByText(/is on hold and cannot order now/)).toBeVisible();
  await expect(page.getByRole("link", { name: "Write an order" })).toHaveCount(0);
  await page.goto("/trade-desk/statement"); await expect(page.getByRole("heading", { level: 1 })).toHaveText("Statement and credit");
});
