// SPDX-License-Identifier: AGPL-3.0-only
// Everybody wants the same product at the same moment, and there are few of it.
// `perf/run.sh` then asks the database whether anything was sold twice.
import exec from "k6/execution";
import { check, sleep } from "k6";
import { addToCart, checkout, long, mustBeReady, report, shop, thresholds } from "./shop.js";

const scarce = shop.scarce_variant || { available: 0 };

export const options = {
  scenarios: {
    rush: { executor: "per-vu-iterations", vus: long ? 200 : 60, iterations: 1, maxDuration: "90s" },
  },
  thresholds: {
    ...thresholds({ cart: 3000, checkout: 5000 }),
    // Being told "sold out" is a right answer, so it counts as neither error nor order.
    lynerrum_orders: [`count<=${scarce.available}`, "count>0"],
  },
  summaryTrendStats: ["med", "p(95)", "p(99)", "max"],
};

export function setup() {
  mustBeReady();
  return { start: Date.now() + 2000 };
}

export default function rush(data) {
  const visit = addToCart({ ...scarce, pack_size: 1 }, 1, null);
  if (!visit) return;
  sleep(Math.max(0, data.start - Date.now()) / 1000);
  for (let attempt = 0; attempt < 5; attempt += 1) {
    const answer = checkout(visit, "cod", [409, 422, 503]);
    if (answer.status !== 503) {
      check(answer, { "bought or sold out": (r) => [200, 201, 409, 422].includes(r.status) });
      return;
    }
    sleep(0.2 + Math.random() * 0.5);
  }
  exec.test.abort("the shop stayed busy for five attempts");
}

export const handleSummary = report("flash-sale");
