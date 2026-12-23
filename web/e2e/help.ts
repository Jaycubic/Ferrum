// SPDX-License-Identifier: AGPL-3.0-only
import AxeBuilder from "@axe-core/playwright";
import { expect, test as base, type Page } from "@playwright/test";

/** Every test also fails on a console error, so a broken content policy cannot hide. */
export const test = base.extend<{ quiet: undefined }>({
  quiet: [async ({ page }, use) => {
    const heard: string[] = [];
    page.on("pageerror", (e) => heard.push(e.message));
    // A refused request is part of some tests; the browser logs it as an error of its own.
    page.on("console", (m) => { if (m.type() === "error" && !/Failed to load resource/.test(m.text())) heard.push(m.text()); });
    await use(undefined);
    expect(heard, "console errors").toEqual([]);
  }, { auto: true }],
});
export { expect };

/** WCAG 2.2 AA, and nothing wider than the screen. */
export async function sound(page: Page) {
  await page.evaluate(() => Promise.all(document.getAnimations().map((a) => a.finished.catch(() => undefined))));
  const { violations } = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
  expect(violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(" ")).join(" | ")}`)).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), "sideways scroll").toBeLessThanOrEqual(0);
}
export const signInWithCode = async (page: Page, email: string) => {
  await page.getByLabel("Email").fill(email);
  await page.getByRole("button", { name: "Send me a code" }).click();
  await page.getByLabel("Code", { exact: true }).fill("424242");
  await page.getByRole("button", { name: "Sign in" }).click();
};
export const signInToDesk = async (page: Page, email = "asha@example.test") => {
  await page.goto("/desk");
  await page.getByLabel("Email").fill(email);
  await page.getByLabel("Password").fill("lynerrum-demo");
  await page.getByRole("button", { name: "Sign in" }).click();
  if (email.startsWith("asha")) {
    await page.getByLabel("Code from your authenticator app").fill("123456");
    await page.getByRole("button", { name: "Confirm" }).click();
  }
  await expect(page.getByRole("heading", { level: 1 })).not.toHaveText("Sign in");
};
/** What every sensitive action asks for when the sign-in is old. The action then goes on by itself. */
export const confirmItIsYou = async (page: Page) => {
  const ask = page.getByRole("dialog", { name: "Confirm it is you" });
  await ask.getByLabel("Password").fill("lynerrum-demo"); await ask.getByLabel(/Code/).fill("123456"); await ask.getByRole("button", { name: "Confirm" }).click();
  await expect(ask).toHaveCount(0);
};
