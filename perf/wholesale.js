// SPDX-License-Identifier: AGPL-3.0-only
// Organisations that order 200 different products at once, on credit.
import { check, sleep } from "k6";
import { address, call, id, long, mustBeReady, orders, report, shop, thresholds, variants } from "./shop.js";

const LINES = 200;

export const options = {
  scenarios: {
    wholesale: { executor: "constant-vus", vus: long ? 6 : 3, duration: long ? "2m" : "20s" },
  },
  thresholds: { ...thresholds({ "trade-catalog": 600, "trade-quote": 1500, "trade-order": 4000 }), lynerrum_orders: ["count>0"] },
  summaryTrendStats: ["med", "p(95)", "p(99)", "max"],
};

export function setup() {
  mustBeReady();
  if (variants.length < LINES) throw new Error(`the demo data has ${variants.length} variants, and ${LINES} are needed`);
}

export default function reorder() {
  const { cookie } = shop.organisation.buyer;
  check(call("GET", "/trade/catalog?limit=100", "trade-catalog", { cookie }), { "catalogue opens": (r) => r.status === 200 });
  // Every buyer starts somewhere else in the list, so locks are taken in mixed order.
  const from = Math.floor(Math.random() * variants.length);
  const lines = Array.from({ length: LINES }, (_, n) => {
    const variant = variants[(from + n) % variants.length];
    return { variant_id: variant.id, quantity: variant.pack_size };
  });
  const quote = call("POST", "/trade/quote", "trade-quote", { cookie, body: { lines, pincode: shop.pincode } });
  if (!check(quote, { "quote with every line": (r) => r.status === 200 && r.json("lines").length === LINES })) return;
  const placed = call("POST", "/trade/orders", "trade-order", {
    cookie, once: id(),
    body: { lines, shipping: address, po_number: `PO-${id()}`.slice(0, 30), payment_method: "credit", expected_total: quote.json("total") },
  });
  if (check(placed, { "order placed": (r) => r.status === 201 || r.status === 200 })) orders.add(1);
  sleep(0.5);
}

export const handleSummary = report("wholesale");
