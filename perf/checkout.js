// SPDX-License-Identifier: AGPL-3.0-only
// Buyers who fill a cart, order, and pay with the test gateway.
import { check } from "k6";
import { addToCart, call, checkout, id, long, mustBeReady, pick, report, thresholds, variants } from "./shop.js";

export const options = {
  scenarios: {
    checkout: {
      executor: "constant-arrival-rate", rate: long ? 15 : 5, timeUnit: "1s", duration: long ? "4m" : "30s",
      preAllocatedVUs: 40, maxVUs: 120,
    },
  },
  thresholds: { ...thresholds({ cart: 400, checkout: 1000, pay: 800, receipt: 300 }), lynerrum_orders: ["count>0"] },
  summaryTrendStats: ["med", "p(95)", "p(99)", "max"],
};

export function setup() {
  mustBeReady();
}

export default function buy() {
  let visit = null;
  for (let n = 0; n < 3; n += 1) {
    const variant = pick(variants);
    visit = addToCart(variant, variant.pack_size * (1 + (n % 2)), visit && visit.cookie);
    if (!visit) return;
  }
  const placed = checkout(visit, "test");
  if (!check(placed, { "order placed": (r) => r.status === 201 || r.status === 200 })) return;
  const { order, next } = placed.json();
  // The contract gives the payment's id only inside the address to go to.
  const payment = next.type === "redirect" && /[0-9a-f]{8}-[0-9a-f-]{27}/.exec(next.url);
  if (payment) {
    const paid = call("POST", `/shop/test-payments/${payment[0]}`, "pay", { body: { outcome: "paid" }, once: id() });
    check(paid, { "payment taken": (r) => r.status >= 200 && r.status < 300 });
  }
  const receipt = call("GET", `/shop/orders/${order.number}?token=${order.token}`, "receipt");
  check(receipt, { "receipt shows the total": (r) => r.status === 200 && r.json("total.amount") === visit.cart.quote.total.amount });
}

export const handleSummary = report("checkout");
