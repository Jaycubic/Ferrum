// SPDX-License-Identifier: AGPL-3.0-only
import type { Order } from "@lynerrum/client";
import * as shop from "@lynerrum/client/shop";
import { useState } from "react";
import { Link, useLocation, useNavigate, useParams, useSearchParams } from "react-router";
import { useGet, useSend } from "../lib/api";
import { date, moment } from "../lib/dates";
import { hasCode, isStatus } from "../lib/problem";
import { refundOnItsWay, returnLabel } from "../lib/refunds";
import { BUYER, METHOD, PAYMENT } from "../lib/states";
import { AddressText } from "../ui/address";
import { Icon } from "../ui/icons";
import { InvoiceSheet, InvoiceSheets } from "../ui/invoice";
import { Amount, Button, ButtonLink, Confirm, cx, Dialog, Empty, Failure, KeyValues, Load, Note, Proof, Quantity, SelectField, Tag, TextArea, ui, useForm, useTitle, useToast } from "../ui/kit";
import { useShop } from "./context";
import s from "./store.module.css";

export function TestPayment() {
  useTitle("Test payment");
  const { id = "" } = useParams(), [params] = useSearchParams(), go = useNavigate();
  const back = `/orders/${encodeURIComponent(params.get("order") ?? "")}?token=${encodeURIComponent(params.get("token") ?? "")}`;
  const send = useSend(shop.testPayment, { refresh: ["/shop/orders"], done: (_a, _id, outcome) => void go(back, { replace: true, state: outcome === "paid" ? "placed" : "payment_failed" }) });
  return (
    <main className={cx(s.wrap, s.narrow)}><h1 className={s.pagehead}>Test payment</h1>
      <Note>This page stands in for a payment gateway. No money moves. Choose what the bank should answer.</Note>
      <Failure error={send.error} />
      <div className={ui.row}><Button look="primary" busy={send.busy} onClick={() => void send.run(id, "paid")}>Pay successfully</Button><Button busy={send.busy} onClick={() => void send.run(id, "failed")}>Let it fail</Button></div>
    </main>
  );
}
export function Track() {
  useTitle("Track an order");
  const { legal } = useShop();
  return (
    <main className={cx(s.wrap, s.narrow)}><h1 className={s.pagehead}>Track an order</h1>
      <div className={ui.stack}>
        <p>Your receipt email has a link that opens the order. The link works without a password, so keep it to yourself.</p>
        <p>No email? Sign in with the address you used, and all your orders appear.</p>
        <p><ButtonLink look="primary" to="/sign-in?next=/account">Sign in with email</ButtonLink></p>
        <p className="soft">Still stuck? Write to <a href={`mailto:${legal.support_email}`}>{legal.support_email}</a> with your name and pincode.</p>
      </div>
    </main>
  );
}
const Unknown = () => <main className={s.wrap}><Empty title="This order link does not work" action={<ButtonLink look="primary" to="/track">Find my order</ButtonLink>}>The link may be cut off. Copy all of it from your receipt email, or sign in.</Empty></main>;

