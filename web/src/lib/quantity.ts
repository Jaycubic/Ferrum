// SPDX-License-Identifier: AGPL-3.0-only
import type { Money, PriceTier } from "@lynerrum/client";

/** The nearest quantity that can be sold: whole packs, rounded up, within stock. */
export function snap(wanted: number, pack: number, available: number): number {
  const size = Math.max(1, Math.trunc(pack));
  const most = Math.floor(Math.max(0, available) / size) * size;
  if (!Number.isFinite(wanted) || wanted <= 0) return 0;
  return Math.min(Math.ceil(Math.trunc(wanted) / size) * size || size, most);
}
/** Says why the number changed, or nothing when it did not. */
export function snapReason(wanted: number, got: number, pack: number, available: number): string {
  if (wanted === got) return "";
  if (got < wanted) return got === 0 ? "None left to order." : `Set to ${got}. ${available} in stock${pack > 1 ? `, in packs of ${pack}` : ""}.`;
  return `Set to ${got}. Sold in packs of ${pack}.`;
}
const sorted = (tiers: readonly PriceTier[]) => [...tiers].sort((a, b) => a.min_quantity - b.min_quantity);
export function unitAt(tiers: readonly PriceTier[], quantity: number): Money | null {
  const steps = sorted(tiers);
  return (steps.findLast((t) => quantity >= t.min_quantity) ?? steps[0])?.unit ?? null;
}
export const nextTier = (tiers: readonly PriceTier[], quantity: number): PriceTier | null =>
  sorted(tiers).find((t) => t.min_quantity > Math.max(quantity, 1)) ?? null;
/** 1 MB is a million bytes, as sellers of storage count. */
export const bytes = (n: number): string => n >= 1e9 ? `${(n / 1e9).toFixed(1)} GB` : n >= 1e6 ? `${Math.round(n / 1e6)} MB` : n ? `${Math.max(1, Math.round(n / 1e3))} KB` : "0 KB";
