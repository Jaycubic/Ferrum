// SPDX-License-Identifier: AGPL-3.0-only
import type { Id, Money, TradeRow } from "@lynerrum/client";
import type { TradeMe } from "@lynerrum/client/trade";
import { createContext, use, useCallback, useSyncExternalStore } from "react";

export const TradeSession = createContext<TradeMe | null>(null);
export function useTrade(): TradeMe {
  const me = use(TradeSession);
  if (!me) throw new Error("no trade session");
  return me;
}
export const creditLeft = (me: TradeMe): Money => ({ ...me.organisation.credit_limit, amount: Math.max(0, me.organisation.credit_limit.amount - me.organisation.credit_used.amount) });

/** Whether GST is inside the prices of these rows. A contract and the shop's own list may differ. */
export function taxOf(rows: readonly Pick<TradeRow, "tax_inclusive">[]): "in" | "out" | "mixed" {
  const inside = rows.filter((r) => r.tax_inclusive).length;
  return inside === 0 ? "out" : inside === rows.length ? "in" : "mixed";
}
/** The order being written. It stays on this device, one for each business, until it is sent. */
export type Pad = Readonly<Record<Id, number>>;
const EMPTY: Pad = Object.freeze({});
const pads = new Map<string, Pad>(), heard = new Set<() => void>();
const nameOf = (org: Id) => `lynerrum:pad:${org}`;
export function readPad(text: string | null): Pad {
  try {
    const raw: unknown = JSON.parse(text ?? "");
    if (typeof raw !== "object" || raw === null || Array.isArray(raw)) return EMPTY;
    return Object.fromEntries(Object.entries(raw).filter((e): e is [string, number] => Number.isSafeInteger(e[1]) && (e[1] as number) > 0));
  } catch { return EMPTY; }
}
function load(org: Id): Pad {
  const known = pads.get(org); if (known) return known;
  let text: string | null = null;
  try { text = localStorage.getItem(nameOf(org)); } catch { /* private browsing: the order lives until the tab closes */ }
  const pad = readPad(text); pads.set(org, pad); return pad;
}
export function usePad() {
  const org = useTrade().organisation.id;
  const pad = useSyncExternalStore((run) => { heard.add(run); return () => heard.delete(run); }, () => load(org));
  const save = useCallback((next: Pad) => {
    pads.set(org, next);
    try { localStorage.setItem(nameOf(org), JSON.stringify(next)); } catch { /* same as above */ }
    for (const run of heard) run();
  }, [org]);
  const set = useCallback((id: Id, quantity: number) => { save(Object.fromEntries(Object.entries({ ...load(org), [id]: quantity }).filter(([, n]) => n > 0))); }, [org, save]);
  return { pad, set, save, lines: Object.entries(pad).map(([variant_id, quantity]) => ({ variant_id, quantity })) };
}
