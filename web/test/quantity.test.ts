// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test } from "vitest";
import { nextTier, snap, snapReason, unitAt } from "../src/lib/quantity";
import { readPad } from "../src/trade/session";

const inr = (amount: number) => ({ amount, currency: "INR" });
const tiers = [{ min_quantity: 50, unit: inr(80) }, { min_quantity: 1, unit: inr(100) }, { min_quantity: 10, unit: inr(90) }];
test("rounds up to whole packs and stays within stock", () => {
  expect(snap(7, 6, 100)).toBe(12);
  expect(snap(12, 6, 100)).toBe(12);
  expect(snap(100, 6, 20)).toBe(18);
  expect(snap(5, 6, 4)).toBe(0);
  for (const bad of [0, -3, NaN, Infinity]) expect(snap(bad, 1, 10)).toBe(0);
});
test("says why the number changed", () => {
  expect(snapReason(12, 12, 6, 100)).toBe("");
  expect(snapReason(7, 12, 6, 100)).toBe("Set to 12. Sold in packs of 6.");
  expect(snapReason(100, 18, 6, 20)).toBe("Set to 18. 20 in stock, in packs of 6.");
  expect(snapReason(1, 0, 1, 0)).toBe("None left to order.");
});
test("finds the price for a quantity in any order of tiers", () => {
  expect([1, 9, 10, 49, 50, 999].map((n) => unitAt(tiers, n)?.amount)).toEqual([100, 100, 90, 90, 80, 80]);
  expect(unitAt([], 1)).toBeNull();
  expect(nextTier(tiers, 10)?.min_quantity).toBe(50);
  expect(nextTier(tiers, 50)).toBeNull();
});
test("a damaged saved order is dropped, not trusted", () => {
  expect(readPad('{"a":3,"b":-1,"c":"x","d":1.5}')).toEqual({ a: 3 });
  for (const bad of [null, "", "[1]", "null", "{"]) expect(readPad(bad)).toEqual({});
});
