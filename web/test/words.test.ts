// SPDX-License-Identifier: AGPL-3.0-only
import { ProblemError } from "@lynerrum/client";
import { expect, test } from "vitest";
import { ago, date, dayStart, moment, rangeProblem, shortDate, weekday } from "../src/lib/dates";
import { isGstin, isPhone, isPincode, misplaced, stateFits, STATES } from "../src/lib/india";
import { legalMissing, legalProblems } from "../src/lib/legal";
import { explain, reference } from "../src/lib/problem";
import { refundOnItsWay, returnLabel } from "../src/lib/refunds";
import { safeUrl } from "../src/store/pay";
import { taxOf } from "../src/trade/session";
import { textBlocks } from "../src/desk/shop";

test("dates read the same everywhere", () => {
  expect(date("2026-12-22")).toBe("22\u00a0Dec\u00a02026");
  expect(date("2026-09-01")).toBe("1\u00a0Sep\u00a02026");
  expect(shortDate("2026-09-01")).toBe("1\u00a0Sep");
  expect(weekday("2026-12-22")).toBe("Tuesday 22 December");
  const now = new Date(2026, 11, 22, 15, 0);
  expect(moment(new Date(2026, 11, 22, 9, 5).toISOString(), now)).toBe("Today, 09:05");
  expect(moment(new Date(2026, 11, 21, 23, 59).toISOString(), now)).toBe("Yesterday, 23:59");
  expect(ago(new Date(now.getTime() - 60_000).toISOString(), now.getTime())).toBe("1 minute ago");
});
test("a GSTIN needs its check character", () => {
  expect(isGstin("27AAPFU0939F1ZV")).toBe(true);
  expect(isGstin("27AAPFU0939F1ZW")).toBe(false);
  expect(isGstin("99AAPFU0939F1ZV")).toBe(false);
});
test("pincodes and phones", () => {
  expect([isPincode("400001"), isPincode("040001"), isPincode("40001")]).toEqual([true, false, false]);
  expect([isPhone("98765 43210"), isPhone("+91 9876543210"), isPhone("12345")]).toEqual([true, true, false]);
});
test("errors say what to do, and only server faults show a reference", () => {
  const e = (status: number, code: string) => new ProblemError({ title: "", status, code, detail: "Only 3 left.", request_id: "abc" });
  expect(explain(e(409, "out_of_stock"))).toBe("Only 3 left.");
  expect(explain(e(503, "busy"))).toContain("Try again");
  expect(explain(new Error("x is undefined"))).not.toContain("undefined");
  expect([reference(e(500, "internal")), reference(e(409, "x"))]).toEqual(["abc", ""]);
});
test("a payment page opens only on this shop or on https", () => {
  const base = "http://localhost:7411/checkout";
  expect(safeUrl("/pay/test/1", base)).toBe("http://localhost:7411/pay/test/1");
  expect(safeUrl("https://pay.example.test/x", base)).toBe("https://pay.example.test/x");
  expect(safeUrl("javascript:alert(1)", base)).toBeNull();
  expect(safeUrl("http://evil.example.test/", base)).toBeNull();
});
test("shop text becomes blocks", () => {
  expect(textBlocks("# Hi\nOne\n- a\n- b")).toEqual([{ type: "heading", text: "Hi" }, { type: "paragraph", text: "One" }, { type: "list", items: ["a", "b"] }]);
});
test("a range has at most 366 days, both ends counted", () => {
  expect(rangeProblem("2026-01-01", "2026-01-01")).toBeUndefined();
  expect(rangeProblem("2024-01-01", "2024-12-31")).toBeUndefined();
  expect(rangeProblem("2025-01-01", "2026-01-01")).toBeUndefined();
  expect(rangeProblem("2025-01-01", "2026-01-02")).toContain("366");
  expect(rangeProblem("2026-01-02", "2026-01-01")).toContain("after");
});
test("every refusal of a trade account says what to do, in our own words", () => {
  const codes = ["organisation_not_active", "no_organisation", "not_a_buyer", "not_a_supplier", "role", "own_order", "over_limit", "last_admin", "already_member", "cannot_add", "too_many_members", "money_owed", "below_minimum", "credit_exceeded", "reference_used", "already_reversed", "order_payment", "supplied_by_another", "invalid_query", "price_changed", "not_deliverable"];
  for (const code of codes) {
    const said = explain(new ProblemError({ title: "", status: 409, code, detail: "RAW `detail`", request_id: "" }));
    expect(said, code).not.toContain("RAW");
    expect(said.split(". ").length, `${code} needs a next step`).toBeGreaterThan(1);
  }
});
test("a price sheet says whether GST is in its prices", () => {
  const [yes, no] = [{ tax_inclusive: true }, { tax_inclusive: false }];
  expect([taxOf([yes, yes]), taxOf([no]), taxOf([yes, no]), taxOf([])]).toEqual(["in", "out", "mixed", "out"]);
});
test("a day becomes the moment it begins, and nonsense becomes nothing", () => {
  expect(dayStart("2026-12-22")).toBe(new Date(2026, 11, 22).toISOString());
  expect(dayStart("2026-12-31", 1)).toBe(new Date(2027, 0, 1).toISOString());
  expect([dayStart(""), dayStart("soon")]).toEqual(["", ""]);
});
test("a refund is on its way until the server says it is done", () => {
  const at = "2026-12-22T09:00:00Z", said = (...texts: string[]) => texts.map((text) => ({ at, text, actor: "" }));
  const order = (payment_state: "paid" | "partly_refunded" | "refunded" | "none", ...texts: string[]) => ({ payment_state, state: "completed" as const, returns: [], events: said("Order placed", ...texts) });
  expect(refundOnItsWay(order("paid"))).toBeNull();
  expect(refundOnItsWay(order("paid", "Refund on its way: Dented lid"))).toEqual({ of: "refund", state: "sent" });
  expect(refundOnItsWay(order("partly_refunded", "Refund on its way: Dented lid", "Refund done"))).toBeNull();
  expect(refundOnItsWay(order("paid", "Refund on its way: Dented lid", "The gateway refused the refund"))).toEqual({ of: "refund", state: "failed" });
  expect(refundOnItsWay(order("paid", "Order cancelled: No stock"))).toEqual({ of: "cancel", state: "sent" });
  expect([refundOnItsWay(order("none", "Order cancelled")), refundOnItsWay(order("refunded", "Refund done", "Order cancelled"))]).toEqual([null, null]);
});
test("a return says refunded only when the money has left", () => {
  const at = "2026-12-22T09:00:00Z", back = (id: string, state: "received" | "refunded") => ({ id, state, reason: "", lines: [], refund: state === "refunded" ? { amount: 100, currency: "INR" } : null, created_at: at });
  const order = (state: "received" | "refunded", ...texts: string[]) => ({ payment_state: "partly_refunded" as const, state: "completed" as const, returns: [back("a", "refunded"), back("b", state)], events: texts.map((text) => ({ at, text, actor: "" })) });
  const words = (o: ReturnType<typeof order>) => o.returns.map((r) => returnLabel(r, o, refundOnItsWay(o))[1]);
  expect(words(order("refunded", "Return closed", "Refund done", "Return closed"))).toEqual(["Refunded", "Refund on its way"]);
  expect(words(order("refunded", "Return closed", "Refund done", "Return closed", "Refund done"))).toEqual(["Refunded", "Refunded"]);
});
test("a new shop has no legal details, and the page names each one", () => {
  const empty = { business_name: "", address: "", gstin: null, support_email: "", support_phone: "", grievance_officer: "" };
  expect(Object.keys(legalProblems(empty))).toEqual(["business_name", "address", "support_email", "support_phone", "grievance_officer"]);
  expect(legalMissing({ business_name: "Example Pans", address: "1 Example Road, Pune", gstin: null, support_email: "help@pans.example.test", support_phone: "020 5550 0142", grievance_officer: "Grievance desk" })).toBe(false);
});
test("a state fits its own pincodes, and an unknown pincode proves nothing", () => {
  expect([stateFits("27", "411001"), stateFits("29", "411001"), stateFits("36", "500034"), stateFits("37", "500034"), stateFits("34", "673310")]).toEqual([true, false, true, true, true]);
  expect(STATES.every(([code]) => stateFits(code, "990001"))).toBe(true);
  expect(misplaced("29", "411001")).toBe("411001 is not in Karnataka. Correct the pincode or the state.");
  expect([misplaced("", "411001"), misplaced("29", "41"), misplaced("27", "411001")]).toEqual([false, false, false]);
});
