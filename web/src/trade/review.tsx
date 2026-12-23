// SPDX-License-Identifier: AGPL-3.0-only
// The signed price, the address and one button. The buyer sees before sending whether it needs approval.
import type { Address, CheckoutResult, ProblemError, Quote } from "@lynerrum/client";
import * as shop from "@lynerrum/client/shop";
import * as trade from "@lynerrum/client/trade";
import { useQueryClient } from "@tanstack/react-query";
import { useRef, useState } from "react";
import { Link, useNavigate } from "react-router";
import { keyOf, useGet, useList, useSend } from "../lib/api";
import { isPincode } from "../lib/india";
import { format, percent } from "../lib/money";
import { hasCode } from "../lib/problem";
import { useNext } from "../store/pay";
import { AddressFields, AddressText, blankAddress, checkAddress, toAddress } from "../ui/address";
import { Amount, Bones, Button, ButtonLink, Empty, Failure, Note, Proof, Table, TextField, ui, useForm } from "../ui/kit";
import { useFramed } from "../ui/panel";
import { Card, Page, work } from "../ui/work";
import { creditLeft, usePad, useTrade } from "./session";
import s from "./trade.module.css";

export function Review() {
  const { lines } = usePad(), past = useList(trade.orders());
  return (
    <Page title="Review and send" back={["/", "Write an order"]}>
      {!lines.length ? <Empty title="Your order is empty" action={<ButtonLink look="primary" to="/">Write an order</ButtonLink>}>Type quantities beside the products, or repeat a past order.</Empty>
        : past.loading ? <Bones rows={9} /> : <Send last={past.items[0]?.shipping ?? null} />}
    </Page>
  );
}
/** What the contract asks for is the price of the goods, without delivery and GST. */
const goodsOf = (q: Quote) => q.subtotal.amount - Math.abs(q.discount.amount);
function Send({ last }: { last: Address | null }) {
  const me = useTrade(), { organisation: o, member: m } = me, { save, lines } = usePad(), client = useQueryClient(), left = creditLeft(me), methods = useGet(shop.info(), { stale: 300_000 }).data?.payment_methods ?? [];
  const [other, setOther] = useState(last === null), form = useForm(blankAddress, checkAddress), [po, setPo] = useState("");
  // Delivery is in the total only when the server knows the pincode. The last good price stays on screen,
  // so that the address fields never disappear while somebody types in them.
  const typed = form.values.pincode.trim(), pin = other ? (isPincode(typed) ? typed : null) : last?.pincode ?? null;
  const call = trade.quote({ lines, ...(pin ? { pincode: pin } : {}) }), asked = useGet(call, { stale: 0, keep: true }), nowhere = hasCode(asked.error, "not_deliverable");
  const goods = useGet(nowhere ? trade.quote({ lines }) : null, { stale: 0 }), fresh = asked.data ?? goods.data, [shown, setShown] = useState<Quote | null>(null);
  if (fresh && fresh !== shown) setShown(fresh);
  const priced = pin !== null && asked.data !== undefined && !asked.isPlaceholderData, [held, setHeld] = useState<trade.TradeOrder | null>(null);
  // Both open pages that refuse to stand in a frame.
  const inFrame = useFramed(), online = methods.some((x) => x === "razorpay" || x === "test");
  const total = shown?.total ?? null, credit = o.credit_limit.amount > 0, fits = total === null || total.amount <= left.amount, ways = [...(credit ? ["credit" as const] : []), ...(["razorpay", "test"] as const).filter((x) => !inFrame && methods.includes(x))];
  const [way, setWay] = useState<trade.TradeOrder["payment_method"] | null>(null), chosen = way ?? (credit && fits ? "credit" : ways.find((x) => x !== "credit") ?? "credit");
  const needs = m.order_limit !== null && total !== null && total.amount > m.order_limit.amount, small = o.minimum_order !== null && shown !== null && goodsOf(shown) < o.minimum_order.amount;
  const latest = useRef<trade.TradeOrder | null>(null), leave = useNavigate(), next = useNext((x) => `/orders/${x.id}`), send = useSend(trade.placeOrder, { refresh: ["/trade/orders", "/trade/me", "/trade/approvals", "/trade/catalog", "/trade/statement"], done: (r: CheckoutResult) => { save({}); void next(r); }, failed: (e) => {
    // The order is placed and only the payment is missing, so nothing but the same request may follow.
    if (hasCode(e, "gateway_unavailable")) { setHeld(latest.current); return; }
    const now = hasCode(e, "price_changed") ? (e as ProblemError).problem.quote : undefined;
    if (now) client.setQueryData(keyOf(call), now); else if (hasCode(e, "price_changed") || hasCode(e, "out_of_stock")) void client.invalidateQueries({ queryKey: ["/trade/quote"] });
  } });
  const go = (shipping: Address) => { if (!total) return; const order: trade.TradeOrder = { lines, shipping, po_number: po.trim() || null, payment_method: chosen, expected_total: total }; latest.current = order; void send.run(order); };
  if (held) return <Card title="Your order is placed"><p>The payment service did not answer, so it is not paid yet. No money was taken.</p><Failure error={send.error} /><div className={ui.row}><Button look="primary" busy={send.busy} onClick={() => void send.run(held)}>Try to pay again</Button><Button onClick={() => { save({}); void client.invalidateQueries({ queryKey: ["/trade/orders"] }); void leave("/orders"); }}>Pay later, from past orders</Button></div></Card>;
  if (!shown) return asked.error && !nowhere ? <Failure error={asked.error} retry={() => void asked.refetch()} /> : goods.error ? <Failure error={goods.error} retry={() => void goods.refetch()} /> : <Bones rows={9} />;
  const q = shown;
  return (
    <form className={work.cols} noValidate onSubmit={(e) => { if (other) form.submit((v) => go(toAddress(v)))(e); else { e.preventDefault(); if (last) go(last); } }}>
      <div className={`${ui.stack} ${ui.loose}`}>
        <Table label="Products in this order" rows={q.lines} id={(l) => l.variant_id} columns={[{ head: "Product", cell: (l) => <>{l.title}<br /><span className="small soft">{l.sku}</span></> }, { head: "Quantity", right: true, cell: (l) => l.quantity }, { head: "Your price", right: true, cell: (l) => <Amount of={l.unit} /> }, { head: "GST", right: true, cell: (l) => percent(l.tax_rate_bp) }, { head: "Total", right: true, cell: (l) => <Amount of={l.total} /> }]} />
        <Card title="Send to" actions={last && <Button look="quiet" onClick={() => setOther(!other)}>{other ? "Use the last address" : "Send somewhere else"}</Button>}>{other ? <AddressFields form={form} /> : last && <AddressText of={last} />}{Boolean(asked.error) && <Failure error={asked.error} />}</Card>
        <Card title="How to pay"><div className={s.ways} role="radiogroup" aria-label="How to pay">{ways.map((x) => <label key={x}><input type="radio" name="way" checked={chosen === x} disabled={x === "credit" && !fits} onChange={() => setWay(x)} /><span>{x === "credit" ? "On your credit account" : x === "razorpay" ? "Now, by UPI, card or net banking" : "Test payment"}<br /><span className="small soft">{x === "credit" ? fits ? `${format(left)} is free. Pay within ${o.terms_days} days.` : `Only ${format(left)} is free, so this order does not fit.` : x === "test" ? "No money moves. For trying out the shop." : "Razorpay opens over this page."}</span></span></label>)}</div>{inFrame && online && <Note>To pay by UPI, card or net banking, write this order on the shop's own website.</Note>}{!ways.length && !inFrame && <Note tone="wait">The shop has not switched on a way to pay yet. Write to them.</Note>}</Card>
      </div>
      <Card title="Total"><dl className={s.sums}><dt>Products</dt><dd><Amount of={q.subtotal} /></dd>{q.discount.amount !== 0 && <><dt>Discount</dt><dd><Amount of={{ ...q.discount, amount: -Math.abs(q.discount.amount) }} /></dd></>}<dt>Delivery</dt><dd>{!priced ? <span className="soft">{pin ? "Being counted" : "Type the pincode"}</span> : q.shipping.amount ? <Amount of={q.shipping} /> : "Free"}</dd><dt>{q.tax_inclusive ? "GST included" : "GST"}</dt><dd><Amount of={q.tax} /></dd><dt className="strong">Total</dt><dd className={s.total}><Amount of={q.total} /></dd></dl>
        <Proof title="How this total is made" rows={[...q.steps.map((x) => ({ label: x.label, value: <Amount of={x.amount} /> })), { label: "Total", value: <Amount of={q.total} />, sum: true }]} />
        <TextField label="Your PO number" optional maxLength={40} hint="We print it on the invoice." value={po} onChange={(e) => setPo(e.target.value)} />
        {needs && m.order_limit && <Note tone="wait">This is more than your limit of {format(m.order_limit)}. It goes to an approver in {o.name} first.</Note>}
        {small && o.minimum_order && <Note tone="wait">Your contract starts at {format(o.minimum_order)} of goods, before delivery. <Link to="/">Add {format({ ...q.total, amount: o.minimum_order.amount - goodsOf(q) })} more</Link>.</Note>}
        <Failure error={send.error} /><Button type="submit" look="primary" wide busy={send.busy} disabled={small || !ways.length || (pin !== null && !priced) || (chosen === "credit" && !fits)}>{needs ? "Send for approval" : "Send order"}</Button>
      </Card>
    </form>
  );
}
