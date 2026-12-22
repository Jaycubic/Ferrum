// SPDX-License-Identifier: AGPL-3.0-only
import { expect, sound, test } from "./help";

test("the operator runs shops without seeing inside them", async ({ page }) => {
  await page.goto("/operator"); await expect(page.getByLabel("Email")).toBeVisible(); await sound(page);
  await page.getByLabel("Email").fill("operator@example.test"); await page.getByLabel("Password").fill("lynerrum-demo"); await page.getByLabel(/Code/).fill("123456");
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByRole("heading", { name: "Shops", level: 1 })).toBeVisible();
  for (const path of ["", "/new", "/plans", "/health", "/trail"]) { await page.goto(`/operator${path}`); await expect(page.getByRole("heading", { level: 1 })).toBeVisible(); await expect(page.getByText("Loading")).toHaveCount(0); await sound(page); }
  await page.goto("/operator"); await page.getByRole("table").getByRole("link").first().click();
  await expect(page.getByRole("heading", { name: "Domains" })).toBeVisible(); await sound(page);
});
test("a new operator joins by a link and an authenticator", async ({ page }) => {
  await page.goto("/operator/invite/demo"); await page.getByLabel("New password", { exact: true }).fill("three green kettles sing"); await page.getByLabel("New password again").fill("three green kettles sing"); await sound(page);
  await page.getByRole("button", { name: "Go on" }).click();
  await expect(page.getByRole("img", { name: /QR code/ })).toBeVisible(); await sound(page);
  await page.getByLabel("Code", { exact: true }).fill("123456"); await page.getByRole("button", { name: "Finish" }).click();
  await expect(page.getByRole("heading", { name: "Shops", level: 1 })).toBeVisible();
});
test("a domain is proved, and a change asks for a new sign-in and then goes on", async ({ page, isMobile }) => {
  const host = `${isMobile ? "phone" : "desk"}.proof.example.test`;
  await page.goto("/operator"); await page.getByLabel("Email").fill("operator@example.test"); await page.getByLabel("Password").fill("lynerrum-demo"); await page.getByLabel(/Code/).fill("123456"); await page.getByRole("button", { name: "Sign in" }).click();
  await page.getByRole("link", { name: "Little Press" }).click();
  await page.getByLabel("Add a domain").fill(host); await page.getByRole("button", { name: "Add domain" }).click();
  await expect(page.getByText(`Now prove who owns ${host}.`)).toBeVisible(); await sound(page);
  await page.getByRole("button", { name: "Check now" }).click(); await expect(page.getByText(`Now prove who owns ${host}.`)).toHaveCount(0);
  await page.getByRole("button", { name: `Remove ${host}` }).click(); await page.getByRole("button", { name: "Remove domain" }).click();
  const ask = page.getByRole("dialog", { name: "Confirm it is you" });
  await ask.getByLabel("Password").fill("lynerrum-demo"); await ask.getByLabel(/Code/).fill("123456"); await sound(page); await ask.getByRole("button", { name: "Confirm" }).click();
  await expect(page.getByText("Domain removed.")).toBeVisible();
  await page.getByRole("link", { name: "What operators did" }).click(); await expect(page.getByRole("heading", { level: 1, name: "Trail" })).toBeVisible(); await sound(page);
});
