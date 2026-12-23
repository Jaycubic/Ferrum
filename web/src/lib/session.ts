// SPDX-License-Identifier: AGPL-3.0-only
// The end of a session, the same in every workspace. Emptying the cache is not enough: a query that is on the
// screen keeps its last answer until something redraws it. So the session itself is asked for again, which
// brings back the sign-in page, and everything the person had loaded is dropped before that is drawn.
import type { Call } from "@lynerrum/client";
import { hashKey } from "@tanstack/react-query";
import { useCallback, useEffect, useRef } from "react";
import { keyOf, onSignedOut, queries, useSend } from "./api";
import { isStatus } from "./problem";

/** What anyone may see in the shop. It may stay when a person leaves. */
export const PUBLIC = ["/shop/info", "/shop/products", "/shop/delivery", "/shop/cart", "/v1/session/options"];
const isPublic = (path: string) => PUBLIC.some((p) => path === p || path.startsWith(`${p}/`));

/** Drops what a person loaded and asks who is there now. */
export function forget(session: Call<unknown>): void {
  const key = keyOf(session), hash = hashKey(key);
  void queries.resetQueries({ queryKey: key, exact: true });
  queries.removeQueries({ predicate: (q) => q.queryHash !== hash && !isPublic(String(q.queryKey[0])) });
  // The cart belongs to the browser, but the server decides what is left in it now.
  void queries.invalidateQueries({ predicate: (q) => q.queryKey[0] === "/shop/cart" });
}
const openChannel = () => typeof BroadcastChannel === "undefined" ? null : new BroadcastChannel("lynerrum-session");
/** Other tabs of this browser had the same cookie, so they leave too. */
export function leave(session: Call<unknown>): void {
  forget(session);
  const channel = openChannel(); channel?.postMessage(session.path); channel?.close();
}
/** Brings back the sign-in page when a read says that the session has ended, or when another tab signed out. */
export function useSessionEnd(session: () => Call<unknown>): void {
  const latest = useRef(session);
  useEffect(() => { latest.current = session; });
  useEffect(() => {
    const end = () => { const call = latest.current(); if (queries.getQueryData(keyOf(call)) !== undefined) forget(call); };
    const off = onSignedOut(end), channel = openChannel();
    if (channel) channel.onmessage = (e) => { if (e.data === latest.current().path) end(); };
    // The Back button can bring a whole page back from memory. Ask again who is there.
    const shown = (e: PageTransitionEvent) => { if (e.persisted) void queries.invalidateQueries({ queryKey: keyOf(latest.current()), exact: true }); };
    window.addEventListener("pageshow", shown);
    return () => { off(); channel?.close(); window.removeEventListener("pageshow", shown); };
  }, []);
}
export interface Leaving { run: () => void; busy: boolean; error: unknown }
/** The one way to sign out. `then` runs after everything is dropped. */
export function useSignOut(signOut: () => Call<void>, session: () => Call<unknown>, then?: () => void): Leaving {
  // A moment later, so that the page is already without the person when the address changes.
  const gone = () => { leave(session()); setTimeout(() => then?.(), 0); };
  // Signed out already, on the server or in another tab: that is what was asked for.
  const { run, busy, error } = useSend(signOut, { done: gone, failed: (e) => { if (isStatus(e, 401)) gone(); } });
  return { run: useCallback(() => void run(), [run]), busy, error: isStatus(error, 401) ? null : error };
}
