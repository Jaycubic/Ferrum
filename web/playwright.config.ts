// SPDX-License-Identifier: AGPL-3.0-only
// Without E2E_BASE_URL this builds the site and runs it on the mock, under the real content policy.
import { defineConfig, devices } from "@playwright/test";

const outside = process.env["E2E_BASE_URL"], ci = Boolean(process.env["CI"]);
export default defineConfig({
  testDir: "e2e",
  // The mock keeps one memory, so tests run one after another.
  workers: 1, fullyParallel: false, retries: ci ? 1 : 0, forbidOnly: ci,
  reporter: ci ? [["github"], ["html", { open: "never" }]] : "list",
  timeout: 60_000, expect: { timeout: 15_000 },
  use: { baseURL: outside ?? "http://127.0.0.1:7412", locale: "en-IN", timezoneId: "Asia/Kolkata", trace: "retain-on-failure", screenshot: "only-on-failure" },
  projects: [
    { name: "desktop", use: { ...devices["Desktop Chrome"], viewport: { width: 1440, height: 900 } } },
    { name: "phone", use: { ...devices["Pixel 7"], viewport: { width: 360, height: 780 } } },
  ],
  ...(outside ? {} : { webServer: { command: "npm run build && npm run mock", env: { PORT: "7412", MOCK_FRESH: "0" }, url: "http://127.0.0.1:7412/", reuseExistingServer: !ci, timeout: 120_000 } }),
});
