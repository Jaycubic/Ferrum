// SPDX-License-Identifier: AGPL-3.0-only
import type { Page } from "@playwright/test";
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
/** An order above the limit of Nila, who then leaves. Each test makes its own, because both projects share one mock. */
async function sendForApproval(page: Page, lines: string): Promise<string> {
  await page.goto("/trade-desk"); await signInWithCode(page, "buyer@sahyadri.example.test");
  await page.getByRole("button", { name: "Paste a list" }).click();
  await page.getByLabel("One product on each line").fill(lines); await page.getByRole("button", { name: "Add to order" }).click();
  await page.getByRole("link", { name: "Review order" }).click();
  await page.getByRole("radio", { name: /Test payment/ }).check();
  await expect(page.getByText(/more than your limit of/)).toBeVisible();
  await page.getByRole("button", { name: "Send for approval" }).click();
  await expect(page.getByText(/^Sent for approval/)).toBeVisible(); await sound(page);
  const number = await page.getByRole("heading", { level: 1 }).innerText();
  await page.context().clearCookies(); return number;
}
const asAdmin = async (page: Page, path: string) => {
  await page.goto("/trade-desk"); await signInWithCode(page, "kitchen@sahyadri.example.test");
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Write an order"); await page.goto(`/trade-desk${path}`);
};
test("a refused order ends, and says why", async ({ page }) => {
  const number = await sendForApproval(page, "STHALI-1 120");
  await asAdmin(page, "/approvals");
  await page.locator("section").filter({ hasText: number }).getByRole("button", { name: "Refuse", exact: true }).click();
  await page.getByRole("dialog").getByLabel("Tell the buyer why").fill("We have enough of these."); await page.getByRole("button", { name: "Refuse order" }).click();
  await expect(page.getByText("Refused. The buyer gets your reason.")).toBeVisible(); await expect(page.getByText(number)).toHaveCount(0);
  await page.goto("/trade-desk/orders"); await page.getByRole("link", { name: number, exact: true }).click();
  // The list has cancelled orders too, so wait for the order itself.
  await expect(page.getByRole("heading", { level: 1, name: number })).toBeVisible();
  await expect(page.getByText("Cancelled", { exact: true })).toBeVisible(); await expect(page.getByText("Not approved: We have enough of these.")).toBeVisible();
  await expect(page.getByRole("button", { name: /^Pay ₹/ })).toHaveCount(0); await sound(page);
});
test("an approved order is paid afterwards", async ({ page }) => {
  const number = await sendForApproval(page, "STHALI-1 60\nOIL-250 60\nDIYA-S 120");
  await asAdmin(page, "/approvals");
  await page.locator("section").filter({ hasText: number }).getByRole("button", { name: "Approve order" }).click();
  await expect(page.getByText("Approved. Open it under Past orders to pay.")).toBeVisible();
  await page.goto("/trade-desk/orders"); await page.getByRole("link", { name: number, exact: true }).click();
  await expect(page.getByRole("heading", { name: "Pay for this order" })).toBeVisible(); await sound(page);
  const order = page.url();
  await page.getByRole("button", { name: /^Pay ₹/ }).click(); await page.getByRole("button", { name: "Pay successfully" }).click();
  await expect(page.getByText(`Order ${number}`)).toBeVisible();
  await page.goto(order); await expect(page.getByText("Being packed", { exact: true })).toBeVisible(); await expect(page.getByRole("button", { name: /^Pay ₹/ })).toHaveCount(0);
});
test("a wholesale price that rises is shown before the order is taken", async ({ page }) => {
  await page.goto("/trade-desk"); await signInWithCode(page, "kitchen@sahyadri.example.test");
  await page.getByRole("button", { name: "Paste a list" }).click();
  await page.getByLabel("One product on each line").fill("BRUSH-1 48\nSTHALI-1 12\nDIYA-S 24"); await page.getByRole("button", { name: "Add to order" }).click();
  await page.getByRole("link", { name: "Review order" }).click(); await page.getByRole("button", { name: "Send somewhere else" }).click();
  await page.getByLabel("Full name").fill("Price Rise"); await page.getByLabel("Mobile number").fill("9876543210"); await page.getByLabel("House and street").fill("2 Mill Road");
  await page.getByLabel("Pincode").fill("411001"); await page.getByLabel("City or town").fill("Pune"); await page.getByLabel("State").selectOption({ label: "Maharashtra" });
  await page.getByRole("radio", { name: /Test payment/ }).check();
  const send = page.getByRole("button", { name: "Send order" }), total = page.locator("dl").filter({ hasText: "Delivery" }).first().locator("dd").last();
  await expect(send).toBeEnabled(); const before = await total.innerText(); await send.click();
  await expect(page.getByText(/The total has changed/)).toBeVisible(); await expect(total).not.toHaveText(before); await sound(page);
  // Nothing was ordered, the address is still there, and the second press takes the new price.
  await expect(page.getByLabel("House and street")).toHaveValue("2 Mill Road");
  await send.click(); await expect(page.getByRole("button", { name: "Pay successfully" })).toBeVisible();
});
test("a supplier marks an order as sent, once", async ({ page }) => {
  await page.goto("/trade-desk"); await signInWithCode(page, "works@castings.example.test");
  const button = page.getByRole("button", { name: /^Mark as sent:/ }).first(), number = ((await button.getAttribute("aria-label")) ?? "").replace("Mark as sent: ", "");
  await button.click(); const box = page.getByRole("dialog", { name: `Send ${number}` });
  await box.getByRole("button", { name: "Mark as sent" }).click(); await expect(box.getByText("Type who carries it.")).toBeVisible(); await sound(page);
  await box.getByLabel("Courier").fill("Example Couriers"); await box.getByLabel(/^Tracking number/).fill("EX-1001"); await box.getByRole("button", { name: "Mark as sent" }).click();
  await expect(page.getByText(`${number} is marked as sent.`)).toBeVisible(); await expect(page.getByRole("button", { name: `Mark as sent: ${number}` })).toHaveCount(0);
  await expect(page.locator("section").filter({ hasText: number }).getByText("Sent", { exact: true })).toBeVisible(); await sound(page);
});
