// SPDX-License-Identifier: AGPL-3.0-only
// Takes the pictures of the landing page from the running interface with its mock data.
//   npm run dev, then: BASE=http://127.0.0.1:7411 node scripts/welcome-shots.mjs [name...]
// PLAYWRIGHT_FROM names another folder to load Playwright from. Every picture exists in light and
// dark, wide (two sizes) and narrow, as public/welcome/<name>-<mode>-<width>.webp.
import { mkdirSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const from = process.env.PLAYWRIGHT_FROM ? pathToFileURL(join(process.env.PLAYWRIGHT_FROM, "x.js")) : import.meta.url;
const { chromium } = createRequire(from)("@playwright/test");
const base = process.env.BASE ?? "http://127.0.0.1:7411", only = process.argv.slice(2);
const out = fileURLToPath(new URL("../public/welcome/", import.meta.url));
mkdirSync(out, { recursive: true });
const LIMIT = 150 * 1024;

const press = (p, name) => p.getByRole("button", { name, exact: true }).click();
const code = async (p, email) => {
  await p.goto(`${base}/trade-desk`); await p.getByLabel("Email").fill(email); await press(p, "Send me a code");
  await p.getByLabel("Code", { exact: true }).fill("424242"); await press(p, "Sign in");
  await p.getByRole("heading", { name: "Write an order" }).waitFor();
};
const signIn = {
  desk: async (p) => {
    await p.goto(`${base}/desk`); await p.getByLabel("Email").fill("asha@example.test"); await p.getByLabel("Password", { exact: true }).fill("lynerrum-demo"); await press(p, "Sign in");
    await p.getByLabel("Code from your authenticator app").fill("123456"); await press(p, "Confirm"); await p.getByRole("heading", { name: "Today" }).waitFor();
  },
  trade: (p) => code(p, "kitchen@sahyadri.example.test"),
  console: async (p) => {
    await p.goto(`${base}/operator`); await p.getByLabel("Email").fill("operator@example.test"); await p.getByLabel("Password", { exact: true }).fill("lynerrum-demo");
    await p.getByLabel(/Code/).first().fill("123456"); await press(p, "Sign in"); await p.getByRole("heading", { name: "Shops" }).waitFor();
  },
};
/** wide and narrow: the size of the window in CSS pixels. The picture is what the window shows. */
const SHOTS = {
  proof: { path: "/p/cast-iron-dosa-tawa", wide: [1360, 800], narrow: [390, 720], ready: async (p, small) => {
    const line = p.locator("details", { hasText: "Why this price" }).first();
    await line.waitFor(); if (!(await line.getAttribute("open").then((v) => v !== null))) await line.locator("summary").click();
    if (small) await p.getByRole("heading", { level: 1 }).evaluate((e) => window.scrollTo(0, e.getBoundingClientRect().top + scrollY - 24));
  } },
  store: { path: "/", wide: [1280, 800], narrow: [390, 700] },
  desk: { sign: "desk", path: "/desk", wide: [1440, 810], narrow: [390, 640] },
  trade: { sign: "trade", path: "/trade-desk", wide: [1160, 720], narrow: [390, 640], ready: async (p) => {
    const boxes = p.getByRole("textbox", { name: /^Quantity of/ }), want = [24, 12, 0, 60, 6];
    for (let i = 0; i < want.length; i++) { const box = boxes.nth(i); if (want[i] && await box.isEnabled().catch(() => false)) { await box.fill(String(want[i])); await box.press("Tab"); } }
    await p.evaluate(() => { document.activeElement?.blur(); window.scrollTo(0, 0); });
  } },
  console: { sign: "console", path: "/operator", wide: [1040, 720], narrow: [390, 560] },
};

// The drawn goods of the theme preview.
if (!only.length || only.includes("goods")) for (const slug of ["cast-iron-dosa-tawa", "terracotta-planter", "cane-basket", "brass-lota"]) {
  const answer = await fetch(`${base}/media/${slug}-0.svg`);
  if (!answer.ok) throw new Error(`no picture of ${slug}`);
  writeFileSync(join(out, `goods-${slug}.svg`), Buffer.from(await answer.arrayBuffer()));
}

const browser = await chromium.launch();
// A page of its own turns PNG into WebP: no image library is needed.
const painter = await browser.newPage();
async function webp(png, width) {
  for (let quality = 0.86; ; quality -= 0.08) {
    const text = await painter.evaluate(async ({ data, width, quality }) => {
      const image = new Image(); image.src = `data:image/png;base64,${data}`; await image.decode();
      const canvas = document.createElement("canvas"); canvas.width = width; canvas.height = Math.round(image.height * width / image.width);
      const c = canvas.getContext("2d"); c.imageSmoothingQuality = "high"; c.drawImage(image, 0, 0, canvas.width, canvas.height);
      const blob = await new Promise((done) => canvas.toBlob(done, "image/webp", quality)), bytes = new Uint8Array(await blob.arrayBuffer());
      let s = ""; for (let i = 0; i < bytes.length; i += 8192) s += String.fromCharCode(...bytes.subarray(i, i + 8192));
      return btoa(s);
    }, { data: png.toString("base64"), width, quality });
    const file = Buffer.from(text, "base64");
    if (file.length <= LIMIT || quality < 0.5) return file;
  }
}
async function take(shot, mode, size, states) {
  const [width, height] = shot[size];
  const context = await browser.newContext({ viewport: { width, height }, deviceScaleFactor: 2, colorScheme: mode, locale: "en-IN", timezoneId: "Asia/Kolkata", reducedMotion: "reduce", ...(states[shot.sign] ? { storageState: states[shot.sign] } : {}) });
  try {
    const page = await context.newPage();
    if (shot.sign && !states[shot.sign]) { await signIn[shot.sign](page); states[shot.sign] = await context.storageState(); }
    await page.goto(base + shot.path); await page.getByRole("heading", { level: 1 }).first().waitFor();
    // Pictures just below the edge load only when they come near it.
    await page.evaluate(async () => { for (const y of [600, 1200, 0]) { window.scrollTo(0, y); await new Promise((done) => setTimeout(done, 250)); } });
    await page.waitForLoadState("networkidle"); await shot.ready?.(page, size === "narrow");
    await page.evaluate(() => Promise.all([document.fonts.ready, ...[...document.images].filter((i) => i.getBoundingClientRect().top < innerHeight).map((i) => i.decode().catch(() => undefined))]));
    await page.waitForTimeout(500);
    return await page.screenshot();
  } finally { await context.close(); }
}
for (const mode of ["light", "dark"]) for (const size of ["wide", "narrow"]) {
  const states = {};
  for (const [name, shot] of Object.entries(SHOTS)) {
    if (only.length && !only.includes(name)) continue;
    // The interface may reload while somebody works on it, so a picture has three tries.
    let png;
    for (let left = 3; !png; left--) {
      try { png = await take(shot, mode, size, states); } catch (error) { if (left === 1) throw error; states[shot.sign] = undefined; }
    }
    for (const w of size === "wide" ? [2000, 1000] : [780]) {
      const file = await webp(png, w); writeFileSync(join(out, `${name}-${mode}-${w}.webp`), file);
      console.log(`${name}-${mode}-${w}.webp`.padEnd(28), `${(file.length / 1024).toFixed(0)} KB`);
    }
  }
}
// What other sites show beside a link to the page: its own first view.
if (!only.length || only.includes("share")) {
  const page = await browser.newPage({ viewport: { width: 1200, height: 630 }, colorScheme: "light", locale: "en-IN", reducedMotion: "reduce" });
  await page.goto(`${base}/welcome`); await page.waitForLoadState("networkidle"); await page.waitForTimeout(500);
  await page.screenshot({ path: join(out, "share.jpg"), type: "jpeg", quality: 82 });
}
await browser.close();
