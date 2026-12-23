// SPDX-License-Identifier: Apache-2.0
// What anyone may do in the shop at this host. A signed-in customer can do more.
import { at, del, get, post, put, unkeyed } from "./client.ts";
import type {
  Address, Cart, CheckoutRequest, CheckoutResult, DeliveryPromise, FullReview, Id, Invoice, Me, Order, Page, PaymentResult,
  Return, Review, SearchResult, ShopInfo, ShopProduct,
} from "./contract.ts";

export interface Search {
  q?: string; category?: string; brand?: string; min?: number; max?: number; in_stock?: boolean;
  /** "Name:Value" */
  attr?: string[];
  sort?: "relevance" | "price" | "-price" | "new"; limit?: number; after?: string;
}
type Lines = { variant_id: Id; quantity: number }[];
const order = (number: string, token?: string, ...rest: string[]) =>
  at("shop", "orders", number, ...rest) + (token ? `?token=${encodeURIComponent(token)}` : "");

export const info = () => get<ShopInfo>("/shop/info");
export const products = (search: Search = {}) => get<SearchResult>("/shop/products", { ...search });
export const product = (slug: string) => get<ShopProduct>(at("shop", "products", slug));
export const reviews = (slug: string, after?: string) => get<Page<Review>>(at("shop", "products", slug, "reviews"), { after });
export const addReview = (slug: string, body: { rating: number; title: string; text: string }) => post<FullReview>(at("shop", "products", slug, "reviews"), body);
export const myReviews = () => get<FullReview[]>("/shop/me/reviews");
export const delivery = (pincode: string) => get<DeliveryPromise>("/shop/delivery", { pincode });
export const quoteKey = () => get<{ algorithm: "Ed25519"; public_key: string }>("/shop/quote-key");

export const cart = () => get<Cart>("/shop/cart");
export const setLine = (variant: Id, quantity: number) => unkeyed(put<Cart>(at("shop", "cart", "lines", variant), { quantity }));
export const setCoupon = (code: string | null) => unkeyed(put<Cart>("/shop/cart/coupon", { code }));

/** With it the quote in the cart has the cost of delivery. */
export const setPincode = (pincode: string | null) => unkeyed(put<Cart>("/shop/cart/pincode", { pincode }));

export const checkout = (body: CheckoutRequest) => post<CheckoutResult>("/shop/checkout", body);
export const orderByToken = (number: string, token?: string) => get<Order>(order(number, token));
export const invoice = (number: string, token?: string) => get<Invoice>(order(number, token, "invoice"));
export const creditNotes = (number: string, token?: string) => get<Invoice[]>(order(number, token, "credit-notes"));
export const cancelOrder = (number: string, token?: string) => post<Order>(order(number, token, "cancel"));
export const returnOrder = (number: string, token: string | undefined, body: { lines: Lines; reason: string }) => post<Return>(order(number, token, "returns"), body);
export const testPayment = (payment: Id, outcome: "paid" | "failed") => unkeyed(post<PaymentResult>(at("shop", "test-payments", payment), { outcome }));
/** What Razorpay's window gave back. The server checks the signature. */
export const confirmRazorpay = (payment: Id, body: { gateway_payment_id: string; signature: string }) => unkeyed(post<PaymentResult>(at("shop", "payments", payment, "razorpay"), body));

export const sendCode = (email: string) => unkeyed(post<void>("/shop/session/code", { email }));
export const signIn = (email: string, code: string) => unkeyed(post<Me>("/shop/session", { email, code }));
/** For a panel in a host's page: the host's token, which works once, for a session in a cookie. `code` answers a 409 `code_required`. */
export const hostSession = (token: string, code?: string) => unkeyed(post<Me>("/shop/session/host", { token, ...(code ? { code } : {}) }));
/** Where to send the browser. `return_to` is a path in this shop. */
export const startGoogle = (return_to: string) => unkeyed(post<{ url: string }>("/shop/session/google/start", { return_to }));
export const signInWithGoogle = (code: string, state: string, email_code?: string) => unkeyed(post<{ customer: Me; return_to: string }>("/shop/session/google", { code, state, ...(email_code ? { email_code } : {}) }));
export const signOut = () => del("/shop/session");
export const me = () => get<Me>("/shop/me");
export const saveMe = (body: { name: string; phone: string | null; marketing_consent: boolean }) => put<Me>("/shop/me", body);
export const myOrders = (after?: string) => get<Page<Order>>("/shop/me/orders", { after });
export const addresses = () => get<(Address & { id: Id })[]>("/shop/me/addresses");
export const saveAddress = (id: Id, body: Address) => put<Address & { id: Id }>(at("shop", "me", "addresses", id), body);
export const removeAddress = (id: Id) => del(at("shop", "me", "addresses", id));
export const exportMe = () => get<unknown>("/shop/me/export");
export const eraseMe = () => del("/shop/me");