export function OrderPage() {
  const { number = "" } = useParams(), [params] = useSearchParams(), token = params.get("token") ?? undefined, { state } = useLocation() as { state: unknown };
  useTitle(`Order ${number}`);
  const [until] = useState(() => Date.now() + 120_000);
  const order = useGet(shop.orderByToken(number, token), { stale: 5_000 });
  // The gateway tells the server, not the browser, so a paid order can take a few seconds.
  const waiting = order.data?.state === "payment_pending" && state !== "payment_failed" && order.data.payment_state === "pending" && Date.now() < until;
  // A refund too is done a little after it was asked for.
  const back = order.data ? refundOnItsWay(order.data) !== null : false;
  useGet(waiting || back ? shop.orderByToken(number, token) : null, { every: waiting ? 3_000 : 5_000 });
  return <Load of={order} gone={(e) => isStatus(e, 404) || isStatus(e, 401) ? <Unknown /> : <main className={s.wrap}><Failure error={e} retry={() => void order.refetch()} /></main>}>{(o) => <View order={o} token={token} news={state} waiting={waiting} />}</Load>;
}
function headline(o: Order, news: unknown, waiting: boolean): [string, string] {
  if (o.state === "awaiting_approval") return ["Sent for approval", "Your approver sees it now. Stock is not held until they agree."];
  if (o.payment_state === "failed" || (o.state === "payment_pending" && (news === "payment_failed" || news === "no_gateway"))) return ["Not paid yet", news === "no_gateway" ? "The payment window could not open. A blocker may have stopped it. Nothing was charged." : "The payment did not go through. If your bank took the money, it returns by itself within 7 days."];
  if (o.state === "payment_pending") return waiting ? ["Checking your payment", "This takes a few seconds. You can close the page; the receipt comes by email."] : ["Waiting for payment", "We have not heard from the bank. If you paid, this page updates when we do."];
  if (o.state === "cancelled") return ["Order cancelled", o.refunded.amount ? "Your money went back to the way you paid. Banks take up to 7 days to show it." : refundOnItsWay(o) ? "Your money is on its way back to the way you paid." : "Nothing was charged."];
  if (o.state === "expired") return ["Payment ran out of time", "The order was not paid in time, so the stock went back on sale."];
  if (o.state === "refunded") return ["Order refunded", "Your money went back to the way you paid. Banks take up to 7 days to show it."];
  if (o.state === "completed") return ["Delivered", "Something wrong? You can return it below."];
  if (o.state === "fulfilling") return ["On the way", "Track each parcel below."];
  return news === "placed" ? ["Thank you. Your order is in", `A receipt is on its way to ${o.email}.`] : ["We are packing your order", "You get an email when it leaves."];
}
function View({ order: o, token, news, waiting }: { order: Order; token: string | undefined; news: unknown; waiting: boolean }) {
  const [asking, setAsking] = useState<"cancel" | "return" | null>(null), say = useToast(), [title, line] = headline(o, news, waiting), way = refundOnItsWay(o), [tone, word] = BUYER[o.state];
  const cancel = useSend(shop.cancelOrder, { refresh: ["/shop/orders", "/shop/me/orders"], done: () => { setAsking(null); say("Order cancelled."); } });
  const sent = o.lines.some((l) => l.dispatched > 0), canCancel = !sent && ["paid", "payment_pending", "awaiting_approval"].includes(o.state);
  const canReturn = o.lines.some((l) => l.dispatched - l.returned > 0) && ["completed", "fulfilling"].includes(o.state) && !o.returns.some((r) => r.state === "requested");
  const paid = ["paid", "partly_refunded", "refunded"].includes(o.payment_state) || o.payment_method === "credit" || sent;
  return (
    <main className={s.wrap}>
      <div className={s.orderhead}><h1>{title}</h1><p>{line}</p><p className="soft">Order <b className="num">{o.number}</b>, placed {date(o.placed_at)} <Tag tone={tone}>{word}</Tag></p></div>
      <div className={s.cart}>
        <div className={cx(ui.stack, ui.loose)}>
          {o.shipments.length > 0 && <section className={ui.stack}><h2 className={ui.h2}>Parcels</h2><ul className={s.parcels}>{o.shipments.map((p) => <li key={p.id}><Icon name="truck" /><div><b>{p.carrier}</b>{p.tracking && <> <span className="num">{p.tracking}</span></>}<br /><span className="small soft">{p.delivered_at ? `Delivered ${date(p.delivered_at)}` : `Left ${moment(p.dispatched_at)}`}</span></div></li>)}</ul></section>}
          <section className={ui.stack}><h2 className={ui.h2}>Products</h2><ul className={s.lines}>{o.lines.map((l) => <li key={l.variant_id} className={s.orderline}><div>{l.title}<br /><span className="small soft"><Amount of={l.unit} /> each, {l.quantity} ordered{l.dispatched > 0 && l.dispatched < l.quantity && `, ${l.dispatched} sent`}{l.returned > 0 && `, ${l.returned} returned`}</span></div><Amount of={l.total} /></li>)}</ul></section>
          {o.returns.length > 0 && <section className={ui.stack}><h2 className={ui.h2}>Returns</h2>{o.returns.map((r) => { const [tone, word] = returnLabel(r, o, way); return <div key={r.id} className={cx(ui.panel, ui.pad, ui.row, ui.between)}><span>{r.reason}<br /><span className="small soft">Asked {date(r.created_at)}{r.refund && <>, refund <Amount of={r.refund} /></>}</span></span><Tag tone={tone}>{word}</Tag></div>; })}</section>}
          <section className={ui.stack}><h2 className={ui.h2}>What happened</h2><ol className={s.events}>{[...o.events].reverse().map((e, i) => <li key={i}><time dateTime={e.at}>{moment(e.at)}</time><span>{e.text}</span></li>)}</ol></section>
        </div>
        <aside className={cx(ui.stack, ui.loose)}>
          <div className={cx(ui.panel, s.summary)}>
            <dl className={s.totals}><dt>Products</dt><dd><Amount of={o.subtotal} /></dd>{o.discount.amount !== 0 && <><dt>You saved</dt><dd><Amount of={{ ...o.discount, amount: -Math.abs(o.discount.amount) }} /></dd></>}<dt>Delivery</dt><dd>{o.shipping_cost.amount ? <Amount of={o.shipping_cost} /> : "Free"}</dd><dt className={s.grand}>Total</dt><dd className={s.grand}><Amount of={o.total} /></dd>{o.refunded.amount > 0 && <><dt>Refunded</dt><dd><Amount of={o.refunded} /></dd></>}</dl>
            {way && <Note tone="wait">A refund is on its way to you. This page says when it is done.</Note>}
            <Proof title="How this total was made" rows={[...o.steps.map((x) => ({ label: x.label, value: x.amount.amount ? <Amount of={x.amount} /> : "Free" })), { label: "Total", value: <Amount of={o.total} />, sum: true }]} />
            <KeyValues rows={[["Payment", METHOD[o.payment_method]], ["State", PAYMENT[o.payment_state][1]], ["PO number", o.po_number]]} />
            {paid && <ButtonLink to={`/orders/${encodeURIComponent(o.number)}/invoice${token ? `?token=${encodeURIComponent(token)}` : ""}`}><Icon name="print" size={16} />GST invoice</ButtonLink>}
            {o.refunded.amount > 0 && <ButtonLink look="quiet" to={`/orders/${encodeURIComponent(o.number)}/credit-notes${token ? `?token=${encodeURIComponent(token)}` : ""}`}>Credit notes</ButtonLink>}
            {canCancel && <Button onClick={() => setAsking("cancel")}>Cancel order</Button>}
            {canReturn && <Button onClick={() => setAsking("return")}><Icon name="returns" size={16} />Return something</Button>}
            {o.state === "payment_pending" && !waiting && <Link to="/search">Start a new order</Link>}
          </div>
          <section className={cx(ui.stack, ui.tight)}><h2 className={ui.h2}>Goes to</h2><AddressText of={o.shipping} /></section>
          {token && <p className="small soft">This page opens for anyone who has its link. Keep the link private.</p>}
        </aside>
      </div>
      <Confirm title="Cancel this order?" open={asking === "cancel"} onClose={() => setAsking(null)} yes="Cancel order" no="Keep order" danger busy={cancel.busy} error={cancel.error} onYes={() => void cancel.run(o.number, token)}><p>{o.payment_state === "paid" ? "The full amount goes back to the way you paid." : "You have not paid, so nothing is taken."} This cannot be undone.</p></Confirm>
      {asking === "return" && <ReturnDialog order={o} token={token} onClose={() => setAsking(null)} />}
    </main>
  );
}

