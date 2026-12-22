// SPDX-License-Identifier: AGPL-3.0-only
// One word for each state, the same in every workspace.
import type { FullReview, Order, OrderState, Organisation, PaymentMethod, Return, ReviewReason, Tenant } from "@lynerrum/client";
import type { Tone } from "../ui/kit";

type Label = readonly [Tone, string];
export const ORDER: Record<OrderState, Label> = {
  awaiting_approval: ["wait", "Needs approval"], payment_pending: ["wait", "Waiting for payment"], paid: ["go", "To dispatch"], fulfilling: ["go", "On the way"],
  completed: ["ok", "Delivered"], expired: ["plain", "Payment ran out"], cancelled: ["plain", "Cancelled"], refunded: ["plain", "Refunded"],
};
/** The same states in a buyer's words. */
export const BUYER: Record<OrderState, Label> = { ...ORDER, paid: ["go", "Being packed"], awaiting_approval: ["wait", "Waiting for approval"] };
export const PAYMENT: Record<Order["payment_state"], Label> = { none: ["plain", "No payment"], pending: ["wait", "Not paid yet"], paid: ["ok", "Paid"], failed: ["stop", "Payment failed"], partly_refunded: ["plain", "Partly refunded"], refunded: ["plain", "Refunded"] };
export const RETURN: Record<Return["state"], Label> = { requested: ["wait", "Asked for"], approved: ["go", "Approved"], received: ["go", "Received"], refunded: ["ok", "Refund approved"], rejected: ["stop", "Refused"] };
export const REVIEW: Record<FullReview["state"], Label> = { pending: ["wait", "The shop reads it"], published: ["ok", "Published"], rejected: ["stop", "Not published"] };
export const REVIEW_REASON: Record<ReviewReason, string> = { off_topic: "It is about something else", personal_data: "It names or describes a person", abusive: "It insults or threatens", spam: "It is advertising", unlawful: "It breaks the law" };
export const ORGANISATION: Record<Organisation["state"], Label> = { pending: ["wait", "Waiting for you"], active: ["ok", "Active"], suspended: ["stop", "Suspended"] };
export const TENANT: Record<Tenant["state"], Label> = { active: ["ok", "Active"], suspended: ["stop", "Suspended"], closing: ["wait", "Closing"] };
export const METHOD: Record<PaymentMethod, string> = { test: "Test payment", razorpay: "UPI, card or net banking", cod: "Cash on delivery", credit: "Credit account" };
