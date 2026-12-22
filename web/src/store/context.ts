// SPDX-License-Identifier: AGPL-3.0-only
import type { Category, ShopInfo } from "@lynerrum/client";
import * as shop from "@lynerrum/client/shop";
import { useQueryClient } from "@tanstack/react-query";
import { createContext, use, useCallback, useState } from "react";
import { keyOf, useGet, useSend } from "../lib/api";

export const ShopContext = createContext<ShopInfo | null>(null);
export function useShop(): ShopInfo {
  const info = use(ShopContext);
  if (!info) throw new Error("outside the shop");
  return info;
}
export const childrenOf = (all: readonly Category[], id: string | null) => all.filter((c) => c.parent_id === id).sort((a, b) => a.position - b.position || a.name.localeCompare(b.name));

export const useCart = () => useGet(shop.cart(), { stale: 15_000 });
/** Each call answers with the whole cart, so nothing is fetched again. */
export function useSetLine(done?: () => void) {
  const client = useQueryClient();
  return useSend(shop.setLine, { done: (cart) => { client.setQueryData(keyOf(shop.cart()), cart); done?.(); }, failed: () => void client.invalidateQueries({ queryKey: keyOf(shop.cart()) }) });
}

/** Tells the cart where to deliver, so that its total has the delivery cost. */
export function useSetPincode() {
  const client = useQueryClient();
  return useSend(shop.setPincode, { done: (cart) => client.setQueryData(keyOf(shop.cart()), cart) });
}

const KEY = "lynerrum-pincode";
export function usePincode(): [string, (pin: string) => void] {
  const [pin, setPin] = useState(() => { try { return localStorage.getItem(KEY) ?? ""; } catch { return ""; } });
  const save = useCallback((next: string) => { setPin(next); try { localStorage.setItem(KEY, next); } catch { /* private window */ } }, []);
  return [pin, save];
}
