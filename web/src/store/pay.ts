// SPDX-License-Identifier: AGPL-3.0-only
// What the browser does after an order is placed. Card and UPI details never touch this page.
import type { CheckoutResult, Order } from "@lynerrum/client";
import { confirmRazorpay } from "@lynerrum/client/shop";
import { useCallback } from "react";
import { useNavigate } from "react-router";
import { api } from "../lib/api";

interface RazorpayOptions { key: string; order_id: string; amount: number; currency: string; name?: string; prefill?: { email?: string; contact?: string }; handler: (paid: { razorpay_payment_id: string; razorpay_signature: string }) => void; modal: { ondismiss: () => void } }
type RazorpayClass = new (options: RazorpayOptions) => { open: () => void };
declare global { interface Window { Razorpay?: RazorpayClass } }
const SCRIPT = "https://checkout.razorpay.com/v1/checkout.js";

function load(): Promise<RazorpayClass | null> {
  if (window.Razorpay) return Promise.resolve(window.Razorpay);
  return new Promise((done) => {
    const tag = document.createElement("script");
    tag.src = SCRIPT; tag.async = true;
    tag.onload = () => done(window.Razorpay ?? null);
    tag.onerror = () => { tag.remove(); done(null); };
    document.head.append(tag);
  });
}
/** Only this shop or an https address, never `javascript:`. */
export function safeUrl(url: string, base: string): string | null {
  try { const to = new URL(url, base); return to.origin === new URL(base).origin || to.protocol === "https:" ? to.href : null; } catch { return null; }
}
export const orderPath = (number: string, token?: string) => `/orders/${encodeURIComponent(number)}${token ? `?token=${encodeURIComponent(token)}` : ""}`;
/** `path` is where the order can be seen once this step ends. */
const receipt = (o: Order & { token?: string }) => orderPath(o.number, o.token);
export function useNext(path: (order: Order) => string = receipt): (result: CheckoutResult) => Promise<void> {
  const go = useNavigate();
  return useCallback(async ({ order, next }: CheckoutResult) => {
    const view = path(order), show = (state?: string) => void go(view, { replace: true, state });
    if (next.type === "redirect") {
      const to = safeUrl(next.url, window.location.href);
      if (to) window.location.assign(to); else show("payment_failed");
      return;
    }
    if (next.type !== "razorpay") { show("placed"); return; }
    const Razorpay = await load();
    if (!Razorpay) { show("no_gateway"); return; }
    new Razorpay({
      key: next.key_id, order_id: next.gateway_order_id, amount: next.amount.amount, currency: next.amount.currency,
      prefill: { email: order.email, contact: order.shipping.phone },
      // The server checks this signature. If it does not arrive, the gateway's own message still settles the order.
      handler: (paid) => void api.send(confirmRazorpay(next.payment_id, { gateway_payment_id: paid.razorpay_payment_id, signature: paid.razorpay_signature })).catch(() => undefined).then(() => show("placed")),
      modal: { ondismiss: () => show("payment_failed") },
    }).open();
  }, [go, path]);
}
