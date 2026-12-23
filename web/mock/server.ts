// SPDX-License-Identifier: AGPL-3.0-only
// lynerrum-mock: answers every route of contract.ts from memory, for development and tests.
// It is never part of a build. See README.md for the sign-in details and the ways to cause trouble.
import { createHash, randomBytes, randomUUID } from "node:crypto";
import type { IncomingMessage, ServerResponse } from "node:http";
import type {
  Address, Cart, CartProblem, Category, CheckoutRequest, Customer, DeliveryRules, FullReview, GoogleSignIn, GoogleSignInInput, Invoice, Location, Me, Money, Order, OrderLine, Member, Organisation, Payment, PaymentSettings, PaymentSettingsInput, Product, ProductCard,
  Problem, Promotion, Quote, QuoteLine, QuoteRequest, QuoteStep, Return, ShopProduct, Staff, Webhook, WebhookDelivery,
} from "../../clients/ts/src/contract.ts";
import type { Plan, Tenant, TrailLine } from "../../clients/ts/src/operator.ts";
import type { Takeout } from "../../clients/ts/src/staff.ts";
import { stateFits } from "../src/lib/india.ts";
import { derive } from "../src/lib/theme.ts";
import { draw } from "./art.ts";
import * as db from "./data.ts";

class Refuse extends Error {
  readonly status: number; readonly code: string; readonly detail: string; readonly more: object;
  constructor(status: number, code: string, detail: string, more: object = {}) { super(detail); this.status = status; this.code = code; this.detail = detail; this.more = more; }
}
function fail(status: number, code: string, detail: string): never { throw new Refuse(status, code, detail); }
interface Ctx { q: URLSearchParams; p: string[]; body: Record<string, unknown>; raw: Buffer; sid: string; res: ServerResponse; key: string }
type Handler = (c: Ctx) => unknown;
class Reply {
  readonly status: number; readonly body: unknown; readonly type: string;
  constructor(status: number, body?: unknown, type = "application/json") { this.status = status; this.body = body; this.type = type; }
}
const routes: { method: string; path: RegExp; run: Handler; keyed: boolean }[] = [];
function on(method: string, path: string, run: Handler, keyed = method !== "GET" && method !== "DELETE"): void {
  routes.push({ method, path: new RegExp("^" + path.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&").replace(/:\w+/g, "([^/]+)") + "$"), run, keyed });
}
const now = () => new Date().toISOString();
const inr = db.inr, paise = db.paise;
const text = (v: unknown, max = 500): string => (typeof v === "string" ? v.slice(0, max) : "");
const later = (c: Ctx) => Number(Buffer.from(c.q.get("after") ?? "", "base64").toString() || 0);
function page<T>(c: Ctx, all: readonly T[], size = 50) {
  const limit = Math.min(100, Math.max(1, Number(c.q.get("limit") ?? size))), from = later(c);
  return { items: all.slice(from, from + limit), next: from + limit < all.length ? Buffer.from(String(from + limit)).toString("base64") : null };
}
const has = (value: string | null | undefined, q: string | null) => !q || (value ?? "").toLowerCase().includes(q.toLowerCase());

// ---- prices
const variants = () => db.items.flatMap((item) => item.product.variants.map((v) => ({ item, v, price: item.prices[v.id] ?? { tiers: [], low30: null, stock: 0 } })));
const find = (id: string) => variants().find((x) => x.v.id === id);
const unitOf = (tiers: { min_quantity: number; unit: Money }[], n: number) => tiers.filter((t) => n >= t.min_quantity).at(-1)?.unit ?? tiers[0]?.unit ?? inr(0);
const live = (p: Promotion) => p.active && p.starts_at <= now() && (!p.ends_at || p.ends_at > now());
const offer = (item: db.Item) => db.promotions.find((p) => !p.code && live(p) && p.kind === "percent" && p.category_ids.some((c) => item.product.category_ids.includes(c)));
const half = (n: number, bp: number, of = 10_000) => Math.floor((n * bp + of / 2) / of);
const priceNow = (item: db.Item, base: Money) => { const o = offer(item); return paise(base.amount - (o ? half(base.amount, o.percent_bp ?? 0) : 0)); };
const PINS: Record<string, [number, number]> = { "4": [2, 3], "5": [4, 6], "6": [4, 7], "1": [4, 6], "7": [6, 9] };
function promise(pin: string) {
  if (!/^[1-9]\d{5}$/.test(pin)) fail(422, "invalid_body", "A pincode has 6 digits.");
  if (pin.startsWith("99") || pin.startsWith("74")) fail(404, "not_found", "No courier delivers to this pincode.");
  const [a, b] = PINS[pin.charAt(0)] ?? [5, 8];
  return { pincode: pin, earliest: db.dayOf(db.ahead(a)), latest: db.dayOf(db.ahead(b)), cost: inr(79), free_above: inr(999), cash_on_delivery: !pin.startsWith("7"), source: "Example Couriers, updated today" };
}
/** `place` is false for a cart that does not know where to deliver. */
function quote(req: QuoteRequest, trade?: Organisation, place = true): Quote {
  const lines: QuoteLine[] = [], steps: QuoteStep[] = [];
  let discount = 0;
  for (const want of req.lines) {
    const hit = find(want.variant_id) ?? fail(404, "not_found", "One product is no longer sold.");
    const n = want.quantity, base = unitOf(hit.price.tiers, n), tiers = trade ? db.contract[hit.v.id] ?? [] : hit.price.tiers;
    const agreed = trade ? unitOf(tiers, n) : priceNow(hit.item, base), first = trade ? tiers[0]?.unit ?? base : base;
    steps.push({ kind: trade ? "contract" : "base", variant_id: hit.v.id, label: trade ? "Contract price" : "Shop price", amount: paise(first.amount * n) });
    if (trade && agreed.amount !== first.amount) steps.push({ kind: "tier", variant_id: hit.v.id, label: `Quantity price from ${tiers.filter((t) => n >= t.min_quantity).at(-1)?.min_quantity ?? 1}`, amount: paise((agreed.amount - first.amount) * n) });
    const o = trade ? undefined : offer(hit.item);
    if (o) { const off = (agreed.amount - base.amount) * n; discount -= off; steps.push({ kind: "promotion", variant_id: hit.v.id, label: `${o.name}, ends 31 Dec`, amount: paise(off) }); }
    const total = agreed.amount * n, rate = hit.item.rate;
    lines.push({ variant_id: hit.v.id, sku: hit.v.sku, title: `${hit.item.product.title}, ${hit.v.title}`, quantity: n, unit: agreed, lowest_30_days: hit.price.low30, total: paise(total), tax_rate_bp: rate, tax: paise(trade ? half(total, rate) : Math.round((total * rate) / (10_000 + rate))) });
  }
  const goods = lines.reduce((n, l) => n + l.total.amount, 0);
  let sum = goods, coupon: string | null = null;
  const promo = req.coupon ? db.promotions.find((p) => p.code === req.coupon && live(p)) : undefined;
  if (promo && goods >= (promo.min_total?.amount ?? 0)) { const off = promo.kind === "amount" ? Math.min(goods, promo.amount?.amount ?? 0) : half(goods, promo.percent_bp ?? 0); sum -= off; discount += off; coupon = promo.code; steps.push({ kind: "coupon", variant_id: null, label: `Coupon ${promo.code}`, amount: paise(-off) }); }
  const free = goods >= (trade ? 2_500_000 : 99_900) || !lines.length || !place, shipping = free ? 0 : trade ? 25_000 : 7900;
  if (lines.length && place) steps.push({ kind: "shipping", variant_id: null, label: trade ? free ? "Freight, included in your contract" : "Freight" : free ? "Delivery, free above ₹999" : "Delivery", amount: paise(shipping) });
  const tax = lines.reduce((n, l) => n + l.tax.amount, 0);
  if (trade && lines.length) steps.push({ kind: "tax", variant_id: null, label: "GST", amount: paise(tax) });
  const total = sum + shipping + (trade ? tax : 0);
  const body = { id: randomUUID(), lines, steps, subtotal: paise(goods + (trade ? 0 : discount - (coupon ? goods - sum : 0))), discount: paise(discount), shipping: paise(shipping), tax: paise(tax), total: paise(total), tax_inclusive: !trade, shipping_tax_rate_bp: 0, shipping_tax: inr(0), promotion_ids: [...new Set([...req.lines.flatMap((l) => { const hit = find(l.variant_id), o = hit && !trade ? offer(hit.item) : undefined; return o ? [o.id] : []; }), ...(coupon && promo ? [promo.id] : [])])], coupon, created_at: now(), expires_at: new Date(Date.now() + 1_800_000).toISOString() };
  return { ...body, signature: createHash("sha512").update(JSON.stringify(body)).digest("base64url") };
}

// ---- the shop
const themeCss = () => { const d = derive(db.shop.theme.accent) ?? derive("#0b4a7a"); return { light: d?.light ?? {}, dark: d?.dark ?? {} }; };
// ---- Google sign-in. No request leaves this machine.
const google = { enabled: true, client_id: "000000000000-example.apps.googleusercontent.com" as string | null, secret_set: true, shop: null as string | null };
const googleAnswer = (): GoogleSignIn => ({ enabled: google.enabled, client_id: google.client_id, secret_set: google.secret_set, shop_redirect_uri_set: google.shop !== null, shop_redirect_uri: google.shop ?? "https://shop.example.test/sign-in/google", desk_redirect_uri: "https://shop.example.test/desk/sign-in/google" });
const waiting = new Map<string, { state: string; to: string }>();
const askGoogle = (c: Ctx, back: string) => {
  if (!google.enabled) fail(404, "not_found", "Google sign-in is off.");
  const state = randomBytes(12).toString("hex"); waiting.set(c.sid, { state, to: text(c.body["return_to"]) });
  return { url: `${back}?code=mock-google&state=${state}` };
};
const fromGoogle = (c: Ctx): string => {
  const w = waiting.get(c.sid);
  if (!w || w.state !== c.body["state"] || c.body["code"] !== "mock-google") return fail(401, "google_sign_in", "This sign-in with Google has ended or does not belong to this browser. Begin again.");
  return w.to;
};
export const shopInfo = () => ({ ...db.shop, theme_css: themeCss(), categories: db.categories, sign_in: { google: google.enabled } });
const active = () => db.items.filter((i) => i.product.state === "active");
const card = (item: db.Item): ProductCard => {
  const vs = item.product.variants.filter((v) => v.active), cheap = vs.map((v) => ({ v, p: item.prices[v.id] })).sort((a, b) => (a.p?.tiers[0]?.unit.amount ?? 0) - (b.p?.tiers[0]?.unit.amount ?? 0))[0];
  return { id: item.product.id, slug: item.product.slug, title: item.product.title, brand: item.product.brand, image: item.product.media[0] ?? null, from: priceNow(item, cheap?.p?.tiers[0]?.unit ?? inr(0)), lowest_30_days: cheap?.p?.low30 ?? null, in_stock: vs.some((v) => (item.prices[v.id]?.stock ?? 0) >= v.pack_size), rating: item.rating };
};
const inCategory = (slug: string) => { const c = db.categories.find((x) => x.slug === slug); return new Set(c ? [c.id, ...db.categories.filter((x) => x.parent_id === c.id).map((x) => x.id)] : []); };
on("GET", "/shop/info", shopInfo);
on("GET", "/shop/quote-key", () => ({ algorithm: "Ed25519", public_key: randomBytes(32).toString("base64url") }));
on("GET", "/shop/products", (c) => {
  const slug = c.q.get("category"), cats = slug ? inCategory(slug) : null, words = (c.q.get("q") ?? "").toLowerCase().split(/\s+/).filter(Boolean);
  const attrs = c.q.getAll("attr").map((a) => a.split(/:(.*)/s)), min = c.q.get("min"), max = c.q.get("max");
  const facts = (i: db.Item) => [...i.product.attributes, ...i.product.variants.flatMap((v) => Object.entries(v.options))] as [string, string][];
  const base = active().filter((i) => (!cats || i.product.category_ids.some((id) => cats.has(id))) && words.every((w) => `${i.product.title} ${i.product.brand} ${facts(i).flat().join(" ")} ${i.product.variants.map((v) => v.sku).join(" ")} ${db.categories.filter((x) => i.product.category_ids.includes(x.id)).map((x) => x.name).join(" ")}`.toLowerCase().includes(w.replace(/s$/, ""))));
  const groups = new Map<string, string[]>(); for (const [name = "", value = ""] of attrs) groups.set(name, [...(groups.get(name) ?? []), value]);
  let hits = base.filter((i) => [...groups].every(([name, values]) => facts(i).some(([k, v]) => k === name && values.includes(v))));
  hits = hits.filter((i) => { const p = card(i); return (!min || p.from.amount >= Number(min)) && (!max || p.from.amount <= Number(max)) && (c.q.get("in_stock") !== "true" || p.in_stock); });
  const sort = c.q.get("sort");
  if (sort === "price" || sort === "-price") hits.sort((a, b) => (card(a).from.amount - card(b).from.amount) * (sort === "price" ? 1 : -1));
  if (sort === "new") hits.sort((a, b) => b.since.localeCompare(a.since));
  const facets = ["Material", "Works on", "Colour", "Size"].map((name) => {
    const count = new Map<string, number>(); for (const i of base) for (const v of new Set(facts(i).filter(([k]) => k === name).map(([, v]) => v))) count.set(v, (count.get(v) ?? 0) + 1);
    return { name, values: [...count].map(([value, n]) => ({ value, count: n })).sort((a, b) => b.count - a.count).slice(0, 12) };
  }).filter((f) => f.values.length > 1);
  return { ...page(c, hits.map(card), 24), total: hits.length, facets };
});
const bySlug = (slug: string) => active().find((i) => i.product.slug === slug) ?? fail(404, "not_found", "This product is not sold here.");
export const shopProduct = (slug: string): ShopProduct => {
  const item = bySlug(slug), { state: _state, ...product } = item.product;
  const answer: ShopProduct = { ...product, rating: item.rating, variants: product.variants.map((v) => { const p = item.prices[v.id], base = p?.tiers[0]?.unit ?? inr(0); return { ...v, price: priceNow(item, base), lowest_30_days: p?.low30 ?? null, tiers: (p?.tiers ?? []).map((t) => ({ ...t, unit: priceNow(item, t.unit) })), stock: { available: p?.stock ?? 0, counted_at: new Date(Date.now() - 125_000).toISOString() } }; }),
    related: active().filter((i) => i !== item && i.product.category_ids.some((id) => product.category_ids.includes(id))).concat(active().filter((i) => i.product.slug === "seasoning-oil" && i !== item)).slice(0, 4).map(card) };
  return answer;
};
on("GET", "/shop/products/:slug", (c) => shopProduct(c.p[0] ?? ""));
on("GET", "/shop/products/:slug/reviews", (c) => page(c, db.reviews.filter((r) => r.slug === c.p[0] && r.state === "published").map(({ slug: _s, state: _t, product_id: _p, reason: _r, ...r }) => r), 4));
on("POST", "/shop/products/:slug/reviews", (c) => {
  const who = me(c), item = bySlug(c.p[0] ?? "");
  if (!db.orders.some((o) => o.email === who.email && o.lines.some((l) => item.prices[l.variant_id] && l.dispatched))) fail(403, "not_delivered", "You can write about this once it has arrived.");
  const mine = written.get(who.email) ?? []; if (mine.some((r) => r.product_id === item.product.id)) fail(409, "already_reviewed", "You have reviewed this product.");
  const r: FullReview = { id: randomUUID(), rating: Number(c.body["rating"]), title: text(c.body["title"]), text: text(c.body["text"], 4000), author: who.name || "A buyer", verified_purchase: true, created_at: now(), reply: null, product_id: item.product.id, state: "pending", reason: null };
  const kept = { ...r, slug: item.product.slug }; db.reviews.unshift(kept); written.set(who.email, [kept, ...mine]); return new Reply(201, r);
});
const written = new Map<string, FullReview[]>();
on("GET", "/shop/me/reviews", (c) => written.get(me(c).email) ?? []);
on("GET", "/shop/delivery", (c) => promise(c.q.get("pincode") ?? ""));

// ---- cart
interface Basket { id: string; lines: Map<string, number>; coupon: string | null; pincode: string | null; surprised: boolean }
const baskets = new Map<string, Basket>();
const basket = (c: Ctx): Basket => { let b = baskets.get(c.sid); if (!b) { b = { id: randomUUID(), lines: new Map(), coupon: null, pincode: null, surprised: false }; baskets.set(c.sid, b); } return b; };
function cartOf(c: Ctx): Cart {
  const b = basket(c), problems: CartProblem[] = [];
  const lines = [...b.lines].flatMap(([id, quantity]) => { const x = find(id); if (!x) return [];
    if (x.price.stock < x.v.pack_size) problems.push({ variant_id: id, code: "out_of_stock", detail: `${x.item.product.title} has just sold out.` });
    else if (x.price.stock < quantity) problems.push({ variant_id: id, code: "less_stock", detail: `Only ${x.price.stock} of ${x.item.product.title} are left.` });
    return [{ variant_id: id, product_slug: x.item.product.slug, title: x.item.product.title, variant_title: x.v.title, sku: x.v.sku, image: x.item.product.media[0] ?? null, quantity, pack_size: x.v.pack_size, available: x.price.stock }]; });
  const good = lines.filter((l) => l.available >= l.quantity), q = good.length ? quote({ lines: good, ...(b.coupon ? { coupon: b.coupon } : {}) }, undefined, b.pincode !== null) : null;
  if (b.coupon && q && !q.coupon) problems.push({ variant_id: null, code: "coupon_not_valid", detail: `${b.coupon} needs an order of ₹999 or more.` });
  return { id: b.id, quote: q, lines, coupon: b.coupon, pincode: b.pincode, problems };
}
on("GET", "/shop/cart", cartOf);
on("PUT", "/shop/cart/lines/:id", (c) => {
  const id = c.p[0] ?? "", n = Number(c.body["quantity"]), x = find(id) ?? fail(404, "not_found", "This product is not sold here."), b = basket(c);
  if (!Number.isInteger(n) || n < 0 || n > 10_000) fail(422, "invalid_body", "Type a whole number from 0 to 10,000.");
  if (n % x.v.pack_size) fail(422, "pack_size", `This is sold in packs of ${x.v.pack_size}.`);
  if (n > x.price.stock) fail(409, "out_of_stock", x.price.stock ? `Only ${x.price.stock} are left.` : "This has just sold out.");
  if (n) b.lines.set(id, n); else b.lines.delete(id);
  return cartOf(c);
}, false);
on("PUT", "/shop/cart/coupon", (c) => {
  const code = text(c.body["code"]).trim().toUpperCase() || null;
  if (code && !db.promotions.some((p) => p.code === code && live(p))) fail(422, "coupon_not_valid", "This code is not valid, or it has ended.");
  basket(c).coupon = code; return cartOf(c);
}, false);
on("PUT", "/shop/cart/pincode", (c) => { const pin = text(c.body["pincode"]) || null; if (pin) promise(pin); basket(c).pincode = pin; return cartOf(c); }, false);

// ---- checkout and orders
const tokens = new Map<string, string>(), payments = new Map<string, Order>();
function place(q: Quote, d: { email: string; shipping: Address; billing: Address | null; gstin: string | null; method: Order["payment_method"]; po?: string | null; org?: Organisation; approval?: boolean; actor: string }): Order {
  for (const l of q.lines) { const x = find(l.variant_id); if (!x || x.price.stock < l.quantity) fail(409, "out_of_stock", `${l.title} has just sold out. Nothing was charged.`); }
  for (const l of q.lines) { const x = find(l.variant_id); if (x) x.price.stock -= l.quantity; }
  const later = d.method === "test" || d.method === "razorpay";
  const lines: OrderLine[] = q.lines.map((l) => ({ variant_id: l.variant_id, sku: l.sku, title: l.title, hsn: find(l.variant_id)?.item.product.hsn ?? null, quantity: l.quantity, unit: l.unit, total: l.total, tax: l.tax, tax_rate_bp: l.tax_rate_bp, dispatched: 0, returned: 0 }));
  const o: Order = { id: randomUUID(), number: db.nextNumber(), state: d.approval ? "awaiting_approval" : later ? "payment_pending" : "paid", placed_at: now(), lines, steps: q.steps, subtotal: q.subtotal, discount: q.discount, shipping_cost: q.shipping, tax: q.tax, total: q.total, refunded: inr(0), payment_method: d.method, payment_state: "pending", email: d.email, shipping: d.shipping, billing: d.billing, gstin: d.gstin, po_number: d.po ?? null, organisation: d.org ? { id: d.org.id, name: d.org.name } : null, shipments: [], returns: [], refused_refunds: [], events: [{ at: now(), text: "Order placed", actor: d.actor }] };
  db.orders.unshift(o); return o;
}
function nextStep(o: Order, token: string) {
  if (o.state === "awaiting_approval") return { type: "approval" };
  const id = randomUUID(); payments.set(id, o);
  if (o.payment_method === "test") return { type: "redirect", url: `/pay/test/${id}?order=${o.number}&token=${token}` };
  if (o.payment_method === "razorpay") return { type: "razorpay", payment_id: id, key_id: "rzp_test_mock", gateway_order_id: `order_${id.slice(0, 14)}`, amount: o.total };
  return { type: "done" };
}
const issue = (o: Order) => { const token = randomBytes(18).toString("base64url"); tokens.set(o.number, token); return token; };
/** As the server: the state decides the tax, so it must be one that the pincode can be in. */
const placed = (a: Pick<Address, "state_code" | "pincode"> | null) => { if (a && !stateFits(a.state_code, a.pincode)) fail(422, "invalid_body", "`state_code` does not fit `pincode`. Choose the state that this pincode is in, or correct the pincode"); };
on("POST", "/shop/checkout", (c) => {
  const again = checkoutAgain(c); if (again) return again;
  const b = c.body as unknown as CheckoutRequest, bag = basket(c), cart = cartOf(c);
  if (!bag.lines.size || !cart.quote) fail(409, "cart_empty", "Your cart is empty.");
  placed(b.shipping); placed(b.billing);
  // Two names cause trouble on purpose, once for each cart.
  if (b.shipping.name === "Price Rise" && !bag.surprised) { bag.surprised = true; const x = find([...bag.lines.keys()][0] ?? ""); const t = x?.price.tiers[0]; if (t) t.unit = paise(t.unit.amount + 5000); }
  if (b.shipping.name === "Sold Out" && !bag.surprised) { bag.surprised = true; const id = [...bag.lines.keys()][0] ?? "", x = find(id); if (x) { const n = x.price.stock; x.price.stock = 0; setTimeout(() => { x.price.stock = n; }, 8000).unref(); } fail(409, "out_of_stock", `${x?.item.product.title ?? "A product"} has just sold out. Nothing was charged.`); }
  promise(b.shipping.pincode);
  const q = quote({ lines: [...bag.lines].map(([variant_id, quantity]) => ({ variant_id, quantity })), ...(bag.coupon ? { coupon: bag.coupon } : {}) });
  if (q.total.amount > b.expected_total.amount) { bag.pincode = b.shipping.pincode; throw new Refuse(409, "price_changed", "The total has risen since you saw it.", { quote: q }); }
  const o = place(q, { email: b.email, shipping: b.shipping, billing: b.billing, gstin: b.gstin, method: b.payment_method, actor: "Shopper" }), token = issue(o);
  bag.lines.clear(); bag.coupon = null;
  if (b.shipping.name === "No Gateway") { silent.set(c.sid + c.key, { order: o, token, left: 4 }); return checkoutAgain(c); }
  return new Reply(201, { order: { ...o, token }, next: nextStep(o, token) });
});
/** Orders of the shopper "No Gateway": placed, while the payment service answers only the fifth time. */
const silent = new Map<string, { order: Order; token: string; left: number }>();
function checkoutAgain(c: Ctx) {
  const was = silent.get(c.sid + c.key); if (!was) return null;
  if (was.left-- > 0) fail(503, "gateway_unavailable", "The order is placed. The payment service does not answer.");
  return new Reply(201, { order: { ...was.order, token: was.token }, next: nextStep(was.order, was.token) });
}
function orderFor(c: Ctx): Order {
  const o = db.orders.find((x) => x.number === c.p[0]), token = c.q.get("token"), who = sessions.get(c.sid)?.email;
  if (!o || !((token && tokens.get(o.number) === token) || (who && who === o.email))) return fail(404, "not_found", "There is no such order, or the link has ended.");
  return o;
}
on("GET", "/shop/orders/:number", (c) => ({ ...orderFor(c), refused_refunds: [] }));
on("POST", "/shop/orders/:number/cancel", (c) => cancel(orderFor(c), null, "You"));
on("POST", "/shop/orders/:number/returns", (c) => {
  const o = orderFor(c); if (!o.lines.some((l) => l.dispatched > l.returned)) fail(409, "not_dispatched", "Nothing in this order can be returned yet.");
  const r: Return = { id: randomUUID(), state: "requested", reason: text(c.body["reason"], 1000), lines: c.body["lines"] as Return["lines"], refund: null, created_at: now() };
  o.returns.push(r); o.events.push({ at: now(), text: "Return asked for", actor: "Shopper" }); return new Reply(201, r);
});
on("GET", "/shop/orders/:number/invoice", (c) => invoice(orderFor(c)));
on("GET", "/shop/orders/:number/credit-notes", (c) => creditNotes(orderFor(c)));
on("POST", "/shop/test-payments/:id", (c) => {
  const o = payments.get(c.p[0] ?? "") ?? fail(404, "not_found", "This payment has ended."), paid = c.body["outcome"] === "paid";
  if (o.state === "payment_pending") { o.payment_state = paid ? "paid" : "failed"; if (paid) o.state = "paid"; o.events.push({ at: now(), text: paid ? "Payment received" : "Payment failed", actor: "Test payments" }); }
  return { payment_id: c.p[0], state: o.payment_state };
}, false);
on("POST", "/shop/payments/:id/razorpay", (c) => { const o = payments.get(c.p[0] ?? "") ?? fail(404, "not_found", "This payment has ended."); if (!text(c.body["signature"])) fail(422, "invalid_body", "The signature is missing."); o.payment_state = "paid"; if (o.state === "payment_pending") o.state = "paid"; return { payment_id: c.p[0], state: "paid" }; }, false);
/** What was asked back for each order. Like the server's worker, the mock sends it a little later. */
const asked = new Map<string, number>(), leftOf = (o: Order) => o.total.amount - Math.max(o.refunded.amount, asked.get(o.id) ?? 0);
function giveBack(o: Order, amount: number) {
  if (amount > leftOf(o)) fail(409, "refund_too_large", `only ${leftOf(o)} minor units are left to refund`);
  asked.set(o.id, Math.max(o.refunded.amount, asked.get(o.id) ?? 0) + amount);
  const done = () => {
    o.refunded = paise(o.refunded.amount + amount); const all = o.refunded.amount === o.total.amount;
    o.payment_state = all ? "refunded" : "partly_refunded"; if (all && o.state !== "cancelled") o.state = "refunded";
    o.events.push({ at: now(), text: "Refund done", actor: "system" });
  };
  if (o.payment_method === "cod" || o.payment_method === "credit") done(); else setTimeout(done, 2500).unref();
}
function cancel(o: Order, reason: string | null, actor: string): Order {
  if (o.lines.some((l) => l.dispatched) || ["cancelled", "completed", "refunded"].includes(o.state)) fail(409, "too_late", "This order has been dispatched, so it cannot be cancelled. You can return it instead.");
  o.state = "cancelled"; if (o.payment_state === "paid") giveBack(o, leftOf(o)); else o.payment_state = "none"; for (const l of o.lines) { const x = find(l.variant_id); if (x) x.price.stock += l.quantity; }
  o.events.push({ at: now(), text: reason ? `Order cancelled: ${reason}` : "Order cancelled", actor }); return o;
}
function invoice(o: Order): Invoice {
  if (["payment_pending", "awaiting_approval", "expired"].includes(o.state)) fail(409, "no_invoice", "The order is not paid yet.");
  const same = o.shipping.state_code === "27", lines = o.lines.map((l) => { const tax = l.tax.amount, taxable = o.organisation ? l.total.amount : l.total.amount - tax, h = Math.floor(tax / 2); return { description: l.title, hsn: l.hsn, quantity: l.quantity, taxable: paise(taxable), rate_bp: l.tax_rate_bp, cgst: paise(same ? tax - h : 0), sgst: paise(same ? h : 0), igst: paise(same ? 0 : tax), total: paise(taxable + tax) }; });
  const add = (k: "taxable" | "cgst" | "sgst" | "igst" | "total") => paise(lines.reduce((n, l) => n + l[k].amount, 0));
  return { kind: "invoice", refers_to: null, number: `INV/26-27/${o.number.slice(3)}`, date: db.dayOf(o.placed_at), order_number: o.number, seller: { ...db.legal, state_code: "27" }, buyer: { name: o.shipping.name, address: o.billing ?? o.shipping, gstin: o.gstin }, place_of_supply: o.shipping.state_code, lines, taxable: add("taxable"), cgst: add("cgst"), sgst: add("sgst"), igst: add("igst"), total: add("total") };
}

/** The mock makes one note over everything that went back, not one for each refund. */
function creditNotes(o: Order): Invoice[] {
  if (!o.refunded.amount) return [];
  const v = invoice(o), part = (m: Money) => paise(half(m.amount, o.refunded.amount, o.total.amount)), cut = <T extends Pick<Invoice, "taxable" | "cgst" | "sgst" | "igst" | "total">>(x: T): T => ({ ...x, taxable: part(x.taxable), cgst: part(x.cgst), sgst: part(x.sgst), igst: part(x.igst), total: part(x.total) });
  return [{ ...cut(v), kind: "credit_note", number: v.number.replace("INV", "CN"), refers_to: v.number, lines: v.lines.map(cut) }];
}

// ---- customers
const sessions = new Map<string, { email: string }>(), book = new Map<string, (Address & { id: string })[]>();
const customer = (email: string): Customer => { let x = db.customers.find((p) => p.email === email); if (!x) { x = { id: randomUUID(), email, name: "", phone: null, created_at: now(), orders: 0, spent: inr(0), organisation_id: null, marketing_consent: false }; db.customers.push(x); } return x; };
function me(c: Ctx): Me {
  const s = sessions.get(c.sid) ?? fail(401, "unauthorized", "Sign in first."), p = customer(s.email), org = db.organisations.find((o) => o.id === p.organisation_id);
  return { id: p.id, email: p.email, name: p.name, phone: p.phone, marketing_consent: p.marketing_consent, organisation: org ? { id: org.id, name: org.name, role: db.members[org.id]?.find((m) => m.email === p.email)?.role ?? "admin" } : null };
}
on("POST", "/shop/session/code", () => new Reply(204), false);
on("POST", "/shop/session", (c) => { if (c.body["code"] !== "424242") fail(401, "wrong_code", "That code is not right, or it is older than 10 minutes."); sessions.set(c.sid, { email: text(c.body["email"]).toLowerCase() }); return me(c); }, false);
on("POST", "/shop/session/google/start", (c) => askGoogle(c, "/sign-in/google"), false);
on("POST", "/shop/session/google", (c) => { const return_to = fromGoogle(c); waiting.delete(c.sid); sessions.set(c.sid, { email: "asha@example.test" }); return { customer: me(c), return_to }; }, false);
/** What `POST /v1/host-sessions` would have made for a host's users: one of these names, a dash and
    anything else. Each works once. `known` has an account that its owner must open with a code first. */
const HOST_USERS: Record<string, string> = { kitchen: "kitchen@sahyadri.example.test", works: "works@castings.example.test", known: "kitchen@sahyadri.example.test" };
const used = new Set<string>(); let trust = false;
on("POST", "/shop/session/host", (c) => {
  const token = text(c.body["token"]), name = /^mock-host-token-([a-z]+)-/.exec(token)?.[1] ?? "", email = HOST_USERS[name];
  if (!email || used.has(token)) fail(401, "host_token", "This token was used before, or it has ended.");
  if (name === "known" && !trust && c.body["code"] !== "424242") { if (c.body["code"]) fail(401, "wrong_code", "That code is not right, or it is older than 10 minutes."); fail(409, "code_required", "This address has an account. Send a code from its mail."); }
  used.add(token); sessions.set(c.sid, { email }); return me(c);
}, false);
on("DELETE", "/shop/session", (c) => { sessions.delete(c.sid); return new Reply(204); });
on("GET", "/shop/me", me);
on("PUT", "/shop/me", (c) => { const p = customer(me(c).email); p.name = text(c.body["name"], 100); p.phone = text(c.body["phone"], 20) || null; p.marketing_consent = c.body["marketing_consent"] === true; return me(c); });
on("GET", "/shop/me/orders", (c) => { const e = me(c).email; return page(c, db.orders.filter((o) => o.email === e), 10); });
const addresses = (c: Ctx) => { const e = me(c).email; let list = book.get(e); if (!list) { list = [{ id: randomUUID(), ...db.addressOf(0) }]; book.set(e, list); } return list; };
on("GET", "/shop/me/addresses", addresses);
on("PUT", "/shop/me/addresses/:id", (c) => { placed(c.body as unknown as Address); const list = addresses(c), next = { ...(c.body as unknown as Address), id: c.p[0] ?? "" }, i = list.findIndex((a) => a.id === next.id); if (i < 0) list.push(next); else list[i] = next; return next; });
on("DELETE", "/shop/me/addresses/:id", (c) => { const list = addresses(c), i = list.findIndex((a) => a.id === c.p[0]); if (i >= 0) list.splice(i, 1); return new Reply(204); });
on("GET", "/shop/me/export", (c) => { const who = me(c); return { me: who, addresses: addresses(c), orders: db.orders.filter((o) => o.email === who.email) }; });
on("DELETE", "/shop/me", (c) => { me(c); sessions.delete(c.sid); return new Reply(204); });

// ---- staff
const desk = new Map<string, { id: string; fresh: number }>();
const PASSWORD = "lynerrum-demo", CODE = "123456";
/** Signing in counts as fresh. MOCK_FRESH=0 lets a test see the question. */
const FRESH = Number(process.env["MOCK_FRESH"] ?? 600_000);
function staffOf(c: Ctx, need?: string): Staff {
  const s = desk.get(c.sid), who = db.staff.find((x) => x.id === s?.id && x.active) ?? fail(401, "unauthorized", "Sign in first.");
  if (need && !who.permissions.includes(need)) fail(403, "forbidden", `This needs the permission ${need}.`);
  return who;
}
const sessionOf = (c: Ctx) => { const fresh = desk.get(c.sid)?.fresh ?? 0; return { staff: staffOf(c), shop: { name: db.shop.name }, fresh_until: fresh > Date.now() ? new Date(fresh).toISOString() : null }; };
const fresh = (c: Ctx) => { if ((desk.get(c.sid)?.fresh ?? 0) < Date.now()) fail(403, "fresh_sign_in_required", "Type your password again to do this."); };
const v1 = (method: string, path: string, need: string, run: Handler, keyed?: boolean) => on(method, `/v1${path}`, (c) => { staffOf(c, need); return run(c); }, keyed);
const known = (who: Staff, c: Ctx) => { if (c.body["password"] !== PASSWORD) fail(401, "wrong_credentials", "The password is not right."); if (who.two_factor && !c.body["code"]) fail(401, "code_required", "Type the code from your authenticator app."); if (who.two_factor && c.body["code"] !== CODE) fail(401, "wrong_code", "That code is not right. Codes change every 30 seconds."); };
const strong = (password: unknown) => { if (text(password).length < 12 || /^(.)\1+$/.test(text(password))) fail(422, "weak_password", "This password is too easy to guess."); };
on("POST", "/v1/session", (c) => {
  const who = db.staff.find((x) => x.email === c.body["email"] && x.active);
  if (!who || c.body["password"] !== PASSWORD) return fail(401, "wrong_credentials", "The email or the password is not right.");
  if (who.two_factor && !c.body["code"]) fail(401, "code_required", "Type the code from your authenticator app.");
  if (who.two_factor && c.body["code"] !== CODE) fail(401, "wrong_code", "That code is not right. Codes change every 30 seconds.");
  desk.set(c.sid, { id: who.id, fresh: Date.now() + FRESH }); who.last_seen_at = now(); return sessionOf(c);
}, false);
on("POST", "/v1/session/fresh", (c) => { const s = desk.get(c.sid), who = staffOf(c); if (c.body["password"] !== PASSWORD || (who.two_factor && c.body["code"] !== CODE)) fail(401, "wrong_credentials", "The password or the code is not right."); if (s) s.fresh = Date.now() + 600_000; return sessionOf(c); }, false);
// Stands in for Google: it sends the browser straight back, as the person whom MOCK_GOOGLE names.
on("GET", "/v1/session/options", () => ({ google: google.enabled }), false);
on("POST", "/v1/session/google/start", (c) => askGoogle(c, "/desk/sign-in/google"), false);
on("POST", "/v1/session/google", (c) => {
  const to = fromGoogle(c), who = db.staff[0] ?? fail(403, "forbidden", "Nobody in this shop has that address. Ask for an invitation.");
  if (who.two_factor && !c.body["two_factor_code"]) fail(401, "code_required", "Type the code from your authenticator app.");
  if (who.two_factor && c.body["two_factor_code"] !== CODE) fail(401, "wrong_code", "That code is not right. Codes change every 30 seconds.");
  waiting.delete(c.sid); desk.set(c.sid, { id: who.id, fresh: Date.now() + FRESH }); return { session: sessionOf(c), return_to: to };
}, false);
on("GET", "/v1/session", sessionOf);
on("DELETE", "/v1/session", (c) => { desk.delete(c.sid); return new Reply(204); });
on("POST", "/v1/session/two-factor", (c) => { const who = staffOf(c); known(who, c); return { secret: "JBSWY3DPEHPK3PXP", uri: `otpauth://totp/${encodeURIComponent(`${db.shop.name}:${who.email}`)}?secret=JBSWY3DPEHPK3PXP&issuer=Lynerrum` }; }, false);
on("POST", "/v1/session/password", (c) => { known(staffOf(c), c); strong(c.body["new_password"]); return sessionOf(c); }, false);
on("POST", "/v1/session/two-factor/confirm", (c) => { const who = staffOf(c); if (c.body["code"] !== CODE) fail(422, "wrong_code", "That code is not right. Check the clock on your phone."); who.two_factor = true; return { recovery_codes: Array.from({ length: 8 }, () => randomBytes(5).toString("hex")) }; }, false);
on("POST", "/v1/invites/:token", (c) => { if (c.p[0] !== "demo") fail(404, "not_found", "This invitation has ended. Ask for a new one."); strong(c.body["password"]); const who = db.staff[1]; if (who) desk.set(c.sid, { id: who.id, fresh: Date.now() + FRESH }); return sessionOf(c); }, false);
v1("GET", "/staff", "staff:manage", () => db.staff);
v1("POST", "/staff/:id/invite", "staff:manage", (c) => { fresh(c); const s = db.staff.find((x) => x.id === c.p[0]) ?? fail(404, "not_found", "No such person."); return new Reply(201, { staff: s, invite_url: "http://localhost:7411/desk/invite/demo" }); });
v1("POST", "/staff", "staff:manage", (c) => { fresh(c); const s: Staff = { id: randomUUID(), email: text(c.body["email"]), name: text(c.body["name"]), permissions: c.body["permissions"] as string[], two_factor: false, active: true, last_seen_at: null }; db.staff.push(s); return new Reply(201, { staff: s, invite_url: "http://localhost:7411/desk/invite/demo" }); });
v1("PUT", "/staff/:id", "staff:manage", (c) => { fresh(c); const s = db.staff.find((x) => x.id === c.p[0]) ?? fail(404, "not_found", "No such person."); return Object.assign(s, c.body); });
let keys = [{ id: db.uid("key-1"), label: "Accounting export", permissions: ["orders:read", "reports:read"], created_at: db.ago(60), last_four: "9f2c" }];
v1("GET", "/api-keys", "settings:read", () => keys);
v1("POST", "/api-keys", "settings:write", (c) => { fresh(c); const key = `ly_test_${randomBytes(20).toString("hex")}`, id = randomUUID(); keys.push({ id, label: text(c.body["label"]), permissions: c.body["permissions"] as string[], created_at: now(), last_four: key.slice(-4) }); return new Reply(201, { id, key }); });
v1("DELETE", "/api-keys/:id", "settings:write", (c) => { keys = keys.filter((k) => k.id !== c.p[0]); return new Reply(204); });

// ---- desk: catalogue
v1("GET", "/products", "catalog:read", (c) => { const cats = c.q.get("category"); return page(c, db.items.map((i) => i.product).filter((p) => (!c.q.get("state") || p.state === c.q.get("state")) && (!cats || p.category_ids.includes(cats)) && has(`${p.title} ${p.variants.map((v) => v.sku).join(" ")}`, c.q.get("q"))), 20); });
const productOf = (c: Ctx) => db.items.find((i) => i.product.id === c.p[0]) ?? fail(404, "not_found", "This product does not exist.");
v1("GET", "/products/:id", "catalog:read", (c) => productOf(c).product);
const uploads = new Map<string, { type: string; data: Buffer; media: { id: string; url: string; alt: string; width: number; height: number } }>();
function write(c: Ctx, item: db.Item): Product {
  const { media_ids, variants: vs, ...rest } = c.body as unknown as Omit<Product, "variants"> & { media_ids: string[]; variants: (Omit<Product["variants"][number], "id"> & { id?: string })[] };
  if (!rest.title || !rest.slug) fail(422, "invalid_body", "Give the product a name and a web address.");
  if (db.items.some((i) => i !== item && i.product.slug === rest.slug)) fail(409, "slug_taken", "Another product uses this web address.");
  const pics = [...db.items.flatMap((i) => i.product.media), ...[...uploads.values()].map((u) => u.media)];
  item.product = { ...item.product, ...rest, media: media_ids.flatMap((id) => pics.find((m) => m.id === id) ?? []), variants: vs.map((v) => ({ ...v, id: v.id ?? randomUUID() })), updated_at: now() };
  for (const v of item.product.variants) item.prices[v.id] ??= { tiers: [], low30: null, stock: 0 };
  return item.product;
}
v1("POST", "/products", "catalog:write", (c) => { const item: db.Item = { product: { id: randomUUID() } as Product, prices: {}, rating: null, rate: 1800, since: now() }; const p = write(c, item); db.items.unshift(item); return new Reply(201, p); });
v1("PUT", "/products/:id", "catalog:write", (c) => write(c, productOf(c)));
v1("DELETE", "/products/:id", "catalog:write", (c) => { productOf(c).product.state = "archived"; return new Reply(204); });
v1("GET", "/categories", "catalog:read", () => db.categories);
v1("POST", "/categories", "catalog:write", (c) => { const x = { ...(c.body as unknown as Category), id: randomUUID() }; db.categories.push(x); return new Reply(201, x); });
v1("PUT", "/categories/:id", "catalog:write", (c) => Object.assign(db.categories.find((x) => x.id === c.p[0]) ?? fail(404, "not_found", "No such category."), c.body));
v1("DELETE", "/categories/:id", "catalog:write", (c) => { if (db.categories.some((x) => x.parent_id === c.p[0])) fail(409, "has_children", "Move or delete the categories inside it first."); const i = db.categories.findIndex((x) => x.id === c.p[0]); if (i >= 0) db.categories.splice(i, 1); return new Reply(204); });
v1("POST", "/media", "catalog:write", (c) => { const id = randomUUID(), media = { id, url: `/media/up-${id}`, alt: c.q.get("alt") ?? "", width: 800, height: 800 }; uploads.set(`up-${id}`, { type: "image/png", data: c.raw, media }); return new Reply(201, media); });
v1("POST", "/imports/products", "catalog:write", (c) => { const rows = c.raw.toString().trim().split(/\r?\n/).slice(1), errors = rows.flatMap((r, i) => { const [sku, title, price] = r.split(","); return !sku ? [{ line: i + 2, detail: "The code is missing." }] : !title ? [{ line: i + 2, detail: "The name is missing." }] : price && !/^\d+(\.\d{1,2})?$/.test(price.trim()) ? [{ line: i + 2, detail: `"${price}" is not a price.` }] : []; }); const known = rows.filter((r) => variants().some((x) => x.v.sku === r.split(",")[0])).length; return { created: rows.length - known - errors.length, updated: known, errors }; });

// ---- desk: stock and prices
v1("GET", "/locations", "stock:read", () => db.locations);
v1("POST", "/locations", "stock:write", (c) => { placed(c.body as unknown as Location); const x = { ...(c.body as unknown as Location), id: randomUUID() }; db.locations.push(x); return new Reply(201, x); });
v1("PUT", "/locations/:id", "stock:write", (c) => { placed(c.body as unknown as Location); return Object.assign(db.locations.find((x) => x.id === c.p[0]) ?? fail(404, "not_found", "No such place."), c.body); });
v1("GET", "/stock", "stock:read", (c) => page(c, variants().flatMap(({ item, v, price }, n) => db.locations.slice(0, 1 + (n % 2)).map((l, i, all) => ({ variant_id: v.id, sku: v.sku, title: `${item.product.title}, ${v.title}`, location_id: l.id, location: l.name, available: all.length === 1 ? price.stock : i ? Math.floor(price.stock / 3) : price.stock - Math.floor(price.stock / 3), held: n % 7 === 0 ? 2 : 0, sold: 20 + ((n * 37) % 240) }))).filter((r) => has(`${r.sku} ${r.title}`, c.q.get("q")) && (c.q.get("low") !== "true" || r.available < 8)), 25));
v1("POST", "/stock/receipts", "stock:write", (c) => { const x = find(text(c.body["variant_id"])) ?? fail(404, "not_found", "No such product."), n = Number(c.body["quantity"]); if (!Number.isInteger(n) || n < 1) fail(422, "invalid_body", "Type a whole number above 0."); x.price.stock += n; return new Reply(201, { variant_id: x.v.id, location_id: c.body["location_id"], received: x.price.stock + 60, available: x.price.stock, held: 0, sold: 60 }); });
v1("GET", "/price-lists", "prices:read", () => db.priceLists);
v1("POST", "/price-lists", "prices:write", (c) => { const x = { ...(c.body as object), id: randomUUID() } as (typeof db.priceLists)[number]; db.priceLists.push(x); return new Reply(201, x); });
v1("PUT", "/price-lists/:id", "prices:write", (c) => Object.assign(db.priceLists.find((x) => x.id === c.p[0]) ?? fail(404, "not_found", "No such list."), c.body));
const tiersOf = (list: string, id: string) => (list === db.uid("pl-base") ? find(id)?.price.tiers : list === db.uid("pl-hotel") ? db.contract[id] : undefined) ?? [];
v1("GET", "/price-lists/:id/prices", "prices:read", (c) => page(c, variants().map(({ item, v }) => ({ variant_id: v.id, sku: v.sku, title: `${item.product.title}, ${v.title}`, tiers: tiersOf(c.p[0] ?? "", v.id) })).filter((r) => has(`${r.sku} ${r.title}`, c.q.get("q"))), 25));
v1("PUT", "/price-lists/:id/prices/:variant", "prices:write", (c) => { const [list = "", id = ""] = c.p, x = find(id) ?? fail(404, "not_found", "No such product."), tiers = c.body["tiers"] as typeof x.price.tiers; if (list === db.uid("pl-base")) x.price.tiers = tiers; else db.contract[id] = tiers; return { variant_id: id, sku: x.v.sku, title: `${x.item.product.title}, ${x.v.title}`, tiers }; });
v1("GET", "/variants/:id/price-history", "prices:read", (c) => { const x = find(c.p[0] ?? ""), base = x?.price.tiers[0]?.unit; return !x || !base ? [] : [{ at: db.ago(3), unit: priceNow(x.item, base) }, { at: db.ago(38), unit: base }, { at: db.ago(121), unit: paise(base.amount + 10000) }, { at: db.ago(160), unit: null }, { at: db.ago(200), unit: paise(base.amount - 5000) }]; });
v1("GET", "/promotions", "prices:read", () => db.promotions);
v1("POST", "/promotions", "prices:write", (c) => { const x = { ...(c.body as object), id: randomUUID(), uses: 0 } as Promotion; db.promotions.unshift(x); return new Reply(201, x); });
v1("PUT", "/promotions/:id", "prices:write", (c) => Object.assign(db.promotions.find((x) => x.id === c.p[0]) ?? fail(404, "not_found", "No such offer."), c.body));
v1("POST", "/quotes", "prices:read", (c) => quote(c.body as unknown as QuoteRequest), false);

// ---- desk: orders
/** `from` and `to` are moments, not days, and `q` is the start of a number or a whole email. */
v1("GET", "/orders", "orders:read", (c) => {
  const s = c.q.get("state"), q = (c.q.get("q") ?? "").trim().toLowerCase(), time = (name: string) => { const v = c.q.get(name); if (!v) return null; if (!/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(\.\d+)?(Z|[+-]\d\d:\d\d)$/.test(v)) fail(400, "invalid_query", `\`${name}\` is not a time.`); return Date.parse(v); }, from = time("from"), to = time("to");
  return page(c, db.orders.filter((o) => (!s || o.state === s) && (c.q.get("refused_refunds") !== "true" || o.refused_refunds.length > 0) && (!q || o.number.toLowerCase().startsWith(q) || o.email.toLowerCase() === q) && (from === null || Date.parse(o.placed_at) >= from) && (to === null || Date.parse(o.placed_at) < to)), 20);
});
const paymentOf = (o: Order) => db.uid(`pay-${o.id}`);
const orderOf = (c: Ctx) => db.orders.find((o) => o.id === c.p[0]) ?? fail(404, "not_found", "This order does not exist.");
v1("GET", "/orders/counts", "orders:read", () => { const n: Record<string, number> = { awaiting_approval: 0, payment_pending: 0, paid: 0, fulfilling: 0, completed: 0, expired: 0, cancelled: 0, refunded: 0 }; for (const o of db.orders) n[o.state] = (n[o.state] ?? 0) + 1; return n; });
v1("POST", "/orders/:id/notes", "orders:write", (c) => { const o = orderOf(c); o.events.push({ at: now(), text: `Note: ${text(c.body["text"], 1000)}`, actor: staffOf(c).name }); return new Reply(201, o); });
v1("POST", "/orders/:id/returns", "orders:write", (c) => {
  const o = orderOf(c), lines = c.body["lines"] as Return["lines"];
  for (const l of lines) { const x = o.lines.find((y) => y.variant_id === l.variant_id), open = o.returns.filter((r) => r.state === "requested" || r.state === "approved").flatMap((r) => r.lines).filter((y) => y.variant_id === l.variant_id).reduce((n, y) => n + y.quantity, 0); if (!x || l.quantity > x.dispatched - x.returned - open) fail(409, "too_many_units", "No more of this product can be sent or returned."); }
  o.returns.push({ id: randomUUID(), state: "requested", reason: text(c.body["reason"], 1000), lines, refund: null, created_at: now() }); o.events.push({ at: now(), text: "Return asked for", actor: staffOf(c).name }); return new Reply(201, o);
});
v1("GET", "/orders/:id", "orders:read", orderOf);
v1("GET", "/orders/:id/credit-notes", "orders:read", (c) => creditNotes(orderOf(c)));
v1("POST", "/orders/:id/shipments", "orders:write", (c) => { const o = orderOf(c), lines = c.body["lines"] as { variant_id: string; quantity: number }[]; if (o.id === db.DISPUTED) fail(409, "order_state", "This cannot be done: the buyer's bank took the money back."); if (!["paid", "fulfilling"].includes(o.state)) fail(409, "wrong_state", "This order is not ready to dispatch."); for (const l of lines) { const x = o.lines.find((y) => y.variant_id === l.variant_id); if (!x || x.dispatched + l.quantity > x.quantity) fail(422, "invalid_body", "That is more than the order has left to send."); } for (const l of lines) { const x = o.lines.find((y) => y.variant_id === l.variant_id); if (x) x.dispatched += l.quantity; } o.shipments.push({ id: randomUUID(), carrier: text(c.body["carrier"]), tracking: text(c.body["tracking"]) || null, lines, dispatched_at: now(), delivered_at: null }); o.state = "fulfilling"; o.events.push({ at: now(), text: `Dispatched with ${text(c.body["carrier"])}`, actor: staffOf(c).name }); return new Reply(201, o); });
v1("POST", "/orders/:id/deliver", "orders:write", (c) => { const o = orderOf(c), s = o.shipments.find((x) => x.id === c.body["shipment_id"]) ?? fail(404, "not_found", "No such parcel."); s.delivered_at = now(); if (o.lines.every((l) => l.dispatched === l.quantity) && o.shipments.every((x) => x.delivered_at)) o.state = "completed"; o.events.push({ at: now(), text: "Delivered", actor: staffOf(c).name }); return o; });
v1("POST", "/orders/:id/cancel", "orders:write", (c) => cancel(orderOf(c), text(c.body["reason"]), staffOf(c).name));
v1("POST", "/orders/:id/refunds", "orders:refund", (c) => {
  fresh(c); const o = orderOf(c), amount = (c.body["amount"] as Money).amount;
  const named = c.body["payment_id"], refused = o.refused_refunds.find((r) => r.payment_id === (named ?? paymentOf(o)));
  if (named != null && named !== paymentOf(o)) fail(404, "not_found", "This order does not exist.");
  if (o.payment_state !== "paid" && o.payment_state !== "partly_refunded") fail(409, "not_paid", "the order is not paid yet");
  if (amount < 1) fail(422, "invalid_body", "The body does not fit this request: `amount` must be more than zero.");
  if (c.body["restock"] && amount !== leftOf(o)) fail(422, "invalid_body", "The body does not fit this request: `restock` goes only with a refund of everything that is left.");
  if (c.body["restock"]) for (const l of o.lines) { const x = find(l.variant_id); if (x) x.price.stock += l.quantity; }
  if (refused) o.refused_refunds = o.refused_refunds.map((r) => ({ ...r, amount: paise(r.amount.amount - amount) })).filter((r) => r.amount.amount > 0);
  o.events.push({ at: now(), text: `Refund on its way: ${text(c.body["reason"])}`, actor: staffOf(c).name }); giveBack(o, amount); return new Reply(201, o);
});
v1("POST", "/orders/:id/payment-received", "orders:write", (c) => {
  fresh(c);
  const o = orderOf(c), account = o.payment_method === "credit" ? o.organisation : null, given = c.body["reference"];
  if (o.payment_method !== "cod" && o.payment_method !== "credit") fail(409, "order_state", "This cannot be done: only the gateway can say that this order is paid.");
  if (!account && given != null) fail(422, "invalid_body", "The body does not fit this request: `reference` is only for an order that an organisation bought on account.");
  if (account) {
    const before = (db.transfers[account.id] ?? []).find((p) => p.order_id === o.id);
    if (before && same(before.reference) === same(text(given))) return o;
    if (before || o.payment_state !== "pending") fail(409, "order_state", "This cannot be done: this order is paid already.");
    transfer(c, account.id, o.total, o.id);
    const of = db.organisations.find((x) => x.id === account.id); if (of) of.credit_used = paise(of.credit_used.amount - o.total.amount);
  }
  if (o.payment_state !== "pending") return o;
  o.payment_state = "paid"; o.events.push({ at: now(), text: "Payment received", actor: staffOf(c).name }); return o;
});
v1("GET", "/orders/:id/invoice", "orders:read", (c) => invoice(orderOf(c)));
v1("GET", "/returns", "orders:read", (c) => page(c, db.orders.flatMap((o) => o.returns.map((r) => ({ ...r, order_id: o.id, order_number: o.number }))).filter((r) => !c.q.get("state") || r.state === c.q.get("state"))));
/** The server's steps: only one follows another, and each takes only its own fields. */
const BEFORE: Partial<Record<Return["state"], Return["state"]>> = { approved: "requested", rejected: "requested", received: "approved", refunded: "received" };
v1("PUT", "/returns/:id", "orders:write", (c) => {
  const o = db.orders.find((x) => x.returns.some((y) => y.id === c.p[0])) ?? fail(404, "not_found", "No such return."), r = o.returns.find((x) => x.id === c.p[0]) ?? fail(404, "not_found", "No such return.");
  const to = c.body["state"] as Return["state"], money = c.body["refund"] as Money | undefined, restock = c.body["restock"];
  if (!BEFORE[to] || (money && to !== "refunded") || (restock != null && to !== "received")) fail(422, "invalid_body", "The body does not fit this request: `refund` goes only with `refunded` and `restock` only with `received`.");
  if (to === "refunded") { staffOf(c, "orders:refund"); fresh(c); }
  if (r.state !== BEFORE[to]) fail(409, "order_state", "This cannot be done: the return is not in the state that comes before this one.");
  const say = (what: string) => o.events.push({ at: now(), text: what, actor: staffOf(c).name });
  if (to === "refunded") {
    if (o.payment_state === "pending") { if (money || o.lines.some((l) => l.returned < l.quantity)) fail(409, "not_paid", "the order is not paid yet"); o.state = "cancelled"; o.payment_state = "none"; say("Return closed"); }
    else { const amount = money ?? fail(422, "invalid_body", "The body does not fit this request: say how much to refund in `refund`."); if (amount.amount > leftOf(o)) fail(409, "refund_too_large", `only ${leftOf(o)} minor units are left to refund`); say("Return closed"); r.refund = amount; giveBack(o, amount.amount); }
  } else if (to === "received") {
    for (const l of r.lines) { const line = o.lines.find((y) => y.variant_id === l.variant_id), x = find(l.variant_id); if (line) line.returned += l.quantity; if (x && restock !== false) x.price.stock += l.quantity; }
    say(restock === false ? "Return arrived, not fit for sale" : "Return arrived");
  } else say(to === "approved" ? "Return approved" : "Return refused");
  r.state = to; return r;
});

// ---- desk: people
v1("GET", "/customers", "customers:read", (c) => page(c, db.customers.filter((x) => has(`${x.name} ${x.email} ${x.phone ?? ""}`, c.q.get("q")))));
v1("GET", "/customers/:id", "customers:read", (c) => db.customers.find((x) => x.id === c.p[0]) ?? fail(404, "not_found", "No such customer."));
v1("DELETE", "/customers/:id", "customers:write", (c) => { fresh(c); const i = db.customers.findIndex((x) => x.id === c.p[0]); if (i >= 0) db.customers.splice(i, 1); return new Reply(204); });
v1("GET", "/reviews", "orders:read", (c) => page(c, db.reviews.filter((r) => !c.q.get("state") || r.state === c.q.get("state")).map(({ slug: _s, ...r }) => r), 20));
v1("PUT", "/reviews/:id", "orders:write", (c) => { const r = db.reviews.find((x) => x.id === c.p[0]) ?? fail(404, "not_found", "No such review."); return Object.assign(r, c.body); });
v1("GET", "/organisations", "trade:read", (c) => page(c, db.organisations.filter((o) => !c.q.get("state") || o.state === c.q.get("state"))));
const orgOf = (c: Ctx) => db.organisations.find((o) => o.id === c.p[0]) ?? fail(404, "not_found", "No such organisation.");
v1("GET", "/organisations/:id", "trade:read", orgOf);
v1("POST", "/organisations", "trade:write", (c) => { fresh(c); const o: Organisation = { ...(c.body as unknown as Organisation), id: randomUUID(), credit_used: inr(0) }; db.organisations.unshift(o); return new Reply(201, o); });
v1("PUT", "/organisations/:id", "trade:write", (c) => {
  fresh(c);
  const o = orgOf(c); if (c.body["state"] === "pending" && o.state !== "pending") fail(422, "invalid_body", "The body does not fit this request: `state` must be active or suspended: the application was already decided.");
  return Object.assign(o, c.body, { phone: text(c.body["phone"]) || o.phone });
});
v1("GET", "/organisations/:id/members", "trade:read", (c) => db.members[orgOf(c).id] ?? []);
const limitOf = (body: Record<string, unknown>) => { const limit = (body["order_limit"] as Money | null) ?? null; if (limit && body["role"] === "admin") fail(422, "invalid_body", "The body does not fit this request: `order_limit` must be null for an admin, who could lift it."); return limit; };
const keepAnAdmin = (list: Member[], id: string) => { if (list.some((m) => m.id === id && m.role === "admin") && !list.some((m) => m.id !== id && m.role === "admin")) fail(409, "last_admin", "Nobody else could manage the members any more. Make somebody else an admin first."); };
const addMember = (org: string, body: Record<string, unknown>) => {
  const list = (db.members[org] ??= []), email = text(body["email"]).toLowerCase(), order_limit = limitOf(body), who = customer(email);
  if (list.length >= 200) fail(409, "too_many_members", "This cannot be done: the organisation has too many members.");
  if (list.some((m) => m.email === email)) fail(409, "already_member", "This cannot be done: this person already belongs to the organisation.");
  if (who.organisation_id) fail(409, "cannot_add", "This cannot be done: this person cannot be added.");
  const m: Member = { id: randomUUID(), customer_id: who.id, email, name: text(body["name"]), role: body["role"] as "buyer", order_limit }; who.organisation_id = org; list.push(m); return new Reply(201, m);
};
const dropMember = (org: string, id: string) => {
  const list = db.members[org] ?? [], at = list.findIndex((m) => m.id === id), gone = list[at] ?? fail(404, "not_found", "No such person.");
  keepAnAdmin(list, id); list.splice(at, 1); customer(gone.email).organisation_id = null; return new Reply(204);
};
v1("POST", "/organisations/:id/members", "trade:write", (c) => addMember(orgOf(c).id, c.body));
v1("DELETE", "/organisations/:id/members/:m", "trade:write", (c) => dropMember(orgOf(c).id, c.p[1] ?? ""));
/** Spaces and small letters make no difference to a bank reference. */
const same = (reference: string) => reference.replace(/\s/g, "").toUpperCase();
function transfer(c: Ctx, org: string, amount: Money, order_id: string | null): void {
  const reference = text(c.body["reference"]).trim(), list = (db.transfers[org] ??= []);
  if (!reference || reference.length > 100) fail(422, "invalid_body", "The body does not fit this request: `reference` must have 1 to 100 characters on one line.");
  if (list.some((p) => !p.reversed && same(p.reference) === same(reference))) fail(409, "reference_used", "This cannot be done: a payment with this reference is already recorded.");
  list.unshift({ id: randomUUID(), amount, reference, order_id, recorded_by: `staff:${staffOf(c).id}`, created_at: now(), reversed: null });
}
v1("GET", "/organisations/:id/payments", "trade:read", (c) => page(c, db.transfers[orgOf(c).id] ?? []));
v1("POST", "/organisations/:id/payments", "trade:write", (c) => { fresh(c); const o = orgOf(c), amount = c.body["amount"] as Money; if (!(amount.amount > 0)) fail(422, "invalid_body", "The body does not fit this request: `amount` must be above 0."); transfer(c, o.id, amount, null); o.credit_used = paise(o.credit_used.amount - amount.amount); return new Reply(201, o); });
v1("POST", "/organisations/:id/payments/:payment/reverse", "trade:write", (c) => {
  fresh(c); const o = orgOf(c), p = db.transfers[o.id]?.find((x) => x.id === c.p[1]) ?? fail(404, "not_found", "No such payment."), reason = text(c.body["reason"], 1000).trim();
  if (!reason) fail(422, "invalid_body", "The body does not fit this request: `reason` must have 1 to 1,000 characters.");
  if (p.order_id) fail(409, "order_payment", "This cannot be done: this payment was for one order. Refund the order instead.");
  if (p.reversed) fail(409, "already_reversed", "This cannot be done: this payment was taken back already.");
  p.reversed = { at: now(), by: `staff:${staffOf(c).id}`, reason }; o.credit_used = paise(o.credit_used.amount + p.amount.amount); return o;
});
v1("GET", "/organisations/:id/supplies", "trade:read", (c) => ({ product_ids: db.supplies[orgOf(c).id] ?? [] }));
v1("PUT", "/organisations/:id/supplies", "trade:write", (c) => {
  const o = orgOf(c), ids = [...new Set(c.body["product_ids"] as string[])].sort();
  if (ids.length && o.kind === "buyer") fail(422, "invalid_body", "The body does not fit this request: this organisation is not a supplier.");
  if (ids.some((id) => !db.items.some((i) => i.product.id === id))) fail(422, "invalid_body", "The body does not fit this request: `product_ids` has an unknown product.");
  if (Object.entries(db.supplies).some(([other, list]) => other !== o.id && list.some((id) => ids.includes(id)))) fail(409, "supplied_by_another", "Another organisation supplies one of these products. Take it from that one first.");
  db.supplies[o.id] = ids; return { product_ids: ids };
});

// ---- desk: reports and settings
const sold = () => db.orders.filter((o) => !["cancelled", "expired", "awaiting_approval"].includes(o.state));
v1("GET", "/reports/today", "reports:read", () => { const day = (n: number) => { const d = db.dayOf(db.ago(n)), list = sold().filter((o) => db.dayOf(o.placed_at) === d); return { date: d, total: paise(list.reduce((s, o) => s + o.total.amount, 0)), orders: list.length }; }; const t = day(0); return { to_dispatch: db.orders.filter((o) => o.state === "paid").length, returns_waiting: db.orders.flatMap((o) => o.returns).filter((r) => r.state === "requested").length, low_stock: variants().filter((x) => x.price.stock < 8 && x.item.product.state === "active").length, reviews_waiting: db.reviews.filter((r) => r.state === "pending").length, approvals_waiting: db.organisations.filter((o) => o.state === "pending").length, sales_today: t.total, orders_today: t.orders, sales_7_days: [6, 5, 4, 3, 2, 1, 0].map(day) }; });
/** The server's rule for every range: this month without days, and at most 366 of them. */
function days(c: Ctx): [from: string, to: string] {
  const to = c.q.get("to") ?? db.dayOf(now()), from = c.q.get("from") ?? `${to.slice(0, 8)}01`;
  if (from > to || (Date.parse(to) - Date.parse(from)) / 86_400_000 >= 366) fail(422, "invalid_query", "`from` must not be after `to`, and an answer covers at most 366 days.");
  return [from, to];
}
v1("GET", "/reports/sales", "reports:read", (c) => {
  const [from, to] = days(c), by = c.q.get("by") ?? "day", rows = new Map<string, { key: string; label: string; orders: number; units: number; total: Money }>();
  if (by === "day") for (let d = new Date(from + "T00:00:00Z"); db.dayOf(d.toISOString()) <= to && rows.size < 400; d = new Date(d.getTime() + 86_400_000)) { const k = db.dayOf(d.toISOString()); rows.set(k, { key: k, label: k, orders: 0, units: 0, total: inr(0) }); }
  for (const o of sold()) { const d = db.dayOf(o.placed_at); if (d < from || d > to) continue; for (const [n, l] of o.lines.entries()) { const x = find(l.variant_id), cat = db.categories.find((k) => k.id === x?.item.product.category_ids[0]), [key, label] = by === "product" ? [x?.item.product.id ?? "", x?.item.product.title ?? l.title] : by === "category" ? [cat?.id ?? "none", cat?.name ?? "No category"] : [d, d]; const r = rows.get(key) ?? { key, label, orders: 0, units: 0, total: inr(0) }; r.units += l.quantity; r.orders += n === 0 || by !== "day" ? 1 : 0; r.total = paise(r.total.amount + l.total.amount); rows.set(key, r); } if (o.shipping_cost.amount) { const key = by === "day" ? d : "delivery", r = rows.get(key) ?? { key, label: "Delivery", orders: 0, units: 0, total: inr(0) }; r.orders += by === "day" ? 0 : 1; r.total = paise(r.total.amount + o.shipping_cost.amount); rows.set(key, r); } }
  const list = [...rows.values()]; if (by !== "day") list.sort((a, b) => b.total.amount - a.total.amount);
  return { rows: list, total: paise(list.reduce((n, r) => n + r.total.amount, 0)) };
});
v1("GET", "/reports/gst", "reports:read", (c) => { const rows = new Map<number, number[]>(); for (const o of sold().filter((x) => x.placed_at.startsWith(c.q.get("month") ?? "") && x.payment_state !== "pending")) for (const l of invoice(o).lines) { const r = rows.get(l.rate_bp) ?? [0, 0, 0, 0]; rows.set(l.rate_bp, [l.taxable, l.cgst, l.sgst, l.igst].map((m, i) => m.amount + (r[i] ?? 0))); } const list = [...rows].sort(([a], [b]) => a - b); return { month: c.q.get("month"), rows: list.map(([rate_bp, [t = 0, cg = 0, s = 0, ig = 0]]) => ({ rate_bp, taxable: paise(t), cgst: paise(cg), sgst: paise(s), igst: paise(ig) })), taxable: paise(list.reduce((n, [, r]) => n + (r[0] ?? 0), 0)), tax: paise(list.reduce((n, [, r]) => n + (r[1] ?? 0) + (r[2] ?? 0) + (r[3] ?? 0), 0)) }; });
v1("GET", "/reports/compliance", "reports:read", () => [
  { code: "grievance", title: "Grievance officer is named", state: "ok", detail: "Shown on the legal page of your shop.", link: "/settings/shop" },
  { code: "price_history", title: "Lower prices are honest", state: "ok", detail: "Every offer is compared with the lowest price of the 30 days before it.", link: "/prices" },
  { code: "origin", title: "Country of origin", state: "attention", detail: "1 product has no maker or country.", link: "/products?state=draft" },
  { code: "gst", title: "GST number and HSN codes", state: "ok", detail: "All active products have an HSN code.", link: "/reports/gst" },
  { code: "dark_patterns", title: "Yearly dark-pattern audit", state: "missing", detail: "No audit is recorded for 2026. The guidelines ask for one each year.", link: null },
  { code: "retention", title: "Personal data is erased on time", state: "ok", detail: "Erasure requests are finished within 7 days.", link: "/customers" },
]);
on("GET", "/v1/exports/:name", (c) => { staffOf(c, "reports:export"); if (c.p[0] === "customers.csv") staffOf(c, "customers:read"); fresh(c); if (c.p[0] !== "products.csv") days(c); return new Reply(200, "number,placed_at,total\n" + db.orders.map((o) => `${o.number},${o.placed_at},${o.total.amount / 100}`).join("\n"), "text/csv"); });
v1("GET", "/settings/shop", "settings:read", () => { const { logo, home, ...rest } = db.shop; return { ...rest, logo_id: logo?.id ?? null, home: home.map((h) => h.type === "hero" ? { type: h.type, title: h.title, text: h.text, link: h.link, link_label: h.link_label, media_id: h.media?.id ?? null } : h) }; });
v1("PUT", "/settings/shop", "settings:write", (c) => { fresh(c); const legal = c.body["legal"] as typeof db.legal; for (const k of ["business_name", "address", "support_email", "support_phone", "grievance_officer"] as const) if (!legal[k].trim() || legal[k] !== legal[k].trim()) fail(422, "invalid_body", `The body does not fit this request: \`legal.${k}\` must not be empty or have spaces around it.`); unclaimed(c.body); const { home, logo_id: _logo, ...rest } = c.body as { home: Record<string, unknown>[]; logo_id: string | null }; const pics = db.items.flatMap((i) => i.product.media); Object.assign(db.shop, rest, { home: home.map(({ media_id, ...h }) => h["type"] === "hero" ? { ...h, media: pics.find((m) => m.id === media_id) ?? null } : h) }); return c.body; });
/** A few of the server's words are enough to show the screen. */
function unclaimed(body: Record<string, unknown>): void {
  const look = (field: string, value: unknown) => { const words = /(\d+ ?% off|sale ends|only \d+ left|same day delivery|limited stock)/i.exec(JSON.stringify(value ?? ""))?.[1]; if (words) fail(422, "claim_without_evidence", `\`${field}\` says "${words.toLowerCase()}". Lynerrum shows such claims itself, with the evidence: discounts from the price history, low stock from a live count, and delivery dates from your delivery rules`); };
  look("tagline", body["tagline"]); (body["home"] as unknown[]).forEach((h, i) => look(`home[${i}].title`, h));
}
v1("GET", "/webhooks", "webhooks:manage", () => db.webhooks);
v1("POST", "/webhooks", "webhooks:manage", (c) => { fresh(c); const w = { id: randomUUID(), url: text(c.body["url"]), events: c.body["events"] as string[], active: true, last_status: null, failures: 0 }; db.webhooks.push(w); return new Reply(201, { webhook: w, secret: `whsec_${randomBytes(24).toString("base64url")}` }); });
const hookOf = (c: Ctx) => db.webhooks.find((w) => w.id === c.p[0]) ?? fail(404, "not_found", "No such webhook.");
v1("PUT", "/webhooks/:id", "webhooks:manage", (c) => { fresh(c); return Object.assign(hookOf(c), c.body); });
v1("DELETE", "/webhooks/:id", "webhooks:manage", (c) => { db.webhooks.splice(db.webhooks.indexOf(hookOf(c)), 1); return new Reply(204); });
const sent = new Map<string, WebhookDelivery[]>();
const delivered = (w: Webhook) => { let list = sent.get(w.id); if (!list) { list = [0, 1, 2].map((i) => ({ id: randomUUID(), kind: i === 1 ? "stock.low" : "order.paid", state: w.failures && i === 0 ? "dead" : "done", tries: w.failures && i === 0 ? 8 : 1, last_status: w.failures && i === 0 ? 500 : 200, last_error: null, created_at: db.ago(i, 40), next_try_at: null })); sent.set(w.id, list); } return list; };
v1("GET", "/webhooks/:id/deliveries", "webhooks:manage", (c) => page(c, delivered(hookOf(c))));
v1("POST", "/webhooks/:id/test", "webhooks:manage", (c) => { const w = hookOf(c), d: WebhookDelivery = { id: randomUUID(), kind: "test", state: "queued", tries: 0, last_status: null, last_error: null, created_at: now(), next_try_at: now() }; delivered(w).unshift(d); setTimeout(() => { Object.assign(d, { state: "done", tries: 1, last_status: 200, next_try_at: null }); w.last_status = 200; w.failures = 0; }, 1500).unref(); return { delivery_id: d.id }; }, false);
v1("GET", "/extensions", "extensions:manage", () => db.extensions);
v1("POST", "/extensions", "extensions:manage", (c) => { fresh(c); const e = { id: randomUUID(), name: c.q.get("name") ?? "", hook: c.q.get("hook") as "discount", active: false, on_error: c.q.get("hook") === "validate" ? (c.q.get("on_error") ?? "refuse") as "refuse" : "allow" as const, size_bytes: c.raw.length, updated_at: now(), last_error: null }; db.extensions.push(e); return new Reply(201, e); });
v1("PUT", "/extensions/:id", "extensions:manage", (c) => { fresh(c); return Object.assign(db.extensions.find((e) => e.id === c.p[0]) ?? fail(404, "not_found", "No such extension."), c.body); });
v1("DELETE", "/extensions/:id", "extensions:manage", (c) => { const i = db.extensions.findIndex((e) => e.id === c.p[0]); if (i >= 0) db.extensions.splice(i, 1); return new Reply(204); });
v1("POST", "/extensions/:id/try", "extensions:manage", (c) => { if (!(c.body["lines"] as { unit?: Money }[]).every((l) => l.unit)) fail(422, "invalid_body", "Each line needs `unit`."); return { output: { discounts: [{ label: "Three or more", percent_bp: 500 }] }, fuel_used: 18_204, error: null }; }, false);
let origins = ["https://recipes.example.test", "http://localhost:7413"];
export const embedOrigins = () => origins;
let rules: DeliveryRules | null = { origin_state: "27", zones: [
  { prefixes: ["4"], min_days: 2, max_days: 3, cost: inr(79), free_above: inr(999), cash_on_delivery: true },
  { prefixes: ["7"], min_days: 6, max_days: 9, cost: inr(79), free_above: inr(999), cash_on_delivery: false },
  { prefixes: [""], min_days: 4, max_days: 7, cost: inr(79), free_above: inr(999), cash_on_delivery: true },
] };
v1("GET", "/settings/delivery", "settings:read", () => rules ?? fail(404, "not_found", "No delivery rules are saved."));
v1("PUT", "/settings/delivery", "settings:write", (c) => { rules = c.body as unknown as DeliveryRules; return rules; });
let gateway: PaymentSettings = { test: true, cod: true, credit: true, razorpay: false, razorpay_key_id: null, razorpay_hook_path: `/hooks/razorpay/${db.uid("tenant")}` };
v1("GET", "/settings/payments", "settings:read", () => gateway);
v1("PUT", "/settings/payments", "settings:write", (c) => { fresh(c); const { razorpay_keys, ...on } = c.body as unknown as PaymentSettingsInput; if (on.razorpay && !razorpay_keys && !gateway.razorpay_key_id) fail(422, "invalid_body", "Razorpay needs keys first."); gateway = { ...gateway, ...on, razorpay_key_id: razorpay_keys?.key_id ?? gateway.razorpay_key_id }; return gateway; });
v1("GET", "/settings/google-sign-in", "settings:read", () => googleAnswer());
v1("PUT", "/settings/google-sign-in", "settings:write", (c) => { fresh(c); const b = c.body as unknown as GoogleSignInInput; if (!b.client_secret && (!google.secret_set || b.client_id !== google.client_id)) fail(422, "invalid_body", "a new `client_id` needs its `client_secret`"); google.enabled = b.enabled; google.client_id = b.client_id || null; google.secret_set ||= Boolean(b.client_secret); google.shop = b.shop_redirect_uri || null; return googleAnswer(); });
v1("GET", "/payments", "orders:read", (c) => page(c, db.orders.filter((o) => (!c.q.get("order_id") || o.id === c.q.get("order_id")) && ["paid", "partly_refunded", "refunded"].includes(o.payment_state)).map((o): Payment => ({
  id: paymentOf(o), order_id: o.id, method: o.payment_method, state: "paid", amount: o.total, refunded: o.refunded, charged_back: o.id === db.DISPUTED ? o.total : inr(0), gateway_payment_id: null, failure: null, created_at: o.placed_at, settled_at: o.placed_at,
}))));
v1("GET", "/payments/differences", "orders:read", () => [{ payment_id: db.uid("payment-1"), kind: "refunded_elsewhere", seen: 45_000, times: 3, last_at: db.ago(1) }]);
v1("GET", "/tax-classes", "prices:read", () => [["gst_0", "No GST"], ["gst_3", "GST 3%"], ["gst_5", "GST 5%"], ["gst_12", "GST 12%"], ["gst_18", "GST 18%"], ["gst_28", "GST 28%"], ["gst_40", "GST 40%"]].map(([code, name]) => ({ code, name })));
v1("GET", "/settings/embedding", "settings:read", () => ({ origins }));
v1("PUT", "/settings/embedding", "settings:write", (c) => { fresh(c); origins = c.body["origins"] as string[]; return { origins }; });
v1("GET", "/settings/host-sign-in", "settings:read", () => ({ trust_email: trust }));
v1("PUT", "/settings/host-sign-in", "settings:write", (c) => { fresh(c); trust = c.body["trust_email"] === true; return { trust_email: trust }; }, false);
let takeouts: Takeout[] = [];
v1("GET", "/takeouts", "staff:manage", (c) => { staffOf(c, "reports:export"); return takeouts; });
v1("POST", "/takeouts", "staff:manage", (c) => { staffOf(c, "reports:export"); fresh(c); const t: Takeout = { id: randomUUID(), state: "running", bytes: 0, asked_at: now(), changed_at: now() }; takeouts = [t, ...takeouts]; setTimeout(() => { t.state = "ready"; t.bytes = 48_212_000; t.changed_at = now(); }, 3000).unref(); return new Reply(201, { id: t.id }); });
v1("POST", "/takeouts/:id/download", "staff:manage", (c) => { staffOf(c, "reports:export"); fresh(c); const t = takeouts.find((x) => x.id === c.p[0] && x.state === "ready") ?? fail(404, "not_found", "This file is not here any more."); t.state = "taken"; t.changed_at = now(); return new Reply(200, db.orders.map((o) => JSON.stringify({ table: "orders", row: { number: o.number } })).join("\n"), "application/x-ndjson"); }, false);
v1("POST", "/embed-tokens", "settings:write", () => ({ token: `fet_${randomBytes(24).toString("base64url")}`, expires_at: new Date(Date.now() + 3_600_000).toISOString() }), false);
v1("GET", "/journal", "reports:read", (c) => page(c, db.orders.map((o, i) => ({ seq: i ? 48_210 - i : null, at: o.placed_at, kind: "order.placed", entity_id: o.id, data: { number: o.number }, sealed: i > 1 })).filter((e) => !c.q.get("entity_id") || e.entity_id === c.q.get("entity_id")), 25));
v1("GET", "/journal/key", "reports:read", () => ({ algorithm: "Ed25519", public_key: randomBytes(32).toString("base64url") }));
v1("GET", "/journal/seals", "reports:read", (c) => page(c, Array.from({ length: 12 }, (_, i) => ({ seal_no: 804 - i, first_seq: 48_209 - i * 60 - 59, last_seq: 48_209 - i * 60, hash: createHash("sha256").update(`s${i}`).digest("hex"), previous_hash: createHash("sha256").update(`s${i + 1}`).digest("hex"), sealed_at: db.ago(0, 15 + i * 60), signature: createHash("sha512").update(`s${i}`).digest("base64url") }))));

// ---- trade
function org(c: Ctx) { const who = me(c), o = db.organisations.find((x) => x.id === who.organisation?.id) ?? fail(403, "no_organisation", "This account does not belong to a trade organisation."); const member = db.members[o.id]?.find((m) => m.email === who.email) ?? fail(403, "no_organisation", "This account does not belong to a trade organisation."); return { organisation: o, member }; }
function open(c: Ctx) { const x = org(c); if (x.organisation.state !== "active") fail(403, "organisation_not_active", "The shop has not opened this trade account, or has suspended it."); return x; }
function buying(c: Ctx) { const x = open(c); if (x.organisation.kind === "supplier") fail(403, "not_a_buyer", "This cannot be done: the organisation supplies the shop and does not buy from it."); return x; }
function admin(c: Ctx) { const x = open(c); if (x.member.role !== "admin") fail(403, "role", "This cannot be done: only an admin may do this."); return x.organisation; }
function supplier(c: Ctx) { const x = open(c); if (x.organisation.kind === "buyer") fail(403, "not_a_supplier", "This organisation does not supply goods to the shop."); return x; }
on("POST", "/trade/apply", (c) => { const p = customer(me(c).email), phone = text(c.body["phone"]); if (p.organisation_id) fail(409, "already_member", "You already belong to an organisation."); const o: Organisation = { id: randomUUID(), name: text(c.body["name"]), gstin: text(c.body["gstin"]) || null, state: "pending", kind: c.body["kind"] as "buyer", phone, price_list_id: null, credit_limit: inr(0), credit_used: inr(0), terms_days: 0, minimum_order: null }; db.organisations.unshift(o); p.organisation_id = o.id; db.members[o.id] = [{ id: randomUUID(), customer_id: p.id, email: p.email, name: p.name || p.email, role: "admin", order_limit: null }]; return new Reply(201, o); });
on("GET", "/trade/me", org);
on("GET", "/trade/catalog", (c) => { buying(c); return page(c, variants().filter((x) => x.item.product.state === "active" && db.contract[x.v.id]).map(({ item, v, price }, i) => ({ variant_id: v.id, sku: v.sku, title: item.product.title, variant_title: v.title, image: item.product.media[0] ?? null, pack_size: [6, 4, 2, 12][i % 4] ?? 1, tiers: db.contract[v.id] ?? [], tax_inclusive: false, available: price.stock, last_ordered: i % 5 === 0 ? 24 : null })).filter((r) => has(`${r.sku} ${r.title} ${r.variant_title}`, c.q.get("q"))), 100); });
on("POST", "/trade/lines", (c) => { buying(c); const lines: { sku: string; quantity: number; variant_id: string }[] = [], unknown: string[] = []; for (const row of text(c.body["text"], 20_000).split("\n").map((r) => r.trim()).filter(Boolean)) { const [sku = "", n = ""] = row.split(/[\s,;]+/), x = variants().find((y) => y.v.sku === sku.toUpperCase()); if (x && /^\d+$/.test(n) && Number(n) > 0) lines.push({ sku: x.v.sku, quantity: Number(n), variant_id: x.v.id }); else unknown.push(row); } return { lines, unknown }; }, false);
/** Without a pincode the total has no delivery in it. */
function contractQuote(o: Organisation, lines: QuoteRequest["lines"], pincode?: string): Quote {
  if (pincode && /^(99|74)/.test(pincode)) fail(422, "not_deliverable", "The shop does not deliver to this pincode.");
  return quote({ lines }, o, Boolean(pincode));
}
on("POST", "/trade/quote", (c) => { const { organisation: o } = buying(c), b = c.body as unknown as QuoteRequest; if (b.coupon != null) fail(422, "invalid_body", "The body does not fit this request: `coupon` must be null for trade orders."); return contractQuote(o, b.lines, b.pincode); }, false);
/** Sessions that met the name "Price Rise" already: it raises a contract price once. */
const risen = new Set<string>();
on("POST", "/trade/orders", (c) => {
  const { organisation: o, member: m } = buying(c), shipping = c.body["shipping"] as Address, again = checkoutAgain(c); if (again) return again;
  placed(shipping);
  if (shipping.name === "Price Rise" && !risen.has(c.sid)) { risen.add(c.sid); const first = (c.body["lines"] as QuoteRequest["lines"])[0]; for (const t of db.contract[first?.variant_id ?? ""] ?? []) t.unit = paise(t.unit.amount + 1000); }
  // The next order offers this address again, and must not meet the same surprise.
  else if (shipping.name === "Price Rise") shipping.name = "Stores";
  const q = contractQuote(o, c.body["lines"] as QuoteRequest["lines"], shipping.pincode), goods = q.subtotal.amount - Math.abs(q.discount.amount);
  if (q.total.amount > (c.body["expected_total"] as Money).amount) throw new Refuse(409, "price_changed", "The total has changed. Show the buyer the new one, and then order again.", { quote: q });
  if (o.minimum_order && goods < o.minimum_order.amount) fail(422, "below_minimum", "This cannot be done: the goods cost less than the contract's minimum order.");
  const method = c.body["payment_method"] as "credit", over = m.order_limit !== null && q.total.amount > m.order_limit.amount;
  if (method === "credit" && o.credit_used.amount + q.total.amount > o.credit_limit.amount) fail(409, "credit_exceeded", "This cannot be done: the order is above the credit that is left.");
  const x = place(q, { email: m.email, shipping, billing: { ...shipping, name: o.name }, gstin: o.gstin, method, po: text(c.body["po_number"]) || null, org: o, approval: over, actor: m.name });
  if (method === "credit" && !over) o.credit_used = paise(o.credit_used.amount + q.total.amount);
  const token = issue(x);
  if (shipping.name === "No Gateway" && x.state === "payment_pending") { silent.set(c.sid + c.key, { order: x, token, left: 4 }); return checkoutAgain(c); }
  return new Reply(201, { order: { ...x, token }, next: nextStep(x, token) });
});
const orgOrders = (c: Ctx) => { const id = org(c).organisation.id; return db.orders.filter((o) => o.organisation?.id === id); };
on("GET", "/trade/orders", (c) => page(c, orgOrders(c), 20));
const orgOrder = (c: Ctx) => orgOrders(c).find((o) => o.id === c.p[0]) ?? fail(404, "not_found", "No such order.");
on("GET", "/trade/orders/:id", orgOrder);
on("POST", "/trade/orders/:id/pay", (c) => { const o = orgOrder(c); return { next: o.state === "awaiting_approval" || o.state === "payment_pending" ? nextStep(o, issue(o)) : { type: "done" } }; }, false);
on("POST", "/trade/orders/:id/repeat", (c) => { buying(c); const changes: string[] = []; const lines = orgOrder(c).lines.flatMap((l) => { const stock = find(l.variant_id)?.price.stock ?? 0; if (!stock) { changes.push(`${l.title} is out of stock, so it was left out.`); return []; } if (stock < l.quantity) { changes.push(`${l.title}: only ${stock} left, so the quantity is lower.`); return [{ variant_id: l.variant_id, quantity: stock }]; } return [{ variant_id: l.variant_id, quantity: l.quantity }]; }); return { lines, changes }; });
const approver = (role: Member["role"]) => { if (role === "buyer") fail(403, "role", "This cannot be done: only an approver or an admin may do this."); };
on("GET", "/trade/approvals", (c) => { approver(org(c).member.role); return page(c, orgOrders(c).filter((o) => o.state === "awaiting_approval")); });
on("POST", "/trade/approvals/:id", (c) => {
  const o = orgOrder(c), { organisation: of, member } = buying(c), yes = c.body["decision"] === "approve", why = text(c.body["note"], 1000).trim(); approver(member.role);
  if (o.email === member.email) fail(403, "own_order", "This cannot be done: nobody can approve their own order.");
  if (!yes && !why) fail(422, "invalid_body", "The body does not fit this request: `note` must have 1 to 1,000 characters.");
  if (o.state !== "awaiting_approval") fail(409, "order_state", "This cannot be done: somebody has already decided.");
  if (yes && member.order_limit && o.total.amount > member.order_limit.amount) fail(403, "over_limit", "This cannot be done: the order is above what this person may approve.");
  if (yes && o.payment_method === "credit") { if (of.credit_used.amount + o.total.amount > of.credit_limit.amount) fail(409, "credit_exceeded", "This cannot be done: the order is above the credit that is left."); of.credit_used = paise(of.credit_used.amount + o.total.amount); }
  o.state = !yes ? "cancelled" : o.payment_method === "credit" ? "paid" : "payment_pending"; if (!yes) { o.payment_state = "none"; for (const l of o.lines) { const x = find(l.variant_id); if (x) x.price.stock += l.quantity; } }
  o.events.push({ at: now(), text: yes ? "Approved" : `Not approved: ${why}`, actor: member.name }); return o;
});
on("GET", "/trade/statement", (c) => { days(c); const { organisation: o } = org(c); let balance = 9_200_000; const entries = [["Order LK-20391", 4_860_000, 0], ["Payment by bank transfer, UTR 000142", 0, 6_000_000], ["Order LK-20404", 7_340_000, 0], ["Order LK-20410", 3_240_000, 0]].map(([t, d, k], i) => { balance += Number(d) - Number(k); return { at: db.ago(26 - i * 6), text: String(t), debit: d ? paise(Number(d)) : null, credit: k ? paise(Number(k)) : null, balance: paise(balance) }; }); return { opening: paise(9_200_000), entries, closing: o.credit_used, due: [{ date: db.dayOf(db.ahead(5)), amount: paise(8_060_000) }, { date: db.dayOf(db.ahead(19)), amount: paise(10_580_000) }] }; });
on("GET", "/trade/members", (c) => db.members[admin(c).id] ?? []);
on("POST", "/trade/members", (c) => addMember(admin(c).id, c.body));
on("PUT", "/trade/members/:id", (c) => {
  const list = db.members[admin(c).id] ?? [], m = list.find((x) => x.id === c.p[0]) ?? fail(404, "not_found", "No such person."), order_limit = limitOf(c.body), role = c.body["role"] as Member["role"];
  if (text(c.body["email"]).toLowerCase() !== m.email) fail(422, "invalid_body", "The body does not fit this request: `email` cannot change. Remove this person and add the new address.");
  if (role !== "admin") keepAnAdmin(list, m.id); return Object.assign(m, { name: text(c.body["name"]), role, order_limit });
});
on("DELETE", "/trade/members/:id", (c) => dropMember(admin(c).id, c.p[0] ?? ""));
on("GET", "/trade/supply/orders", (c) => { supplier(c); return page(c, db.supply); });
on("POST", "/trade/supply/orders/:id/dispatch", (c) => { supplier(c); const s = db.supply.find((x) => x.id === c.p[0]) ?? fail(404, "not_found", "No such order."); if (s.state === "dispatched") fail(409, "order_state", "This cannot be done: your part of it was sent already."); s.state = "dispatched"; return s; });

// ---- console
const operators = new Set<string>(), signedInAt = new Map<string, number>(), OPERATOR = { id: db.uid("operator"), email: "operator@example.test" };
const recent = (c: Ctx) => { if ((signedInAt.get(c.sid) ?? 0) < Date.now()) fail(403, "fresh_sign_in_required", "Sign in again to do this."); };
const trail: TrailLine[] = db.tenants.map((t, i) => ({ id: db.tenants.length - i, at: t.created_at, operator_id: i % 2 ? OPERATOR.id : null, action: "tenant.created", tenant_id: t.id, detail: { slug: t.slug, plan: t.plan } }));
const note = (action: string, tenant_id: string | null, detail: object) => { trail.unshift({ id: trail.length + 1, at: now(), operator_id: OPERATOR.id, action, tenant_id, detail }); };
const op = (method: string, path: string, run: Handler) => on(method, `/console${path}`, (c) => { if (!operators.has(c.sid)) fail(401, "unauthorized", "Sign in first."); return run(c); });
on("POST", "/console/session", (c) => { if (c.body["email"] !== "operator@example.test" || c.body["password"] !== PASSWORD || c.body["code"] !== CODE) fail(401, "wrong_credentials", "The email, the password or the code is not right."); signedInAt.set(c.sid, Date.now() + (operators.has(c.sid) ? 600_000 : FRESH)); operators.add(c.sid); return OPERATOR; }, false);
op("GET", "/session", () => OPERATOR);
on("POST", "/console/invites/:token", (c) => { if (c.p[0] !== "demo") fail(404, "not_found", "This invitation has ended."); strong(c.body["password"]); return { secret: "JBSWY3DPEHPK3PXP", uri: "otpauth://totp/Lynerrum:operator@example.test?secret=JBSWY3DPEHPK3PXP&issuer=Lynerrum" }; }, false);
on("POST", "/console/invites/:token/confirm", (c) => { if (c.p[0] !== "demo") fail(404, "not_found", "This invitation has ended."); if (c.body["code"] !== CODE) fail(422, "wrong_code", "That code is not right. Check the clock on your phone."); operators.add(c.sid); signedInAt.set(c.sid, Date.now() + FRESH); return new Reply(204); }, false);
op("GET", "/trail", (c) => page(c, trail.filter((l) => !c.q.get("tenant_id") || l.tenant_id === c.q.get("tenant_id")), 25));
on("DELETE", "/console/session", (c) => { operators.delete(c.sid); return new Reply(204); });
op("GET", "/tenants", (c) => page(c, db.tenants.filter((t) => has(`${t.name} ${t.slug} ${t.domains.join(" ")}`, c.q.get("q")))));
const tenantOf = (c: Ctx) => db.tenants.find((t) => t.id === c.p[0]) ?? fail(404, "not_found", "No such tenant.");
op("GET", "/tenants/:id", tenantOf);
op("POST", "/tenants", (c) => { const slug = text(c.body["slug"]); if (db.tenants.some((t) => t.slug === slug)) fail(409, "slug_taken", "Another tenant uses this short name."); const t: Tenant = { id: randomUUID(), slug, name: text(c.body["name"]), plan: text(c.body["plan"]), cell: "in-west-1", state: "active", domains: [text(c.body["host"])], created_at: now(), usage: { orders_30_days: 0, products: 0, staff: 1, storage_bytes: 0, api_requests_today: 0 }, delete_after: null, pending_domains: [] }; db.tenants.unshift(t); note("tenant.created", t.id, { slug, plan: t.plan }); return new Reply(201, { tenant: t, invite_url: `https://${t.domains[0]}/desk/invite/demo` }); });
op("PUT", "/tenants/:id", (c) => { recent(c); const t = tenantOf(c), before = t.state; Object.assign(t, c.body); t.delete_after = t.state === "closing" ? t.delete_after ?? db.ahead(30) : null; note(before === t.state ? "tenant.changed" : before === "closing" ? "tenant.kept" : t.state === "active" ? "tenant.activated" : t.state === "closing" ? "tenant.closed" : "tenant.suspended", t.id, { plan: t.plan }); return t; });
/** The record "arrives" between the first and the second time somebody asks. */
op("POST", "/tenants/:id/domains", (c) => { const t = tenantOf(c), host = text(c.body["host"]), waits = t.pending_domains ?? [], verified = waits.includes(host); if (verified) { t.domains.push(host); t.pending_domains = waits.filter((h) => h !== host); note("domain.added", t.id, { host }); } else t.pending_domains = [...waits, host]; return { host, verified, txt_name: `_lynerrum.${host}`, txt_value: `lynerrum-verify=${t.id.replaceAll("-", "")}` }; });
op("DELETE", "/tenants/:id/domains/:host", (c) => { recent(c); const t = tenantOf(c); t.domains = t.domains.filter((d) => d !== c.p[1]); return new Reply(204); });
op("GET", "/plans", () => db.plans);
op("PUT", "/plans/:code", (c) => { recent(c); const p = Object.assign(db.plans.find((x) => x.code === c.p[0]) ?? fail(404, "not_found", "No such plan."), c.body as unknown as Plan); note("plan.saved", null, { code: p.code }); return p; });
op("GET", "/health", () => ({ database_ms: 3, worker_seen_at: db.ago(0, 0), worker_round_ms: 420, queue_depth: 14, queues: { events: 11, webhooks: 2, mails: 1 }, failed_jobs: 1, tenants: [{ tenant_id: db.tenants[3]?.id ?? "", errors: 4, failed_jobs: 1 }], version: "0.1.0 (mock)" }));
on("POST", "/console/signup", () => new Reply(202, {}));
on("GET", "/media/:file", (c) => {
  const file = decodeURIComponent(c.p[0] ?? ""), up = uploads.get(file), m = db.media.get(file);
  if (up) { c.res.writeHead(200, { "Content-Type": up.type }).end(up.data); return undefined; }
  if (!m) return fail(404, "not_found", "No such picture.");
  c.res.writeHead(200, { "Content-Type": "image/svg+xml", "Cache-Control": "public, max-age=600" }).end(draw(m.shape, m.a, m.b, m.ground, m.view)); return undefined;
});

const answers = new Map<string, { print: string; status: number; body: unknown }>();
export function mock(req: IncomingMessage, res: ServerResponse): void {
  const chunks: Buffer[] = [];
  req.on("data", (d: Buffer) => chunks.push(d));
  req.on("end", () => { void answer(req, res, Buffer.concat(chunks)); });
}
async function answer(req: IncomingMessage, res: ServerResponse, raw: Buffer): Promise<void> {
  const url = new URL(req.url ?? "/", "http://mock.test"), method = req.method ?? "GET";
  let sid = /(?:^|;\s*)ly_mock=([\w-]+)/.exec(req.headers.cookie ?? "")?.[1] ?? "";
  // A frame on another site keeps only a partitioned cookie. Browsers accept `Secure` on localhost.
  const panel = /\/panel\//.test(url.pathname + String(req.headers.referer ?? ""));
  if (!sid) { sid = randomUUID(); res.setHeader("Set-Cookie", `ly_mock=${sid}; Path=/; HttpOnly; ${panel ? "SameSite=None; Secure; Partitioned" : "SameSite=Lax"}`); }
  const send = (status: number, body: unknown, type = "application/json") => { if (res.headersSent) return; res.setHeader("Cache-Control", "no-store"); res.writeHead(status, { "Content-Type": type }); res.end(body === undefined || status === 204 ? undefined : typeof body === "string" ? body : JSON.stringify(body)); };
  const slow = Number(process.env["MOCK_DELAY"] ?? 0); if (slow && !url.pathname.startsWith("/media")) await new Promise((r) => setTimeout(r, slow));
  try {
    const route = routes.find((r) => r.method === method && r.path.test(url.pathname));
    if (!route) return void fail(404, "not_found", "There is nothing at this address.");
    const key = String(req.headers["idempotency-key"] ?? "");
    if (route.keyed && !/^[!-~]{8,128}$/.test(key)) fail(400, "idempotency_key_required", "Send an Idempotency-Key header.");
    const print = createHash("sha256").update(method + url.pathname + url.search).update(raw).digest("hex"), old = route.keyed ? answers.get(sid + key) : undefined;
    if (old) { if (old.print !== print) fail(409, "idempotency_mismatch", "This key was used for another request."); return send(old.status, old.body); }
    const json = (req.headers["content-type"] ?? "").includes("json");
    let body: Record<string, unknown> = {};
    if (json && raw.length) try { body = JSON.parse(raw.toString()) as Record<string, unknown>; } catch { fail(400, "invalid_json", "The body is not valid JSON."); }
    const out = route.run({ q: url.searchParams, p: (route.path.exec(url.pathname) ?? []).slice(1).map(decodeURIComponent), body, raw, sid, res, key });
    if (out === undefined) return;
    const reply = out instanceof Reply ? out : new Reply(200, out);
    if (route.keyed) answers.set(sid + key, { print, status: reply.status, body: structuredClone(reply.body) });
    send(reply.status, reply.body, reply.type);
  } catch (error) {
    const known = error instanceof Refuse ? error : null;
    if (!known) console.error(error);
    const problem: Problem = { title: known ? "Refused" : "Failed", status: known?.status ?? 500, code: known?.code ?? "internal", detail: known?.detail ?? "The mock failed.", request_id: randomUUID(), ...known?.more };
    send(problem.status, problem, "application/problem+json");
  }
}
