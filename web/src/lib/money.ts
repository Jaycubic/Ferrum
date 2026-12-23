// SPDX-License-Identifier: AGPL-3.0-only
// Amounts stay whole minor units. Nothing here divides money as a fraction.
import type { Money } from "@lynerrum/client";

export const LOCALE = "en-IN";
const digits = new Map<string, number>();
export function minorDigits(currency: string): number {
  let n = digits.get(currency);
  if (n === undefined) {
    n = new Intl.NumberFormat(LOCALE, { style: "currency", currency }).resolvedOptions().maximumFractionDigits ?? 2;
    digits.set(currency, n);
  }
  return n;
}
const symbols = new Map<string, string>();
export function symbolOf(currency: string): string {
  let s = symbols.get(currency);
  if (s === undefined) {
    s = new Intl.NumberFormat(LOCALE, { style: "currency", currency, currencyDisplay: "narrowSymbol" }).formatToParts(0).find((p) => p.type === "currency")?.value ?? currency;
    symbols.set(currency, s);
  }
  return s;
}
const grouped = new Intl.NumberFormat(LOCALE, { maximumFractionDigits: 0 });

/** ₹1,00,000 for whole rupees and ₹1,00,000.50 otherwise. `exact` always shows the paise. */
export function format(money: Money, options: { exact?: boolean; sign?: boolean } = {}): string {
  const { amount, currency } = money;
  const places = minorDigits(currency);
  const size = Math.abs(amount);
  const unit = 10 ** places;
  const rest = size % unit;
  const whole = (size - rest) / unit;
  const paise = places && (rest || options.exact) ? "." + String(rest).padStart(places, "0") : "";
  const sign = amount < 0 ? "\u2212" : options.sign && amount > 0 ? "+" : "";
  return `${sign}${symbolOf(currency)}${grouped.format(whole)}${paise}`;
}

/** Reads what a person typed. Null when it is not an amount. */
export function parse(text: string, currency: string): Money | null {
  const places = minorDigits(currency);
  const clean = text.replace(/[\s,\u20b9]/g, "");
  const match = /^(\d{1,12})(?:\.(\d*))?$/.exec(clean);
  if (!match) return null;
  const fraction = match[2] ?? "";
  if (fraction.length > places) return null;
  return { amount: Number(match[1]) * 10 ** places + Number(fraction.padEnd(places, "0") || "0"), currency };
}

/** For an input field: 1299.50 without symbol or grouping. */
export function plain(money: Money | null | undefined): string {
  if (!money) return "";
  return format(money).replace(/[^\d.\u2212]/g, "").replace("\u2212", "-");
}

export const zero = (currency: string): Money => ({ amount: 0, currency });
export const times = (money: Money, count: number): Money => ({ amount: money.amount * count, currency: money.currency });
export const sum = (items: readonly Money[], currency: string): Money => ({ amount: items.reduce((n, m) => n + m.amount, 0), currency });
export const percent = (bp: number): string => `${bp % 100 ? (bp / 100).toFixed(bp % 10 ? 2 : 1) : bp / 100}%`;