const WHY = ["It arrived damaged", "It is not what I ordered", "It does not work as described", "I changed my mind"];
function ReturnDialog({ order: o, token, onClose }: { order: Order; token: string | undefined; onClose: () => void }) {
  const say = useToast(), able = o.lines.filter((l) => l.dispatched - l.returned > 0);
  const [counts, setCounts] = useState<Record<string, number>>(able.length === 1 && able[0] ? { [able[0].variant_id]: 1 } : {}), [none, setNone] = useState(false);
  const form = useForm({ why: "", more: "" }, (v) => ({ why: !v.why && "Choose a reason." }));
  const send = useSend(shop.returnOrder, { refresh: ["/shop/orders", "/shop/me/orders"], done: () => { say("Return sent. We write to you about the pickup."); onClose(); } });
  const lines = Object.entries(counts).filter(([, n]) => n > 0).map(([variant_id, quantity]) => ({ variant_id, quantity }));
  return (
    <Dialog title="Return something" open onClose={onClose}>
      <form className={ui.stack} noValidate onSubmit={form.submit((v) => { if (!lines.length) { setNone(true); return; } void send.run(o.number, token, { lines, reason: [v.why, v.more.trim()].filter(Boolean).join(". ") }); })}>
        <p>Choose how many of each you send back.</p>
        <ul className={s.lines}>{able.map((l) => <li key={l.variant_id} className={s.orderline}><span>{l.title}</span><Quantity value={counts[l.variant_id] ?? 0} available={l.dispatched - l.returned} label={l.title} onChange={(n) => { setNone(false); setCounts((c) => ({ ...c, [l.variant_id]: n })); }} /></li>)}</ul>
        {none && <p className={ui.bad}>Choose how many to return.</p>}
        <SelectField label="Why?" {...form.bind("why")}><option value="">Choose a reason</option>{WHY.map((w) => <option key={w}>{w}</option>)}</SelectField>
        <TextArea label="Tell us more" optional maxLength={800} {...form.bind("more")} />
        <Failure error={send.error} />
        <Button type="submit" look="primary" busy={send.busy}>Send return request</Button>
      </form>
    </Dialog>
  );
}
export function InvoicePage() {
  const { number = "" } = useParams(), [params] = useSearchParams(), token = params.get("token") ?? undefined;
  useTitle(`Invoice for ${number}`);
  const q = useGet(shop.invoice(number, token));
  return <main className={cx(s.wrap, s.paper)}><Load of={q} gone={noPaper}>{(v) => <InvoiceSheet of={v} />}</Load></main>;
}
const noPaper = (e: unknown) => hasCode(e, "no_invoice") ? <Empty title="There is no invoice yet">It is made when the order is paid or accepted.</Empty> : isStatus(e, 404) || isStatus(e, 401) ? <Empty title="This link does not work" action={<ButtonLink look="primary" to="/track">Find my order</ButtonLink>}>Open it from your order, or sign in with the email you ordered with.</Empty> : undefined;
export function CreditNotesPage() {
  const { number = "" } = useParams(), [params] = useSearchParams(), token = params.get("token") ?? undefined, q = useGet(shop.creditNotes(number, token));
  useTitle(`Credit notes for ${number}`);
  return <main className={cx(s.wrap, s.paper)}><Load of={q} gone={noPaper}>{(all) => <InvoiceSheets of={all} />}</Load></main>;
}
