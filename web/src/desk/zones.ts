// SPDX-License-Identifier: AGPL-3.0-only
// The rules of delivery zones, as the server checks them, so a mistake shows before saving.
import type { Money } from "@lynerrum/client";

export interface ZoneDraft { key: number; rest: boolean; text: string; min: string; max: string; cost: Money | null; free: Money | null; cod: boolean }
export const blankZone = (rest: boolean, currency: string): Omit<ZoneDraft, "key"> => ({ rest, text: "", min: "3", max: "6", cost: { amount: 0, currency }, free: null, cod: true });
const MOST_DAYS = 90;

/** Null when one of them is not the start of a pincode. */
export function readPrefixes(text: string): string[] | null {
  const parts = text.split(/[\s,;]+/).filter(Boolean);
  return parts.length && parts.every((p) => /^[1-9]\d{0,5}$/.test(p)) ? [...new Set(parts)] : null;
}
export type ZoneFaults = Partial<Record<"text" | "min" | "max" | "cost", string>>;
export function checkZones(zones: readonly ZoneDraft[]): Map<number, ZoneFaults> {
  const out = new Map<number, ZoneFaults>(), seen = new Set<string>();
  for (const z of zones) {
    const bad: ZoneFaults = {}, list = z.rest ? [] : readPrefixes(z.text);
    if (!list) bad.text = "Type the first 1 to 6 digits of pincodes, such as 400, 401.";
    const twice = list?.find((p) => seen.has(p));
    if (twice) bad.text = `${twice} is in another zone already.`;
    for (const p of list ?? []) seen.add(p);
    if (!z.min) bad.min = "Type a number of days.";
    if (!z.max) bad.max = "Type a number of days.";
    else if (Number(z.max) < Number(z.min)) bad.max = "This must not be before the earliest day.";
    else if (Number(z.max) > MOST_DAYS) bad.max = `The most is ${MOST_DAYS} days.`;
    if (!z.cost) bad.cost = "Type an amount, or 0 for free delivery.";
    if (Object.keys(bad).length) out.set(z.key, bad);
  }
  return out;
}
/** The zone with the longest start that fits, as the server chooses it. Null when none does. */
export function zoneFor(zones: readonly ZoneDraft[], pincode: string): { zone: ZoneDraft; prefix: string } | null {
  let best: { zone: ZoneDraft; prefix: string } | null = null;
  for (const zone of zones) for (const prefix of zone.rest ? [""] : readPrefixes(zone.text) ?? []) if (pincode.startsWith(prefix) && (!best || prefix.length > best.prefix.length)) best = { zone, prefix };
  return best;
}
