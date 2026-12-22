// SPDX-License-Identifier: AGPL-3.0-only
// How a host page signs its user in to the Trade panel: its token works once, and becomes a
// session in a cookie that browsers keep for this panel in this host's page only.
import type { Me } from "@lynerrum/client";
import * as shop from "@lynerrum/client/shop";
import { useSyncExternalStore } from "react";
import { api, keyOf, queries } from "./api";
import { hasCode } from "./problem";

let last: string | null = null, waiting: string | null = null;
const heard = new Set<() => void>();
const wait = (token: string | null) => { waiting = token; for (const run of heard) run(); };

export async function welcome(me: Me): Promise<void> {
  wait(null);
  // Another person must never see what the one before them loaded.
  if (last !== null && last !== me.id) queries.removeQueries({ predicate: (q) => q.queryKey[0] !== "/shop/info" && q.queryKey[0] !== "/shop/me" });
  last = me.id;
  queries.setQueryData(keyOf(shop.me()), me);
  await queries.invalidateQueries({ predicate: (q) => q.queryKey[0] !== "/shop/me" });
}
/** False when the host should send another token. */
export async function enterFromHost(token: string): Promise<boolean> {
  try { await welcome(await api.send(shop.hostSession(token))); return true; } catch (error) {
    // The address has an account that this user never opened, so its owner must show that they read its mail.
    if (hasCode(error, "code_required")) { wait(token); return true; }
    // A second message with a used token must not end a session that works.
    return !hasCode(error, "host_token") || queries.getQueryData(keyOf(shop.me())) !== undefined;
  }
}
/** The token that waits for a code from the person's mail, or null. */
export const useWaitingToken = (): string | null => useSyncExternalStore((run) => { heard.add(run); return () => heard.delete(run); }, () => waiting);
