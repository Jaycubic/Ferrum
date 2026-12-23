// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test } from "vitest";
import { claimAt } from "../src/desk/claims";
import { blankZone, checkZones, readPrefixes, zoneFor, type ZoneDraft } from "../src/desk/zones";

const zone = (key: number, text: string, more: Partial<ZoneDraft> = {}): ZoneDraft => ({ key, ...blankZone(false, "INR"), text, ...more });
test("starts of pincodes are read", () => {
  expect(readPrefixes("400, 401 ;4 400")).toEqual(["400", "401", "4"]);
  for (const bad of ["", " ", "0", "4000011", "40a", "-4"]) expect(readPrefixes(bad)).toBeNull();
});
test("the longest start wins, as on the server", () => {
  const all = [zone(1, "4"), zone(2, "400"), zone(3, "", { rest: true })];
  expect(zoneFor(all, "400001")?.zone.key).toBe(2); expect(zoneFor(all, "411001")?.zone.key).toBe(1); expect(zoneFor(all, "110001")?.zone.key).toBe(3);
  expect(zoneFor([zone(1, "4")], "110001")).toBeNull();
});
test("mistakes are found before saving", () => {
  const bad = checkZones([zone(1, "4"), zone(2, "4"), zone(3, "5", { min: "6", max: "2" }), zone(4, "6", { max: "91" }), zone(5, "7", { cost: null }), zone(6, "8")]);
  expect([...bad.keys()]).toEqual([2, 3, 4, 5]); expect(bad.get(3)?.max).toBeDefined(); expect(bad.get(5)?.cost).toBeDefined();
});
test("a refused claim names the place on the page", () => {
  expect(claimAt('`home[1].title` says "50% off". More.')).toBe('Section 2 of the front page says "50% off". More.');
  expect(claimAt('`tagline` says "50% off".')).toBe('The line about the shop says "50% off".');
});
