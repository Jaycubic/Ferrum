// SPDX-License-Identifier: AGPL-3.0-only
// Colour rules for the theme editor. The server decides; this shows the same answer early.
import type { ShopInfo, Theme } from "@lynerrum/client";

type Rgb = [number, number, number];
const HEX = /^#[0-9a-f]{6}$/i;
const rgb = (hex: string): Rgb => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16)) as Rgb;
const hexOf = (c: Rgb) => "#" + c.map((v) => Math.round(Math.min(255, Math.max(0, v))).toString(16).padStart(2, "0")).join("");
const mix = (a: string, b: string, share: number) => { const x = rgb(a), y = rgb(b); return hexOf(x.map((v, i) => v + ((y[i] ?? 0) - v) * share) as Rgb); };

export function luminance(hex: string): number {
  const [r, g, b] = rgb(hex).map((v) => v / 255).map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4)) as Rgb;
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
export function contrast(a: string, b: string): number {
  const x = luminance(a), y = luminance(b);
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}
const LIGHT = ["#f3f5f7", "#ffffff", "#e9edf1"];
const DARK = ["#0f161d", "#18222c", "#121b23"];
const passes = (color: string, grounds: readonly string[]) => grounds.every((g) => contrast(color, g) >= 4.5);
/** Moves a colour towards black or white in small steps until it can be read. */
function until(color: string, towards: string, grounds: (c: string) => readonly string[]): string {
  for (let i = 0; i <= 50; i++) { const c = mix(color, towards, i / 50); if (passes(c, grounds(c))) return c; }
  return towards;
}

export interface Derived { light: Record<string, string>; dark: Record<string, string>; adjusted: boolean; ratio: number }
export function derive(accent: string): Derived | null {
  if (!HEX.test(accent)) return null;
  const asked = accent.toLowerCase();
  const softLight = (c: string) => mix(c, "#ffffff", 0.88), softDark = (c: string) => mix(c, "#0f161d", 0.78);
  const light = until(asked, "#000000", (c) => [...LIGHT, softLight(c)]);
  const dark = until(asked, "#ffffff", (c) => [...DARK, softDark(c)]);
  const roles = (accent: string, strong: string, soft: string, on: string) =>
    ({ "--ly-accent": accent, "--ly-accent-strong": strong, "--ly-accent-soft": soft, "--ly-on-accent": on, "--ly-focus": accent });
  return {
    light: roles(light, mix(light, "#000000", 0.35), softLight(light), "#ffffff"),
    dark: roles(dark, mix(dark, "#ffffff", 0.35), softDark(dark), "#0f161d"),
    adjusted: light !== asked,
    ratio: Math.min(...LIGHT.map((g) => contrast(asked, g))),
  };
}

const FONTS: Record<Theme["font"], string> = {
  anek: '"Anek Latin", "Anek Devanagari", system-ui, sans-serif',
  system: "system-ui, sans-serif",
  serif: 'Georgia, "Noto Serif Devanagari", serif',
};
const SAFE_NAME = /^--ly-[a-z0-9-]+$/;
const SAFE_VALUE = /^[#\w\s.,"'%()-]{1,200}$/;
const block = (selector: string, vars: Record<string, string>) =>
  `${selector}{${Object.entries(vars).filter(([k, v]) => SAFE_NAME.test(k) && SAFE_VALUE.test(v)).map(([k, v]) => `${k}:${v}`).join(";")}}`;

export function themeCss(theme: Theme, css: ShopInfo["theme_css"], scope = ":root"): string {
  const shared = { "--ly-font": FONTS[theme.font] ?? FONTS.anek, "--ly-radius": `${Math.min(24, Math.max(0, Math.trunc(theme.radius)))}px` };
  const dark = scope === ":root" ? ':root[data-mode="dark"]' : `${scope}[data-mode="dark"]`;
  return block(scope, { ...shared, ...css.light }) + block(dark, { ...shared, ...css.dark });
}
let sheet: CSSStyleSheet | null = null;
/** A constructed sheet works under a content policy that forbids inline styles. */
export function applyTheme(info: Pick<ShopInfo, "theme" | "theme_css">): void {
  if (!sheet) { sheet = new CSSStyleSheet(); document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet]; }
  sheet.replaceSync(themeCss(info.theme, info.theme_css));
  setModeRule(info.theme.mode);
}

export type Mode = "auto" | "light" | "dark";
const KEY = "lynerrum-mode";
let rule: Mode = "auto";
/** What the page around a panel asked for. It is not saved: it belongs to that page. */
let host: Mode | null = null;
const media = () => window.matchMedia("(prefers-color-scheme: dark)");
export function chosenMode(): Mode | null {
  try { const v = localStorage.getItem(KEY); return v === "light" || v === "dark" || v === "auto" ? v : null; } catch { return null; }
}
function paint(): void {
  const mode = host ?? chosenMode() ?? rule;
  const now = mode === "auto" ? (media().matches ? "dark" : "light") : mode;
  document.documentElement.dataset["mode"] = now;
  document.documentElement.style.colorScheme = now;
}
export function setModeRule(mode: Mode): void { rule = mode; paint(); }
export function chooseMode(mode: Mode): void {
  try { localStorage.setItem(KEY, mode); } catch { /* private window: the choice lasts for this visit */ }
  rule = mode; host = null; paint();
}
export function followHost(mode: "light" | "dark"): void { host = mode; paint(); }
export function watchMode(): void { media().addEventListener("change", paint); paint(); }
