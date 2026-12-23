// SPDX-License-Identifier: AGPL-3.0-only
// "Continue with Google". The mock stands in for Google and sends the browser straight back.
import { confirmItIsYou, expect, signInToDesk, sound, test } from "./help";

const google = { name: "Continue with Google" };
const refuse = (status: number, code: string) => ({ status, contentType: "application/problem+json", body: JSON.stringify({ type: "about:blank", title: code, status, code, detail: code, request_id: "r1" }) });

test("a customer comes back to the page they wanted, and the address keeps no code", async ({ page }) => {
  await page.goto("/sign-in?next=/account/addresses"); await sound(page);
  await page.getByRole("button", google).click();
  await expect(page).toHaveURL(/\/account\/addresses$/); await expect(page.getByRole("heading", { level: 1 })).toHaveText("Hello, Asha");
});
test("an address that Google cannot vouch for is proven by mail, once", async ({ page }) => {
  let asked = 0;
  await page.route("**/shop/session/google", (route) => {
    const body = route.request().postDataJSON() as { email_code?: string };
    if (!body.email_code) { asked++; return route.fulfill(refuse(409, "code_required")); }
    return body.email_code === "424242" ? route.fallback({ postData: JSON.stringify({ ...body, email_code: undefined }) }) : route.fulfill(refuse(401, "wrong_code"));
  });
  await page.goto("/sign-in"); await page.getByRole("button", google).click();
  await page.getByLabel("Code", { exact: true }).fill("111111"); await sound(page); await page.getByRole("button", { name: "Confirm" }).click();
  await expect(page.getByRole("alert")).toContainText("not right");
  await page.getByRole("button", { name: "Send another code" }).click(); await expect.poll(() => asked).toBe(2);
  await page.getByLabel("Code", { exact: true }).fill("424242"); await page.getByRole("button", { name: "Confirm" }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Hello, Asha");
});
test("Trade gets its own page back", async ({ page }) => {
  await page.goto("/trade-desk"); await page.getByRole("button", google).click(); await expect(page).toHaveURL(/\/trade-desk$/);
});
test("staff still type their app's code, and come back to their screen", async ({ page }) => {
  await page.goto("/desk/orders"); await page.getByRole("button", google).click();
  const code = page.getByLabel("Code from your authenticator app"); await code.fill("000000"); await sound(page);
  await page.getByRole("button", { name: "Confirm" }).click(); await expect(page.getByRole("alert")).toBeVisible();
  await code.fill("123456"); await page.getByRole("button", { name: "Confirm" }).click();
  await expect(page).toHaveURL(/\/desk\/orders$/); await expect(page.getByRole("heading", { level: 1 })).toHaveText("Orders");
});
test("a stopped, forged or refused return explains itself and offers a way on", async ({ page }) => {
  await page.goto("/desk/sign-in/google?error=access_denied"); await expect(page.getByText("You stopped at Google")).toBeVisible(); await sound(page);
  await page.goto("/sign-in/google?code=mock-google&state=forged"); await expect(page.getByRole("alert")).toContainText("Start it again"); await expect(page).toHaveURL(/\/sign-in\/google$/);
  await page.getByRole("link", { name: "Sign in another way" }).click(); await expect(page.getByLabel("Email")).toBeVisible();
  await page.route("**/v1/session/google", (route) => route.fulfill(refuse(401, "google_not_accepted")));
  await page.goto("/desk"); await page.getByRole("button", google).click(); await expect(page.getByRole("alert")).toContainText("Use your email and password");
});
test("the owner switches Google off, and the button goes", async ({ page }) => {
  await signInToDesk(page); await page.goto("/desk/settings/google"); await expect(page.getByLabel("Return address for staff")).toBeVisible();
  const shown = page.getByLabel("Show “Continue with Google”"), save = page.getByRole("button", { name: "Save Google sign-in" });
  await page.getByLabel("Client ID").fill("other.apps.googleusercontent.com"); await save.click(); await expect(page.getByLabel("Client secret")).toHaveAttribute("aria-invalid", "true");
  await page.getByLabel("Client ID").fill("000000000000-example.apps.googleusercontent.com");
  await shown.uncheck(); await save.click(); await confirmItIsYou(page);
  await expect(page.getByText("Google sign-in is off.")).toBeVisible();
  const visitor = await page.context().browser()?.newPage(); if (!visitor) throw new Error("no browser");
  await visitor.goto("/sign-in"); await expect(visitor.getByLabel("Email")).toBeVisible(); await expect(visitor.getByRole("button", google)).toHaveCount(0); await visitor.close();
  await shown.check(); await save.click(); await expect(page.getByText("The Google button is on both sign-in pages.")).toBeVisible();
});
