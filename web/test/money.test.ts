// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test } from "vitest";
import { format, parse, percent, plain, sum, times } from "../src/lib/money";
import { compact, niceTop } from "../src/ui/chart";

const inr = (amount: number) => ({ amount, currency: "INR" });
test("groups rupees the Indian way and hides empty paise", () => {
  expect(format(inr(10_000_000))).toBe("₹1,00,000");
  expect(format(inr(10_000_050))).toBe("₹1,00,000.50");
  expect(format(inr(149_900), { exact: true })).toBe("₹1,499.00");
  expect(format(inr(5))).toBe("₹0.05");
});
test("signs are real minus signs", () => {
  expect(format(inr(-15_000))).toBe("\u2212₹150");
  expect(format(inr(15_000), { sign: true })).toBe("+₹150");
});
test("follows the currency's own minor digits", () => {
  expect(format({ amount: 1500, currency: "JPY" })).toBe("¥1,500");
  expect(parse("1.5", "JPY")).toBeNull();
});
test("reads what people type, and never guesses", () => {
  expect(parse("₹ 1,00,000.5", "INR")).toEqual(inr(10_000_050));
  expect(parse("1299", "INR")).toEqual(inr(129_900));
  // 1.15 * 100 is 114.99999 in floating point.
  expect(parse("1.15", "INR")).toEqual(inr(115));
  for (const bad of ["", "abc", "1.234", "-5", "1e3"]) expect(parse(bad, "INR")).toBeNull();
});
test("an input value goes back to the same amount", () => {
  for (const amount of [0, 5, 100, 129_950, 10_000_000]) expect(parse(plain(inr(amount)), "INR")).toEqual(inr(amount));
});
test("adds and multiplies whole paise", () => {
  expect(sum([inr(10), inr(20)], "INR")).toEqual(inr(30));
  expect(sum([], "INR")).toEqual(inr(0));
  expect(times(inr(33), 3)).toEqual(inr(99));
});
test("percentages", () => { expect([500, 1250, 25, 1800].map(percent)).toEqual(["5%", "12.5%", "0.25%", "18%"]); });
test("chart labels", () => {
  expect(compact(inr(12_000_000))).toBe("₹1.2 L");
  expect(compact(inr(3_400_000_000))).toBe("₹3.4 Cr");
  expect(niceTop(0)).toBe(1);
  expect(niceTop(870)).toBe(1000);
});
