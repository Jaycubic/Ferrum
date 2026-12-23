// SPDX-License-Identifier: AGPL-3.0-only
import { ProblemError } from "@lynerrum/client";
import * as shop from "@lynerrum/client/shop";
import { afterEach, expect, test, vi } from "vitest";
import { api, keyOf, queries } from "../src/lib/api";
import { enterFromHost } from "../src/lib/host-session";

const me = (id: string) => ({ id, email: `${id}@example.test`, name: "", phone: null, organisation: null, marketing_consent: false });
const refuse = (status: number, code: string) => new ProblemError({ title: "", status, code, detail: "", request_id: "" });
const send = vi.spyOn(api, "send");
afterEach(() => { send.mockReset(); queries.clear(); });

test("another person never sees what the one before them loaded", async () => {
  send.mockResolvedValueOnce(me("a")); expect(await enterFromHost("one")).toBe(true);
  queries.setQueryData(["/trade/orders", {}], ["a's order"]);
  send.mockResolvedValueOnce(me("a")); await enterFromHost("two");
  expect(queries.getQueryData(["/trade/orders", {}])).toBeDefined();
  send.mockResolvedValueOnce(me("b")); await enterFromHost("three");
  expect(queries.getQueryData(["/trade/orders", {}])).toBeUndefined();
  expect(queries.getQueryData(keyOf(shop.me()))).toMatchObject({ id: "b" });
});
test("a used token asks the host for another, but does not end a session that works", async () => {
  send.mockRejectedValueOnce(refuse(401, "host_token")); expect(await enterFromHost("old")).toBe(false);
  queries.setQueryData(keyOf(shop.me()), me("a"));
  send.mockRejectedValueOnce(refuse(401, "host_token")); expect(await enterFromHost("old")).toBe(true);
  expect(queries.getQueryData(keyOf(shop.me()))).toMatchObject({ id: "a" });
});
test("an address with an account waits for a code", async () => {
  send.mockRejectedValueOnce(refuse(409, "code_required")); expect(await enterFromHost("known")).toBe(true);
  expect(queries.getQueryData(keyOf(shop.me()))).toBeUndefined();
});
