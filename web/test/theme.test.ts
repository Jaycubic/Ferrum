// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test } from "vitest";
import { contrast, derive, themeCss } from "../src/lib/theme";

const theme = { accent: "#0b4a7a", font: "anek", radius: 6, mode: "auto", density: "comfortable" } as const;
test("contrast matches the WCAG definition", () => {
  expect(contrast("#000000", "#ffffff")).toBeCloseTo(21, 5);
  expect(contrast("#777777", "#ffffff")).toBeCloseTo(4.48, 2);
});
test("any colour an owner picks can be read, in light and dark", () => {
  for (const accent of ["#0b4a7a", "#ffff00", "#ff69b4", "#ffffff", "#000000", "#7f7f7f", "#00ff88", "#9b2d1f"]) {
    const d = derive(accent); if (!d) throw new Error(accent);
    for (const [mode, grounds] of [[d.light, ["#f3f5f7", "#ffffff", "#e9edf1"]], [d.dark, ["#0f161d", "#18222c", "#121b23"]]] as const) {
      const main = mode["--ly-accent"] ?? "";
      for (const ground of [...grounds, mode["--ly-accent-soft"] ?? "", mode["--ly-on-accent"] ?? ""]) expect(contrast(main, ground), `${accent} on ${ground}`).toBeGreaterThanOrEqual(4.5);
    }
  }
});
test("a good colour is kept and a weak one is reported", () => {
  expect(derive("#0b4a7a")).toMatchObject({ adjusted: false, light: { "--ly-accent": "#0b4a7a" } });
  expect(derive("#ffcc00")?.adjusted).toBe(true);
  for (const bad of ["red", "#fff", "#12345g", ""]) expect(derive(bad)).toBeNull();
});
test("a theme can carry colours and nothing else", () => {
  const css = themeCss(theme, { light: { "--ly-accent": "#0b4a7a", "--ly-x": "red;} body{display:none", "color": "red", "--ly-y": "url(//evil.test)" }, dark: {} });
  expect(css).toContain("--ly-accent:#0b4a7a");
  expect(css).not.toMatch(/display|evil|[{;]color:/);
});
