// SPDX-License-Identifier: Apache-2.0
// Wholesale buyers and suppliers: a customer session that belongs to an organisation.
import { at, del, get, post, put, unkeyed } from "./client.ts";
import type { List } from "./client.ts";
import type { Address, CheckoutResult, Id, Member, Money, NextStep, Order, Organisation, Page, Quote, QuoteRequest, SupplyOrder, TradeRow } from "./contract.ts";

export interface TradeMe { organisation: Organisation; member: Member }
export interface PastedLines { lines: { sku: string; quantity: number; variant_id: Id }[]; unknown: string[] }
export interface TradeOrder {
  lines: QuoteRequest["lines"]; shipping: Address; po_number: string | null;
  payment_method: "credit" | "test" | "razorpay"; expected_total: Money;
}
export interface Statement {
  opening: Money; closing: Money;
  entries: { at: string; text: string; debit: Money | null; credit: Money | null; balance: Money }[];
  due: { date: string; amount: Money }[];
}
/** `order_limit` must be null for an admin. A change must repeat the email as it is. */
export interface MemberInput { email: string; name: string; role: Member["role"]; order_limit: Money | null }

export const apply = (body: { name: string; gstin: string | null; kind: Organisation["kind"]; phone: string }) => post<Organisation>("/trade/apply", body);
export const me = () => get<TradeMe>("/trade/me");
export const catalog = (q?: string, after?: string) => get<Page<TradeRow>>("/trade/catalog", { q, after, limit: 100 });
export const lines = (text: string) => unkeyed(post<PastedLines>("/trade/lines", { text }));
/** Contract prices take no coupon. With a pincode the total has delivery in it. */
export const quote = (body: Omit<QuoteRequest, "coupon">) => unkeyed(post<Quote>("/trade/quote", body));
export const placeOrder = (body: TradeOrder) => post<CheckoutResult>("/trade/orders", body);
export const orders = (after?: string) => get<Page<Order>>("/trade/orders", { after });
export const order = (id: Id) => get<Order>(at("trade", "orders", id));
/** How to pay an order that has been approved. */
export const pay = (id: Id) => unkeyed(post<{ next: NextStep }>(at("trade", "orders", id, "pay")));
export const repeat = (id: Id) => post<{ lines: { variant_id: Id; quantity: number }[]; changes: string[] }>(at("trade", "orders", id, "repeat"));
export const approvals = () => get<Page<Order>>("/trade/approvals");
export const decide = (order: Id, body: { decision: "approve" | "reject"; note: string }) => post<Order>(at("trade", "approvals", order), body);
export const statement = (from: string, to: string) => get<Statement>("/trade/statement", { from, to });
export const members = () => get<List<Member>>("/trade/members");
export const addMember = (body: MemberInput) => post<Member>("/trade/members", body);
export const saveMember = (id: Id, body: MemberInput) => put<Member>(at("trade", "members", id), body);
export const removeMember = (id: Id) => del(at("trade", "members", id));
export const supplyOrders = (after?: string) => get<Page<SupplyOrder>>("/trade/supply/orders", { after });
export const dispatchSupply = (id: Id, body: { carrier: string; tracking: string | null }) => post<SupplyOrder>(at("trade", "supply", "orders", id, "dispatch"), body);
