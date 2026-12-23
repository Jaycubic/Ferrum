// SPDX-License-Identifier: AGPL-3.0-only
// A refund is done only when the worker has sent it. Until then the order's money does not change, and only its
// history tells that one was asked for. These are the beginnings of the server's own sentences.
import type { Order, Return } from "@lynerrum/client";
import type { Tone } from "../ui/kit";
import { RETURN } from "./states";

export interface OnItsWay { of: "refund" | "return" | "cancel"; state: "sent" | "failed" }
const ASKED: [string, OnItsWay["of"]][] = [["Refund on its way", "refund"], ["Return closed", "return"], ["Order cancelled", "cancel"], ["Payment received too late. It is being returned", "cancel"]];

/** The newest refund, when it is not done yet. Only staff can see that one failed. */
export function refundOnItsWay(o: Pick<Order, "payment_state" | "events" | "returns" | "state">): OnItsWay | null {
  if (o.payment_state !== "paid" && o.payment_state !== "partly_refunded") return null;
  let now = null as OnItsWay | null;
  for (const { text } of o.events) {
    const asked = ASKED.find(([start]) => text.startsWith(start));
    if (asked) now = { of: asked[1], state: "sent" };
    else if (text.startsWith("Refund done")) now = null;
    else if (text.startsWith("The gateway refused the refund") && now) now = { ...now, state: "failed" };
  }
  // A return goes back a step when its refund fails, also for a buyer, who does not see the failure itself.
  return now?.of === "return" && now.state === "sent" && !o.returns.some((r) => r.state === "refunded") ? null : now;
}
/** A closed return says "Refunded" only when the money has left. */
export function returnLabel(r: Return, o: Pick<Order, "returns">, way: OnItsWay | null): readonly [Tone, string] {
  if (r.state !== "refunded") return RETURN[r.state];
  if (!r.refund) return ["ok", "Closed"];
  const last = o.returns.filter((x) => x.state === "refunded").at(-1);
  return way?.of === "return" && way.state === "sent" && last?.id === r.id ? ["wait", "Refund on its way"] : ["ok", "Refunded"];
}
