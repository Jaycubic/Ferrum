// SPDX-License-Identifier: AGPL-3.0-only
// What all the load scenarios share: the demo data and the steps of a visit.
import { check, fail } from "k6";
import http from "k6/http";
import { Counter } from "k6/metrics";

const base = __ENV.LYNERRUM_BASE_URL;
const demo = JSON.parse(open(__ENV.LYNERRUM_DEMO));
export const shop = demo.tenants[0];
export const variants = (shop.products || []).flatMap((p) => p.variants.map((v) => ({ ...v, slug: p.slug, title: p.title })));
export const long = __ENV.LYNERRUM_LOAD === "long";

/** Answers nobody should ever see: 5xx, except 503, which means "busy, try again". */
export const accidents = new Counter("lynerrum_accidents");
export const orders = new Counter("lynerrum_orders");

export function id() {
  // Not for secrets: only so that no two requests share an Idempotency-Key.
  return `load-${Date.now()}-${Math.random().toString(36).slice(2)}`;
}

export function pick(list) {
  return list[Math.floor(Math.random() * list.length)];
}

/** Most visitors look at a few popular products. */
export function popular(list) {
  return list[Math.floor(Math.random() ** 3 * list.length)];
}

export function call(method, path, name, options = {}) {
  const headers = { Host: shop.host };
  if (options.key) headers.Authorization = `Bearer ${options.key}`;
  if (options.cookie) {
    headers.Cookie = options.cookie;
    // As a browser says it of the shop's own pages. Without it Lynerrum refuses cookies.
    if (method !== "GET") headers["Sec-Fetch-Site"] = "same-origin";
  }
  if (options.body !== undefined) headers["Content-Type"] = "application/json";
  if (options.once) headers["Idempotency-Key"] = options.once;
  const answer = http.request(method, base + path, options.body === undefined ? null : JSON.stringify(options.body), {
    headers, tags: { name }, redirects: 0,
    // Cookies are sent by hand: they are Secure, and this is plain HTTP on one machine.
    jar: new http.CookieJar(),
    responseCallback: http.expectedStatuses({ min: 200, max: 299 }, ...(options.expected || [])),
  });
  accidents.add(answer.status === 0 || (answer.status >= 500 && answer.status !== 503) ? 1 : 0);
  return answer;
}

export function cookieOf(answer) {
  return (answer.headers["Set-Cookie"] || "").split(";")[0];
}

export function addToCart(variant, quantity, cookie) {
  const answer = call("PUT", `/shop/cart/lines/${variant.id}`, "cart", { body: { quantity }, cookie });
  if (!check(answer, { "added to the cart": (r) => r.status === 200 })) return null;
  return { cart: answer.json(), cookie: cookieOf(answer) || cookie };
}

export const address = {
  name: "Load Example", phone: "+919000000001", line1: "1 Test Street", line2: null, city: "Example",
  state_code: shop.state_code, pincode: shop.pincode,
};

/** Places the order. `expected` lists refusals that are part of the scenario. */
export function checkout({ cart, cookie }, method, expected = []) {
  const answer = call("POST", "/shop/checkout", "checkout", {
    cookie, once: id(), expected,
    body: {
      email: `load-${id()}@example.test`, shipping: address, billing: null, gstin: null,
      payment_method: method, expected_total: cart.quote.total,
    },
  });
  if (answer.status >= 200 && answer.status < 300) orders.add(1);
  return answer;
}

export function mustBeReady() {
  if (!base) fail("run this through scripts/with-lynerrum.sh perf/run.sh");
}

/** The thresholds every scenario has. `limits` are p95 in milliseconds, by request name. */
export function thresholds(limits) {
  const all = { lynerrum_accidents: ["count==0"], http_req_failed: ["rate<0.01"], checks: ["rate>0.99"] };
  for (const [name, p95] of Object.entries(limits)) all[`http_req_duration{name:${name}}`] = [`p(95)<${p95}`];
  return all;
}

/** A short table for the job summary, and everything as JSON. */
export function report(scenario) {
  return (data) => {
    const lines = [];
    let failed = false;
    for (const [name, metric] of Object.entries(data.metrics)) {
      const tests = Object.entries(metric.thresholds || {});
      if (tests.length === 0) continue;
      const good = tests.every(([, t]) => t.ok);
      failed = failed || !good;
      const label = (/\{name:(.*)\}/.exec(name) || [])[1] || name;
      const value = metric.type === "trend" ? `${metric.values["p(95)"].toFixed(0)} ms`
        : metric.type === "rate" ? `${(metric.values.rate * 100).toFixed(2)}%` : `${metric.values.count}`;
      lines.push(`| ${scenario} | ${label} | ${value} | ${tests.map(([t]) => t).join(", ")} | ${good ? "ok" : "**FAILED**"} |`);
    }
    const count = (data.metrics.lynerrum_orders || { values: { count: 0 } }).values.count;
    const rate = data.metrics.http_reqs ? data.metrics.http_reqs.values.rate.toFixed(0) : 0;
    lines.push(`| ${scenario} | requests per second | ${rate} | | |`, `| ${scenario} | orders | ${count} | | |`);
    return {
      stdout: `${lines.join("\n")}\n${failed ? `${scenario}: a threshold was missed\n` : ""}`,
      [`${__ENV.LYNERRUM_RESULTS}/${scenario}.md`]: `${lines.join("\n")}\n`,
      [`${__ENV.LYNERRUM_RESULTS}/${scenario}.json`]: JSON.stringify(data, null, 1),
    };
  };
}
