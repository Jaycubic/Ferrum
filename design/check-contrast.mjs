// SPDX-License-Identifier: Apache-2.0
// Checks every tenant and mode in tokens.css against WCAG 2.2 AA.
// Run: node design/check-contrast.mjs
import { readFileSync } from "node:fs";

const css = readFileSync(new URL("./tokens.css", import.meta.url), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
const blocks = {};
for (const [, selector, body] of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
  const colours = Object.fromEntries([...body.matchAll(/--ly-([\w-]+):\s*(#[0-9a-f]{6})/gi)].map((m) => [m[1], m[2]]));
  // One block can serve several selectors, and one selector can have several blocks.
  for (const one of selector.split(",").map((x) => x.trim())) blocks[one] = { ...blocks[one], ...colours };
}

const luminance = (hex) => {
  const [r, g, b] = [1, 3, 5]
    .map((i) => parseInt(hex.slice(i, i + 2), 16) / 255)
    .map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};
const ratio = (a, b) => {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
};

const pairs = [];
for (const bg of ["bg", "surface", "sunken"]) {
  for (const fg of ["ink", "ink-soft", "accent", "danger", "notice", "success"]) pairs.push([fg, bg, 4.5]);
  pairs.push(["line-strong", bg, 3], ["focus", bg, 3]);
}
for (const tone of ["accent", "danger", "notice", "success"]) pairs.push([tone, `${tone}-soft`, 4.5], ["ink", `${tone}-soft`, 4.5]);
pairs.push(["on-accent", "accent", 4.5], ["on-accent", "accent-strong", 4.5]);

for (const bg of ["brand", "brand-deep", "brand-raised"]) pairs.push(["on-brand", bg, 4.5], ["on-brand-soft", bg, 4.5], ["signal", bg, 3]);
pairs.push(["on-signal", "signal", 4.5], ["on-signal", "signal-strong", 4.5]);

let failures = 0;
let checks = 0;
for (const tenant of ["lynerrum", "terra", "vana"]) {
  for (const mode of ["light", "dark"]) {
    const t = {
      ...blocks[":root"],
      ...(mode === "dark" ? blocks['[data-mode="dark"]'] : {}),
      ...(blocks[`[data-tenant="${tenant}"]`] ?? {}),
      ...(mode === "dark" ? (blocks[`[data-tenant="${tenant}"][data-mode="dark"]`] ?? {}) : {}),
    };
    for (const [fg, bg, min] of pairs) {
      checks++;
      const r = t[fg] && t[bg] ? ratio(t[fg], t[bg]) : 0;
      if (r < min) {
        failures++;
        console.error(`FAIL ${tenant}/${mode}: ${fg} on ${bg} = ${r.toFixed(2)}, needs ${min}`);
      }
    }
  }
}
console.log(`${checks - failures}/${checks} contrast checks passed`);
process.exit(failures ? 1 : 0);
