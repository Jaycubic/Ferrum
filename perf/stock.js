// SPDX-License-Identifier: AGPL-3.0-only
// A host application that sets the last units of a product aside through the API.
// It needs no products.
import { check } from "k6";
import { call, id, long, mustBeReady, report, shop, thresholds } from "./shop.js";

const key = shop.api_key;

export const options = {
  scenarios: {
    stock: {
      executor: "constant-arrival-rate", rate: long ? 150 : 50, timeUnit: "1s", duration: long ? "2m" : "20s",
      preAllocatedVUs: 50, maxVUs: 200,
    },
  },
  thresholds: thresholds({ hold: 500, release: 500, level: 300 }),
  summaryTrendStats: ["med", "p(95)", "p(99)", "max"],
};

export function setup() {
  mustBeReady();
  const uuid = () => "xxxxxxxx-xxxx-4xxx-8xxx-xxxxxxxxxxxx".replace(/x/g, () => Math.floor(Math.random() * 16).toString(16));
  const line = { variant_id: uuid(), location_id: uuid() };
  // Fewer units than requests, so that the product sells out again and again.
  call("POST", "/v1/stock/receipts", "receipt", { key, once: id(), body: { ...line, quantity: 300 } });
  return line;
}

export default function hold(line) {
  // Answers of 409 say "sold out". They are right, and not failures.
  const taken = call("POST", "/v1/stock/holds", "hold", { key, once: id(), expected: [409, 503], body: { lines: [{ ...line, quantity: 1 }] } });
  check(taken, { "held or sold out": (r) => [201, 409, 503].includes(r.status) });
  if (taken.status === 201 && Math.random() < 0.5) {
    const back = call("DELETE", `/v1/stock/holds/${taken.json("hold_id")}`, "release", { key });
    check(back, { released: (r) => r.status === 204 });
  }
  const level = call("GET", `/v1/stock/levels/${line.variant_id}/${line.location_id}`, "level", { key });
  check(level, { "never below zero": (r) => r.status === 200 && r.json("available") >= 0 && r.json("held") + r.json("available") + r.json("sold") === 300 });
}

export const handleSummary = report("stock");
