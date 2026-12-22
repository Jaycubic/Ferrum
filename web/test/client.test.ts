// SPDX-License-Identifier: AGPL-3.0-only
import { Lynerrum, itemsOf, NetworkError, pages, ProblemError, type Call } from "@lynerrum/client";
import { get, post, unkeyed, urlOf } from "../../clients/ts/src/client";
import { expect, test } from "vitest";

type Step = Response | Error | (() => Response);
const json = (body: unknown, status = 200, headers: Record<string, string> = {}) => new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json", ...headers } });
const problem = (status: number, code: string, headers = {}) => json({ type: "about:blank", title: "No", status, code, detail: "Why.", request_id: "r1" }, status, headers);
function setup(...steps: Step[]) {
  const sent: { url: string; headers: Record<string, string>; init: RequestInit }[] = [], slept: number[] = [];
  let n = 0;
  const lynerrum = new Lynerrum({
    fetch: (url, init) => {
      sent.push({ url: String(url), headers: init?.headers as Record<string, string>, init: init ?? {} });
      const step = steps.shift();
      if (!step) throw new Error("too many requests");
      return step instanceof Error ? Promise.reject(step) : Promise.resolve(typeof step === "function" ? step() : step);
    },
    sleep: (ms) => { slept.push(ms); return Promise.resolve(); }, newKey: () => `key-${++n}`,
  });
  return { lynerrum, sent, slept, keys: () => sent.map((s) => s.headers["Idempotency-Key"]) };
}
const pay = (amount: number): Call<{ ok: boolean }> => post("/pay", { amount });

test("a 503 is repeated with the same key, after the time the server asks for", async () => {
  const t = setup(problem(503, "busy", { "Retry-After": "2" }), problem(503, "busy"), json({ ok: true }));
  expect(await t.lynerrum.send(pay(1))).toEqual({ ok: true });
  expect(t.keys()).toEqual(["key-1", "key-1", "key-1"]);
  expect(t.slept).toEqual([2000, 500]);
});
test("waits at most ten seconds, whatever the server says", async () => {
  const t = setup(problem(503, "busy", { "Retry-After": "3600" }), json({}));
  await t.lynerrum.send(pay(1));
  expect(t.slept).toEqual([10_000]);
});
test("gives up after three repeats and keeps the server's reason", async () => {
  const t = setup(...Array.from({ length: 4 }, () => problem(503, "busy")));
  await expect(t.lynerrum.send(pay(1))).rejects.toMatchObject({ status: 503, code: "busy", requestId: "r1" });
  expect(t.sent).toHaveLength(4);
});
test("a write is never repeated by itself when the network fails; a read is", async () => {
  const write = setup(new TypeError("offline"));
  await expect(write.lynerrum.send(pay(1))).rejects.toBeInstanceOf(NetworkError);
  const read = setup(new TypeError("offline"), json({ a: 1 }));
  expect(await read.lynerrum.send(get("/x"))).toEqual({ a: 1 });
});
test("pressing again after a lost answer repeats the same action", async () => {
  const t = setup(new TypeError("offline"), json({ ok: true }), json({ ok: true })), run = t.lynerrum.action(pay);
  await expect(run(5)).rejects.toBeInstanceOf(NetworkError);
  await run(5);
  await run(5);
  // The third press comes after a success, so it is a new action.
  expect(t.keys()).toEqual(["key-1", "key-1", "key-2"]);
});
test("changed input or a clear refusal starts a new action", async () => {
  const t = setup(new TypeError("offline"), problem(409, "price_changed"), json({ ok: true })), run = t.lynerrum.action(pay);
  await expect(run(5)).rejects.toThrow();
  await expect(run(6)).rejects.toBeInstanceOf(ProblemError);
  await run(6);
  expect(t.keys()).toEqual(["key-1", "key-2", "key-3"]);
});
test("reads and unkeyed writes carry no key", async () => {
  const t = setup(json({}), json({}));
  await t.lynerrum.send(get("/x")); await t.lynerrum.send(unkeyed(post("/quote", {})));
  expect(t.keys()).toEqual([undefined, undefined]);
});
test("an embed token goes in its own header", async () => {
  let headers: Record<string, string> = {};
  await new Lynerrum({ baseUrl: "https://shop.example.test", embedToken: "t", fetch: (_u, init) => { headers = init?.headers as Record<string, string>; return Promise.resolve(json({})); } }).send(get("/shop/info"));
  expect(headers["X-Lynerrum-Embed"]).toBe("t");
  expect(headers["Authorization"]).toBeUndefined();
});
test("an answer that is not a problem document still becomes a clear error", async () => {
  const t = setup(new Response("<html>bad gateway</html>", { status: 502, headers: { "Content-Type": "text/html" } }));
  await expect(t.lynerrum.send(get("/x"))).rejects.toMatchObject({ status: 502, code: "unknown" });
});
test("addresses are encoded and empty filters are left out", () => {
  expect(urlOf(get("/shop/products", { q: "a&b", min: undefined, attr: ["Size:M", "Size:L"], in_stock: false }))).toBe("/shop/products?q=a%26b&attr=Size%3AM&attr=Size%3AL&in_stock=false");
});
test("walks every page, and lists may arrive whole", async () => {
  const t = setup(json({ items: [1, 2], next: "c" }), json({ items: [3], next: null })), all: number[] = [];
  for await (const n of pages<number>(t.lynerrum, get("/list"))) all.push(n);
  expect(all).toEqual([1, 2, 3]);
  expect(t.sent[1]?.url).toBe("/list?after=c");
  expect([itemsOf([1]), itemsOf({ items: [2], next: null })]).toEqual([[1], [2]]);
});
test("a file comes as it is, and many JSON documents are not one", async () => {
  const lines = () => new Response('{"a":1}\n{"a":2}\n', { headers: { "Content-Type": "application/x-ndjson" } });
  const t = setup(lines(), lines());
  expect(await t.lynerrum.send(get<string>("/x"))).toBe('{"a":1}\n{"a":2}\n');
  const file = await t.lynerrum.send({ ...unkeyed(post<Blob>("/x")), file: true });
  expect(await file.text()).toBe('{"a":1}\n{"a":2}\n');
});
