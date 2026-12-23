// SPDX-License-Identifier: AGPL-3.0-only
// Visitors who look around: the home page's data, search, a category and products.
import { check } from "k6";
import { call, long, mustBeReady, pick, popular, report, shop, thresholds, variants } from "./shop.js";

export const options = {
  scenarios: {
    browse: {
      executor: "ramping-arrival-rate", startRate: 5, timeUnit: "1s", preAllocatedVUs: 60, maxVUs: 150,
      stages: long
        ? [{ target: 60, duration: "1m" }, { target: 60, duration: "5m" }, { target: 5, duration: "30s" }]
        : [{ target: 25, duration: "10s" }, { target: 25, duration: "25s" }],
    },
  },
  thresholds: { ...thresholds({ info: 150, search: 400, product: 200 }), dropped_iterations: ["count<50"] },
  summaryTrendStats: ["med", "p(95)", "p(99)", "max"],
};

export function setup() {
  mustBeReady();
}

export default function browse() {
  check(call("GET", "/shop/info", "info"), { "shop opens": (r) => r.status === 200 });
  const word = encodeURIComponent(pick(variants).title.split(" ")[0]);
  const query = pick([`q=${word}`, "sort=new", "in_stock=true&sort=price", `q=${word}&sort=-price&limit=24`]);
  check(call("GET", `/shop/products?${query}`, "search"), { "search answers": (r) => r.status === 200 && Array.isArray(r.json("items")) });
  check(call("GET", `/shop/products/${popular(shop.products).slug}`, "product"), { "product opens": (r) => r.status === 200 });
}

export const handleSummary = report("browse");
