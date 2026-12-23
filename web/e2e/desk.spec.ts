// SPDX-License-Identifier: AGPL-3.0-only
import { confirmItIsYou, expect, signInToDesk, sound, test } from "./help";

test("every desk screen is accessible and fits the screen", async ({ page }) => {
  test.setTimeout(240_000);
  await page.goto("/desk"); await expect(page.getByLabel("Email")).toBeVisible(); await sound(page);
  await signInToDesk(page);
  for (const path of ["", "/orders", "/returns", "/reviews", "/products", "/products/new", "/products/import", "/categories", "/stock", "/places", "/prices", "/offers", "/customers", "/trade", "/reports/sales", "/reports/gst", "/compliance", "/journal", "/settings/delivery", "/settings/payments", "/settings/shop", "/settings/staff", "/settings/google", "/settings/keys", "/settings/webhooks", "/settings/extensions", "/settings/embedding", "/settings/data", "/security"]) {
    await test.step(path || "today", async () => { await page.goto(`/desk${path}`); await expect(page.getByRole("heading", { level: 1 })).toBeVisible(); await expect(page.getByText("Loading")).toHaveCount(0); await sound(page); });
  }
});
test("staff dispatch an order", async ({ page }) => {
  await signInToDesk(page); await page.goto("/desk/orders?state=paid");
  await page.getByRole("table").getByRole("link").first().click();
  await page.getByRole("button", { name: "Dispatch", exact: true }).click(); await sound(page);
  await page.getByLabel("Courier").fill("India Post");
  await page.getByRole("button", { name: /^Dispatch \d+ items/ }).click();
  await expect(page.getByRole("heading", { name: "Parcels" })).toBeVisible();
});
test("a refund asks for a fresh sign-in, and is done only when the worker sent it", async ({ page, isMobile }) => {
  await signInToDesk(page); await page.goto("/desk/orders?state=completed");
  // The mock remembers what the first project refunded, so the second takes the next order.
  await page.getByRole("table").getByRole("link").nth(isMobile ? 1 : 0).click();
  await page.getByRole("button", { name: "Refund", exact: true }).click();
  await page.getByLabel("Amount").fill("100"); await page.getByLabel("Reason").fill("Dented lid");
  await page.getByRole("button", { name: "Refund ₹100" }).click();
  await confirmItIsYou(page);
  // The worker sends the money a little later, so the page must not call it refunded yet.
  await expect(page.getByText("Refund on its way", { exact: true })).toBeVisible(); await expect(page.getByText("Partly refunded")).toHaveCount(0); await sound(page);
  await expect(page.getByText("Partly refunded").first()).toBeVisible(); await expect(page.getByText("Refund on its way", { exact: true })).toHaveCount(0);
});
test("people see only what they may open", async ({ page }) => {
  await signInToDesk(page, "packer@example.test");
  await page.goto("/desk/settings/staff");
  await expect(page.getByRole("heading", { name: "This screen is closed to you" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Staff", exact: true })).toHaveCount(0);
});
test("the palette opens any screen from the keyboard", async ({ page, isMobile }) => {
  test.skip(isMobile, "phones have no Ctrl key");
  await signInToDesk(page); await page.keyboard.press("Control+k");
  await page.getByRole("combobox").fill("webh"); await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { name: "Webhooks", level: 1 })).toBeVisible();
});
test("delivery rules are checked before they are saved", async ({ page, isMobile }) => {
  // The mock remembers what the first project saved.
  const start = isMobile ? "560" : "400";
  await signInToDesk(page); await page.goto("/desk/settings/delivery");
  await page.getByRole("button", { name: "Add a zone" }).click();
  await page.getByRole("button", { name: "Save delivery rules" }).click();
  await expect(page.getByText("Type the first 1 to 6 digits")).toBeVisible(); await sound(page);
  await page.getByLabel("Pincodes that start with").last().fill(start);
  await page.getByLabel("Pincode", { exact: true }).fill(`${start}001`);
  await expect(page.getByText(`Pincodes that start with ${start}: 3 to 6 days.`)).toBeVisible();
  await page.getByRole("button", { name: "Save delivery rules" }).click();
  await expect(page.getByText("Everything is saved.")).toBeVisible();
});
test("a claim without evidence is refused in plain words", async ({ page }) => {
  await signInToDesk(page); await page.goto("/desk/settings/shop");
  await page.getByLabel("One line about the shop").fill("Now 50% off"); await page.getByRole("button", { name: "Save settings" }).click(); await confirmItIsYou(page);
  await expect(page.getByText("Reword one text, then save again.")).toBeVisible(); await expect(page.getByText(/The line about the shop says/)).toBeVisible(); await sound(page);
});
test("payment keys need a fresh sign-in and are not shown again", async ({ page, isMobile }) => {
  // The mock remembers the keys that the first project saved.
  const key = isMobile ? "rzp_test_phone" : "rzp_test_desktop", change = page.getByRole("button", { name: "Change keys" });
  await signInToDesk(page); await page.goto("/desk/settings/payments");
  await page.getByLabel("Take UPI, cards and net banking").check();
  if (await change.isVisible()) await change.click();
  await page.getByLabel("Key ID").fill(key); await page.getByLabel("Key secret").fill("example-only"); await page.getByLabel("Webhook secret").fill("example-only-sixteen"); await sound(page);
  await page.getByRole("button", { name: "Save payment settings" }).click();
  await confirmItIsYou(page);
  await expect(page.getByText(key)).toBeVisible(); await expect(page.getByLabel("Key secret")).toHaveCount(0);
});
test("the dialogs of settings are accessible", async ({ page }) => {
  await signInToDesk(page);
  await page.goto("/desk/settings/webhooks"); await page.getByRole("button", { name: /^Messages to/ }).first().click(); await page.getByRole("button", { name: "Send a test" }).click();
  await expect(page.getByRole("dialog").getByText("Test", { exact: true }).first()).toBeVisible(); await expect(page.getByRole("dialog").getByText("Waiting")).toHaveCount(0); await sound(page);
  await page.goto("/desk/settings/extensions"); await page.getByRole("button", { name: "Try" }).first().click(); await sound(page);
  await page.getByRole("dialog").getByLabel("Product").selectOption({ index: 1 }); await page.getByRole("button", { name: "Run it" }).click(); await expect(page.getByText(/It answered/)).toBeVisible();
  await page.goto("/desk/settings/extensions"); await sound(page); await page.getByLabel(/^If .* fails$/).selectOption("allow"); await confirmItIsYou(page); await expect(page.getByText(/fails, the order is taken/)).toBeVisible();
});
test("staff add a note and record goods that came back", async ({ page }) => {
  await signInToDesk(page); await page.goto("/desk/orders?state=completed");
  await page.getByRole("table").getByRole("link").last().click();
  await page.getByLabel("Add a note").fill("Rang the customer"); await page.getByRole("button", { name: "Add note" }).click();
  await expect(page.getByText("Note: Rang the customer").first()).toBeVisible();
  await page.getByRole("button", { name: "Record a return" }).click();
  const box = page.getByRole("dialog"); await box.getByRole("button", { name: /^(More|Add|One more)/ }).first().click();
  await box.getByLabel("Reason").fill("Sent back by post"); await sound(page); await box.getByRole("button", { name: "Record return" }).click();
  await expect(page.getByRole("heading", { name: "Returns", exact: true })).toBeVisible();
  // One step after the other, and the choice about the stock comes when the goods arrive.
  await page.getByRole("button", { name: "Approve", exact: true }).last().click();
  await page.getByRole("button", { name: "It arrived" }).last().click();
  await expect(box.getByLabel("Put the items back in stock")).toBeChecked(); await sound(page);
  await box.getByLabel("Put the items back in stock").uncheck(); await box.getByRole("button", { name: "It arrived" }).click();
  await expect(page.getByText("Return arrived, not fit for sale").first()).toBeVisible();
});
test("orders are found by day and by the start of their number", async ({ page }) => {
  await signInToDesk(page); await page.goto("/desk/orders");
  const day = new Intl.DateTimeFormat("en-CA", { timeZone: "Asia/Kolkata" }), first = page.getByRole("table").getByRole("link").first();
  await expect(first).toBeVisible(); const number = await first.innerText();
  await page.getByLabel("From").fill(day.format(new Date(Date.now() - 7 * 86_400_000))); await page.getByLabel("To", { exact: true }).fill(day.format(new Date()));
  await expect(page).toHaveURL(/from=.*to=/); await expect(first).toBeVisible();
  await page.getByLabel("Find an order").fill(number); await expect(page.getByRole("table").getByRole("link")).toHaveCount(1); await expect(first).toHaveText(number);
});
test("a new shop is led to its legal details before anything can be saved", async ({ page }) => {
  // The mock's shop is set up already, so only this page sees it as new, and what it saves goes no further.
  let saved: { legal?: Record<string, unknown> } = {};
  await page.route("**/v1/settings/shop", async (route) => {
    if (route.request().method() !== "GET") { saved = route.request().postDataJSON() as typeof saved; await route.fulfill({ json: saved }); return; }
    const answer = await route.fetch(), body = await answer.json() as Record<string, unknown>;
    await route.fulfill({ response: answer, json: { ...body, legal: { business_name: "", address: "", gstin: null, support_email: "", support_phone: "", grievance_officer: "" } } });
  });
  await signInToDesk(page); await page.goto("/desk");
  await page.getByRole("link", { name: "Fill in the legal details" }).click();
  await expect(page.getByText("Fill in the legal details first.")).toBeVisible(); await expect(page.getByLabel("Registered name")).toBeFocused(); await sound(page);
  await page.getByLabel("Registered name").fill("Lohar Kitchen Private Limited"); await page.getByRole("button", { name: "Save settings" }).click();
  await expect(page.getByLabel("Address", { exact: true })).toBeFocused(); await expect(page.getByText("Type the address of the business.")).toBeVisible(); await sound(page);
  await page.getByLabel("Address", { exact: true }).fill("Unit 4, Example Industrial Estate, Pune"); await page.getByLabel("Support email").fill("help@lohar.example.test");
  await page.getByLabel("Support phone").fill("020 5550 0142"); await page.getByLabel("Grievance officer").fill("Grievance desk ");
  await page.getByRole("button", { name: "Save settings" }).click(); await expect(page.getByText("Settings saved. Shoppers see them now.")).toBeVisible();
  expect(saved.legal?.["grievance_officer"]).toBe("Grievance desk"); await expect(page.getByText("Fill in the legal details first.")).toHaveCount(0);
});
test("the shop's data comes as one file, after a fresh sign-in", async ({ page }) => {
  await signInToDesk(page); await page.goto("/desk/settings/data"); await expect(page.getByRole("heading", { level: 1, name: "Take your data" })).toBeVisible(); await sound(page);
  await page.getByRole("button", { name: "Make a new file" }).click();
  await confirmItIsYou(page);
  await page.getByRole("button", { name: "Download", exact: true }).first().click({ timeout: 20_000 }); await sound(page);
  const file = page.waitForEvent("download"); await page.getByRole("dialog").getByRole("button", { name: "Download", exact: true }).click();
  expect((await file).suggestedFilename()).toMatch(/^shop-data-.*\.ndjson$/);
});
test("a refused review needs a reason", async ({ page }) => {
  await signInToDesk(page); await page.goto("/desk/reviews");
  await page.getByRole("button", { name: "Refuse", exact: true }).first().click();
  const box = page.getByRole("dialog"); await expect(box.getByText("Choose a reason.", { exact: true })).toBeVisible(); await sound(page);
  await box.getByLabel("Reason").selectOption("spam"); await box.getByRole("button", { name: "Refuse review" }).click();
  await expect(page.getByText("Review refused.")).toBeVisible();
});
test("a transfer counts once, and a mistyped one is taken back with a reason", async ({ page }) => {
  const reference = `UTR ${Date.now()}`;
  await signInToDesk(page); await page.goto("/desk/trade");
  await page.getByRole("link", { name: "Hotel Sahyadri" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Hotel Sahyadri"); await sound(page);
  const record = async (typed: string) => {
    await page.getByRole("button", { name: "Record a payment" }).click();
    await page.getByRole("dialog").getByLabel("Amount received").fill("100"); await page.getByRole("dialog").getByLabel("Bank reference").fill(typed);
    await page.getByRole("dialog").getByRole("button", { name: "Record payment" }).click();
  };
  await record(reference); await confirmItIsYou(page); await expect(page.getByRole("dialog")).toHaveCount(0);
  // Spaces and small letters do not make another transfer.
  await record(reference.toLowerCase().replace(" ", ""));
  await expect(page.getByRole("dialog").getByText(/is recorded already/)).toBeVisible(); await sound(page);
  await page.getByRole("dialog").getByRole("button", { name: "Close" }).click();
  await page.getByRole("button", { name: `Take back the payment ${reference}`, exact: true }).click();
  await page.getByLabel("What was wrong?").fill("Wrong amount"); await sound(page);
  await page.getByRole("button", { name: "Take back payment", exact: true }).click();
  await expect(page.getByText(/You: Wrong amount/).first()).toBeVisible();
});
test("staff choose the products that a supplier sends", async ({ page }) => {
  await signInToDesk(page); await page.goto("/desk/trade");
  await page.getByRole("link", { name: "Kolhapur Castings" }).click();
  await page.getByRole("button", { name: "Choose products" }).click();
  const box = page.getByRole("dialog"); await expect(box.getByRole("checkbox").first()).toBeVisible(); await sound(page);
  await box.getByRole("button", { name: "Save products" }).click();
  await expect(page.getByText("Products saved.")).toBeVisible();
});
test("a report asks for at most 366 days", async ({ page }) => {
  await signInToDesk(page); await page.goto("/desk/reports/sales?from=2024-01-01&to=2026-01-01");
  await expect(page.getByText("Choose at most 366 days.")).toBeVisible(); await sound(page);
});
test("money, access and personal data ask who you are, and then go on by themselves", async ({ page, isMobile }) => {
  test.setTimeout(120_000);
  // A confirmation counts for ten minutes, so each action gets a sign-in of its own.
  const again = async (path: string) => { await page.context().clearCookies(); await signInToDesk(page); await page.goto(`/desk${path}`); };
  const site = `https://${isMobile ? "phone" : "desktop"}.example.test`;
  await again("/settings/embedding"); await page.getByLabel("Add a website").fill(site); await page.getByRole("button", { name: "Add website" }).click();
  await confirmItIsYou(page); await expect(page.getByText(site, { exact: true })).toBeVisible();
  await again("/settings/extensions"); await page.getByRole("button", { name: "Upload" }).click();
  const upload = page.getByRole("dialog"); await upload.getByLabel("Name").fill(`Rule ${isMobile ? "two" : "one"}`); await upload.getByLabel("File").setInputFiles({ name: "rule.wasm", mimeType: "application/wasm", buffer: Buffer.from([0, 97, 115, 109]) });
  await upload.getByRole("button", { name: "Upload" }).click(); await confirmItIsYou(page); await expect(page.getByText("Uploaded. Try it, then switch it on.")).toBeVisible();
  await again("/trade"); await page.getByRole("link", { name: "Hotel Sahyadri" }).click(); await page.getByRole("button", { name: "Change terms" }).click();
  await page.getByLabel("Credit limit").fill(isMobile ? "600000" : "550000"); await page.getByRole("button", { name: "Save account" }).click();
  await confirmItIsYou(page); await expect(page.getByText("Account saved.")).toBeVisible();
  await again("/customers"); await page.getByRole("link", { name: isMobile ? "Dev M." : "Farah K." }).click();
  await page.getByRole("button", { name: "Erase personal data" }).click(); await page.getByRole("dialog").getByRole("button", { name: "Erase personal data" }).click();
  await confirmItIsYou(page); await expect(page.getByText("Personal data erased.")).toBeVisible();
});
test("cash from the courier is recorded after a fresh sign-in", async ({ page }) => {
  // Each project records another order: the first one is paid afterwards.
  await signInToDesk(page); await page.goto("/desk/orders?state=fulfilling");
  const owed = page.locator("tr").filter({ hasText: "Not paid yet" }).first();
  await owed.getByRole("link").click(); await page.getByRole("button", { name: "Record payment" }).click();
  await page.getByRole("dialog").getByRole("button", { name: /^Record ₹/ }).click(); await confirmItIsYou(page);
  await expect(page.getByText("Payment recorded.")).toBeVisible(); await expect(page.getByRole("button", { name: "Record payment" })).toHaveCount(0);
});
test("a refund that the gateway refused is sent again", async ({ page }) => {
  await signInToDesk(page); await page.getByRole("link", { name: /refused refunds? to send again/ }).click();
  await expect(page.getByRole("button", { name: "Refund refused" })).toHaveAttribute("aria-pressed", "true"); await sound(page);
  // Each project sends one of the two again.
  await page.getByRole("table").getByRole("link", { name: /^LK-/ }).first().click();
  await expect(page.getByText(/The payment service refused to send back ₹/)).toBeVisible(); await expect(page.getByText("Cancelled", { exact: true })).toBeVisible(); await sound(page);
  await page.getByRole("button", { name: "Refund again" }).click(); await confirmItIsYou(page);
  await expect(page.getByText("Refund on its way", { exact: true })).toBeVisible(); await expect(page.getByRole("button", { name: "Refund again" })).toHaveCount(0);
  await expect(page.getByText("Refunded", { exact: true }).first()).toBeVisible(); await expect(page.getByText("Refund on its way", { exact: true })).toHaveCount(0);
});
test("an order whose money the bank took back is not sent", async ({ page }) => {
  await signInToDesk(page); await page.goto("/desk/orders?q=LK-20383"); await page.getByRole("link", { name: "LK-20383" }).click();
  await expect(page.getByText(/The buyer's bank took back ₹.* do not send its products/)).toBeVisible(); await sound(page);
  await expect(page.getByRole("button", { name: "Dispatch" })).toHaveCount(0); await expect(page.getByRole("button", { name: "Refund", exact: true })).toHaveCount(0);
});
