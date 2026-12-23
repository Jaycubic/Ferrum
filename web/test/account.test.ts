// SPDX-License-Identifier: AGPL-3.0-only
import { expect, test } from "vitest";
import { deskPath } from "../src/desk/session";
import { innerPath } from "../src/store/account";
import { boughtBefore, notShipped } from "../src/store/mine";
import { passwordWords } from "../src/ui/kit";

const line = (variant_id: string, quantity = 1) => ({ variant_id, sku: variant_id, title: variant_id, quantity }) as never;
test("after a sign-in only pages of this website open", () => {
  for (const bad of ["//evil.test", "/\\evil.test", "https://evil.test", "", null]) expect(innerPath(bad)).toBe("/account");
  expect(innerPath("/orders/A-1")).toBe("/orders/A-1");
  for (const bad of ["/desk//evil.test", "/desk/\\evil.test", "/deskevil", "//evil.test", "/desk"]) expect(deskPath(bad)).toBe("/");
  expect(deskPath("/desk/orders")).toBe("/orders");
});
test("buy again names each product once, the latest first, and skips what never came", () => {
  const all = boughtBefore([
    { state: "completed", placed_at: "2026-01-01T00:00:00Z", lines: [line("a", 3), line("b")] },
    { state: "paid", placed_at: "2026-03-01T00:00:00Z", lines: [line("a", 2)] },
    { state: "cancelled", placed_at: "2026-04-01T00:00:00Z", lines: [line("c")] },
  ]);
  expect(all.map((x) => [x.variant_id, x.quantity])).toEqual([["a", 2], ["b", 1]]);
});
test("not yet shipped means that nothing of it has left", () => {
  expect(notShipped({ state: "paid", shipments: [] })).toBe(true);
  expect(notShipped({ state: "paid", shipments: [{} as never] })).toBe(false);
  expect(notShipped({ state: "cancelled", shipments: [] })).toBe(false);
});
test("a password hint grows with the password", () => {
  const level = (p: string) => passwordWords(p).level; expect(level("short")).toBeLessThan(level("four calm words in a row"));
});
