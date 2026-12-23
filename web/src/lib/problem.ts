// SPDX-License-Identifier: AGPL-3.0-only
// What happened, then what to do. The server's own sentence is used when it is written for people.
import { NetworkError, ProblemError } from "@lynerrum/client";

const TEXT: Record<string, string> = {
  busy: "Many people are ordering right now. Nothing was changed. Try again in a moment.",
  timeout: "This took too long. Try again. It will not happen twice.",
  internal: "The server failed. Try again, and contact support if it continues.",
  not_ready: "The shop is starting up. Try again in a minute.",
  idempotency_mismatch: "This was already sent with other details. Reload the page and check before you repeat it.",
  body_too_large: "That is too large to send. Send less at a time.",
  forbidden: "Your account is not allowed to do this. Ask the owner for permission.",
  unauthorized: "You are signed out. Sign in and try again.",
  too_many_requests: "Too many tries. Wait a minute, then try again.",
  weak_password: "This password is too easy to guess. Use a longer sentence that only you would write.",
  last_manager: "Nobody else can manage staff. Give another person that permission first.",
  fresh_sign_in_required: "Your sign-in is too old for this. Type your password again.",
  plan_limit: "Your plan has reached its limit for this. Ask for a larger plan, or remove something first.",
  not_in_plan: "Your plan does not include this. Ask for a larger plan to use it.",
  key_required: "Only a program with an API key can do this. Make a key under API keys, and use it there.",
  address_not_proven: "We do not know yet that this email address is yours. Sign in with a code sent to it, then apply again.",
  setup_over: "This shop was made before, so nothing was changed. Find it under Shops. If its owner has no invitation, make one from the command line.",
  gateway_unavailable: "Your order is placed, but the payment service does not answer. Try to pay again. It does not order twice.",
  no_invoice: "The invoice is made when the order is paid or accepted.",
  not_delivered: "You can write about this product once it has arrived.",
  already_reviewed: "You have written about this product already. See it in your account.",
  host_token: "This sign-in ran out. Try once more, or reload the page.",
  invalid_query: "The days or filters on this page do not work. Choose at most 366 days, or clear the filters.",
  price_changed: "The total has changed. Check the new one, then send the order again.",
  not_deliverable: "The shop does not deliver to this pincode. Use another address, or write to the shop.",
  no_organisation: "This email does not belong to a trade account. Apply for one, or ask your admin to add you.",
  organisation_not_active: "This trade account is not open for orders now. Write to the shop to open it.",
  not_a_buyer: "This account supplies the shop and cannot order from it. Ask the shop to let it buy as well.",
  not_a_supplier: "This account does not supply the shop. Ask the shop to add you as a supplier.",
  role: "Your role on this account does not allow this. Ask an admin of your business to do it, or to change your role.",
  own_order: "You placed this order, so somebody else has to decide. Ask another approver or an admin.",
  over_limit: "This order is above your own limit. Ask an admin to approve it.",
  last_admin: "Nobody else could manage this account any more. Make another person an admin first.",
  already_member: "This person already belongs to a trade account. Reload the page to see it.",
  cannot_add: "This person cannot be added. Check the email, or use another address.",
  too_many_members: "This account has 200 people, which is the most. Remove somebody who no longer orders, then try again.",
  money_owed: "This business still owes the shop money. Settle that first, then try again.",
  below_minimum: "This order is below the smallest one in the contract. Add more products, then send it again.",
  credit_exceeded: "This order is more than the credit that is left. Pay for it now, order less, or pay an invoice first.",
  reference_used: "A payment with this reference is recorded already. Look for it under Payments before you record it again.",
  already_reversed: "This payment was taken back already. Reload the page to see it.",
  order_payment: "This money paid one order. Open that order and refund it instead.",
  refund_too_large: "This is more than what is left to refund. A refund on its way counts too. Wait until it is done, then look at the order again.",
  not_paid: "Nobody has paid this order yet, so there is no money to return. Record the payment first.",
  supplied_by_another: "Another supplier already sends one of these products. Take it off that supplier's list first.",
  wrong_code: "That code is not right, or it is too old. Look at the newest one and type it again.",
  google_sign_in: "This sign-in with Google ran out, or it began in another browser. Start it again.",
  google_not_accepted: "This Google account cannot sign in here. Use your email and password.",
  google_unavailable: "Google does not answer. Try again in a moment, or sign in another way.",
  rate_limited: "Too many tries. Wait a minute, then try again.",
};
const PLACE = "The state and the pincode do not belong together. Correct one of them.";
export function explain(error: unknown): string {
  if (error instanceof ProblemError) return TEXT[error.code] ?? (error.status === 422 && error.problem.detail.includes("`state_code`") ? PLACE : error.problem.detail);
  if (error instanceof NetworkError) return "No connection. Check your network, then try again. It will not happen twice.";
  return "This page failed. Reload it, and contact support if it continues.";
}
export const isStatus = (error: unknown, status: number): boolean => error instanceof ProblemError && error.status === status;
export const hasCode = (error: unknown, code: string): boolean => error instanceof ProblemError && error.code === code;
export const reference = (error: unknown): string => (error instanceof ProblemError && error.status >= 500 ? error.requestId : "");
