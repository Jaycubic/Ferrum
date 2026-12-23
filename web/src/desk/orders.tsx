// SPDX-License-Identifier: AGPL-3.0-only
import type { Money, Order, OrderState, Return, Shipment } from "@lynerrum/client";
import * as staff from "@lynerrum/client/staff";
import { useState } from "react";
import { Link, useParams, useSearchParams } from "react-router";
import { useGet, useList, useSend } from "../lib/api";
import { date, dayStart, moment } from "../lib/dates";
import { format, percent } from "../lib/money";
import { hasCode, isStatus } from "../lib/problem";
import { refundOnItsWay, returnLabel, type OnItsWay } from "../lib/refunds";
import { METHOD, ORDER, PAYMENT, RETURN } from "../lib/states";
import { AddressText } from "../ui/address";
import { Icon } from "../ui/icons";
import { InvoiceSheet, InvoiceSheets } from "../ui/invoice";
import { Amount, Button, ButtonLink, Check, Dialog, Empty, Failure, KeyValues, ListTable, Load, MoneyField, Note, Proof, Quantity, SelectField, Table, Tag, TextField, ui, useForm, useToast } from "../ui/kit";
import { Card, Page, work } from "../ui/work";
import { useFresh, useStaff } from "./session";
import { useFilters } from "./filters";
import s from "./desk.module.css";

const TABS: [OrderState | "", string][] = [["", "All"], ["paid", "To dispatch"], ["awaiting_approval", "Needs approval"], ["fulfilling", "On the way"], ["payment_pending", "Waiting for payment"], ["completed", "Delivered"], ["cancelled", "Cancelled"], ["refunded", "Refunded"]];
/** Only work that waits for somebody shows its number. */
const WAITS: OrderState[] = ["paid", "awaiting_approval", "fulfilling", "payment_pending"];
const REFRESH = ["/v1/orders", "/v1/payments", "/v1/returns", "/v1/reports", "/v1/stock", "/v1/organisations"];
export function Orders() {
  const f = useFilters(), { can } = useStaff(), state = TABS.find(([v]) => v === f.get("state"))?.[0] ?? "", refused = f.get("refused") === "true";
  const counts = useGet(staff.orderCounts(), { stale: 15_000 }).data;
  const list = useList(staff.orders({ state, q: f.get("q"), from: dayStart(f.get("from")), to: dayStart(f.get("to"), 1), refused_refunds: refused || undefined, limit: 25 }));
  return (
    <Page title="Orders" actions={can("reports:export") && <ButtonLink to="/reports/sales">Export</ButtonLink>}>
      <div className={ui.tabs} role="group" aria-label="Orders by state">{TABS.map(([v, label]) => <button key={v} type="button" aria-pressed={v === state && !refused} onClick={() => f.set({ state: v, refused: "" })}>{label}{v && WAITS.includes(v) && counts?.[v] ? <> <span className="num soft">{counts[v].toLocaleString("en-IN")}</span></> : null}</button>)}<button type="button" aria-pressed={refused} onClick={() => f.set({ state: "", refused: "true" })}>Refund refused</button></div>
      <div className={work.filters}><div className={work.grow}><TextField label="Find an order" optional={false} required={false} type="search" placeholder="Order number, or a whole email" value={f.text} onChange={(e) => f.type(e.target.value)} /></div><TextField label="From" required={false} type="date" value={f.get("from")} onChange={(e) => f.set({ from: e.target.value })} /><TextField label="To" required={false} type="date" value={f.get("to")} onChange={(e) => f.set({ to: e.target.value })} />{f.any(["q", "from", "to"]) && <Button look="quiet" onClick={() => f.set({ q: "", from: "", to: "" })}>Clear</Button>}</div>
      <ListTable list={list} label="Orders" id={(o) => o.id} empty={<Empty title={f.any(["q", "from", "to", "state", "refused"]) ? "No order matches" : "No orders yet"}>{f.any(["q", "from", "to", "state", "refused"]) ? "Type the start of an order number or a whole email address, or clear the filters." : "The first order appears here as soon as it is placed."}</Empty>}
        columns={[
          { head: "Order", cell: (o) => <Link to={`/orders/${o.id}`}>{o.number}</Link> },
          { head: "Customer", cell: (o) => <>{buyerOf(o)}{o.organisation && <> <Tag>Trade</Tag></>}</> },
          { head: "Placed", cell: (o) => moment(o.placed_at) }, { head: "Items", lesser: true, right: true, cell: (o) => o.lines.reduce((n, l) => n + l.quantity, 0) },
          { head: "State", cell: (o) => <Tag tone={ORDER[o.state][0]}>{ORDER[o.state][1]}</Tag> }, { head: "Payment", cell: (o) => <Tag tone={PAYMENT[o.payment_state][0]}>{PAYMENT[o.payment_state][1]}</Tag> }, { head: "Ships to", lesser: true, cell: (o) => o.shipping.city }, { head: "Total", right: true, cell: (o) => <Amount of={o.total} /> },
        ]} />
    </Page>
  );
}
/** Without the right to see customers the server leaves names and addresses empty. */
const buyerOf = (o: Order) => o.organisation?.name || o.shipping.name || "Not shown to you";
export function OrderDetail() {
  const { id = "" } = useParams(), order = useGet(staff.order(id), { stale: 10_000 });
  // The worker sends a refund a little later, so the page looks again until it is done.
  useGet(order.data && refundOnItsWay(order.data)?.state === "sent" ? staff.order(id) : null, { every: 4_000 });
  return <Load of={order} gone={(e) => isStatus(e, 404) ? <Empty title="This order does not exist" action={<ButtonLink to="/orders">Go to orders</ButtonLink>} /> : undefined}>{(o) => <Detail key={o.id} order={o} />}</Load>;
}
type Ask = "dispatch" | "cancel" | "refund" | "paid" | "return" | null;
function Detail({ order: o }: { order: Order }) {
  const { can } = useStaff(), [ask, setAsk] = useState<Ask>(null), say = useToast(), close = () => setAsk(null);
  const deliver = useSend(staff.deliver, { refresh: REFRESH, done: () => say("Marked as delivered.") });
  // Only the payment that settled the order counts here. With a second charge the server has to tell them apart.
  const paid = useGet(can("orders:read") ? staff.payments({ order_id: o.id }) : null, { stale: 10_000 }).data?.items.filter((p) => p.state === "paid") ?? [], taken = paid.reduce((n, p) => n + p.charged_back.amount, 0);
  const left = Math.max(0, o.total.amount - o.refunded.amount - (paid.length === 1 ? taken : 0)), gone = taken > 0 && left === 0;
  const waiting = o.lines.some((l) => l.dispatched < l.quantity), ready = ["paid", "fulfilling"].includes(o.state) && waiting, write = can("orders:write"), way = refundOnItsWay(o);
  const cancellable = !o.lines.some((l) => l.dispatched) && ["paid", "payment_pending", "awaiting_approval"].includes(o.state);
  const owed = o.payment_state === "pending" && (o.payment_method === "cod" || o.payment_method === "credit") && !["awaiting_approval", "cancelled", "expired"].includes(o.state);
  const sees = can("customers:read") || write, invoiced = !["awaiting_approval", "payment_pending", "expired"].includes(o.state) && !(o.state === "cancelled" && o.payment_state === "pending");
  const refundable = can("orders:refund") && left > 0 && ["paid", "partly_refunded"].includes(o.payment_state) && o.state !== "cancelled" && !o.refused_refunds.length;
  // Goods that nobody paid for have no money to return, but the return still has to end.
  const unpaid = left === 0 ? "none" as const : o.payment_state !== "pending" ? null : o.lines.every((l) => l.returned === l.quantity) ? "all" as const : "part" as const;
  return (
    <Page title={o.number} back={["/orders", "Orders"]} lead={<>{buyerOf(o)}, {moment(o.placed_at)} <Tag tone={ORDER[o.state][0]}>{ORDER[o.state][1]}</Tag> <Tag tone={PAYMENT[o.payment_state][0]}>{PAYMENT[o.payment_state][1]}</Tag>{way?.state === "sent" && <> <Tag tone="wait">Refund on its way</Tag></>}</>}
      actions={<>{sees && invoiced && <ButtonLink to={`/orders/${o.id}/invoice`}><Icon name="print" size={16} />Invoice</ButtonLink>}{sees && o.refunded.amount > 0 && <ButtonLink to={`/orders/${o.id}/credit-notes`}>Credit notes</ButtonLink>}{write && o.lines.some((l) => l.dispatched > l.returned) && <Button onClick={() => setAsk("return")}><Icon name="returns" size={16} />Record a return</Button>}{write && cancellable && <Button onClick={() => setAsk("cancel")}>Cancel order</Button>}{refundable && <Button onClick={() => setAsk("refund")}>Refund</Button>}{write && owed && <Button onClick={() => setAsk("paid")}>Record payment</Button>}{write && ready && !gone && <Button look="primary" onClick={() => setAsk("dispatch")}><Icon name="truck" size={18} />Dispatch</Button>}</>}>
      <Failure error={deliver.error} />{o.refused_refunds.map((r) => <RefusedRefund key={r.payment_id} order={o} of={r} />)}
      {taken > 0 && <Note tone="bad">The buyer's bank took back {format({ ...o.total, amount: taken })}. {gone ? ready ? "No money is left for this order, so do not send its products." : "No money is left for this order." : "Only what is left can be refunded."}</Note>}
      <div className={work.cols}>
        <div className={`${ui.stack} ${ui.loose}`}>
          <Table label="Products in this order" rows={o.lines} id={(l) => l.variant_id} columns={[{ head: "Product", cell: (l) => <>{l.title}<br /><span className="small soft">{l.sku}</span></> }, { head: "Price", right: true, cell: (l) => <Amount of={l.unit} /> }, { head: "Ordered", right: true, cell: (l) => l.quantity }, { head: "Sent", right: true, cell: (l) => l.dispatched }, { head: "Returned", right: true, cell: (l) => l.returned }, { head: "GST", right: true, cell: (l) => percent(l.tax_rate_bp) }, { head: "Total", right: true, cell: (l) => <Amount of={l.total} /> }]} />
          {o.shipments.length > 0 && <Card title="Parcels"><ul className={s.rows}>{o.shipments.map((p) => <Parcel key={p.id} of={p} busy={deliver.busy} onDeliver={write ? () => void deliver.run(o.id, p.id) : null} />)}</ul></Card>}
          {o.returns.length > 0 && <Card title="Returns"><ul className={s.rows}>{o.returns.map((r) => <li key={r.id}><div>{r.reason}<br /><span className="small soft">{r.lines.reduce((n, l) => n + l.quantity, 0)} items, asked {date(r.created_at)}</span></div><Tag tone={returnLabel(r, o, way)[0]}>{returnLabel(r, o, way)[1]}</Tag>{write && <ReturnActions of={r} most={left} currency={o.total.currency} unpaid={unpaid} />}</li>)}</ul></Card>}
          <Card title="History"><ol className={s.history}>{[...o.events].reverse().map((e, i) => <li key={i}><time dateTime={e.at}>{moment(e.at)}</time><span>{e.text}</span><span className="soft">{e.actor}</span></li>)}</ol>{write && <AddNote order={o} />}</Card>
        </div>
        <div className={`${ui.stack} ${ui.loose}`}>
          <Card title="Money"><dl className={s.sums}><dt>Products</dt><dd><Amount of={o.subtotal} /></dd>{o.discount.amount !== 0 && <><dt>Discount</dt><dd><Amount of={{ ...o.discount, amount: -Math.abs(o.discount.amount) }} /></dd></>}<dt>Delivery</dt><dd><Amount of={o.shipping_cost} /></dd><dt>GST in this order</dt><dd><Amount of={o.tax} /></dd><dt className="strong">Total</dt><dd className="strong"><Amount of={o.total} /></dd>{o.refunded.amount > 0 && <><dt>Refunded</dt><dd><Amount of={{ ...o.refunded, amount: -o.refunded.amount }} /></dd></>}{taken > 0 && <><dt>Taken back by the bank</dt><dd><Amount of={{ ...o.total, amount: -taken }} /></dd></>}</dl>{way?.state === "sent" && <Note tone="wait">A refund is on its way. It counts as refunded when the payment service has taken it, usually within a minute.</Note>}
            <Proof title="Why this total" rows={[...o.steps.map((x) => ({ label: x.label, value: <Amount of={x.amount} /> })), { label: "Total", value: <Amount of={o.total} />, sum: true }]} /><p className="small soft">{METHOD[o.payment_method]}</p></Card>
          <Card title="Customer">{o.email ? <a href={`mailto:${o.email}`}>{o.email}</a> : <p className="soft">Your account may not see who bought this. It needs the permission “See customers”.</p>}{o.shipping.name && <AddressText of={o.shipping} />}{o.billing?.name && <div><h3 className="small soft">Bills to</h3><AddressText of={o.billing} /></div>}<KeyValues rows={[["GSTIN", o.gstin], ["PO number", o.po_number], ["Account", o.organisation && <Link to={`/trade/${o.organisation.id}`}>{o.organisation.name}</Link>]]} /></Card>
        </div>
      </div>
      {ask === "dispatch" && <Dispatch order={o} onClose={close} />}
      {ask === "cancel" && <CancelOrder order={o} onClose={close} />}
      {ask === "return" && <AddReturn order={o} onClose={close} />}
      {ask === "refund" && <Refund order={o} most={left} way={way} onClose={close} />}
      {ask === "paid" && <RecordPayment order={o} onClose={close} />}
    </Page>
  );
}
/** Money that the buyer still waits for. Asking again names the payment, because an order can have been charged twice. */
function RefusedRefund({ order: o, of: r }: { order: Order; of: Order["refused_refunds"][number] }) {
  const say = useToast(), fresh = useFresh(), { can } = useStaff();
  const send = useSend(staff.refund, { again: fresh.again, refresh: REFRESH, done: () => say(`${format(r.amount)} is on its way back.`) });
  return <><Note tone="bad" action={can("orders:refund") && <Button busy={send.busy} onClick={() => fresh.ask(() => void send.run(o.id, { amount: r.amount, reason: "Asked again after the payment service refused it", restock: false, payment_id: r.payment_id }))}>Refund again</Button>}>The payment service refused to send back {format(r.amount)}. The customer does not have this money yet.</Note><Failure error={send.error} />{fresh.dialog}</>;
}
const Parcel = ({ of: p, onDeliver, busy }: { of: Shipment; onDeliver: (() => void) | null; busy: boolean }) => <li><div><b>{p.carrier}</b> <span className="num">{p.tracking ?? "No tracking number"}</span><br /><span className="small soft">Left {moment(p.dispatched_at)}{p.delivered_at && `, delivered ${moment(p.delivered_at)}`}</span></div>{p.delivered_at ? <Tag tone="ok">Delivered</Tag> : onDeliver ? <Button busy={busy} onClick={onDeliver}>Mark as delivered</Button> : <Tag tone="go">On the way</Tag>}</li>;

function Dispatch({ order: o, onClose }: { order: Order; onClose: () => void }) {
  const open = o.lines.filter((l) => l.dispatched < l.quantity), say = useToast(), [counts, setCounts] = useState<Record<string, number>>(() => Object.fromEntries(open.map((l) => [l.variant_id, l.quantity - l.dispatched])));
  const form = useForm({ carrier: "", tracking: "" }, (v) => ({ carrier: !v.carrier.trim() && "Type who carries it." })), lines = Object.entries(counts).filter(([, n]) => n > 0).map(([variant_id, quantity]) => ({ variant_id, quantity }));
  const send = useSend(staff.dispatchOrder, { refresh: REFRESH, done: () => { say("Dispatched. The customer gets an email."); onClose(); } });
  return (
    <Dialog title={`Dispatch ${o.number}`} open onClose={onClose}><form className={ui.stack} noValidate onSubmit={form.submit((v) => { if (lines.length) void send.run(o.id, { carrier: v.carrier.trim(), tracking: v.tracking.trim() || null, lines }); })}>
      <ul className={s.rows}>{open.map((l) => <li key={l.variant_id}><div>{l.title}<br /><span className="small soft">{l.quantity - l.dispatched} left to send</span></div><Quantity value={counts[l.variant_id] ?? 0} available={l.quantity - l.dispatched} label={l.title} onChange={(n) => setCounts((c) => ({ ...c, [l.variant_id]: n }))} /></li>)}</ul>
      {!lines.length && <Note tone="wait">Put at least one item in the parcel.</Note>}
      <div className={ui.two}><TextField label="Courier" autoComplete="off" list="couriers" {...form.bind("carrier")} /><TextField label="Tracking number" optional autoComplete="off" {...form.bind("tracking")} /></div><datalist id="couriers">{["India Post", "Own delivery", ...new Set(o.shipments.map((x) => x.carrier))].map((c) => <option key={c} value={c} />)}</datalist>
      <Failure error={send.error} /><Button type="submit" look="primary" busy={send.busy} disabled={!lines.length}>Dispatch {lines.reduce((n, l) => n + l.quantity, 0)} items</Button>
    </form></Dialog>
  );
}
function AddNote({ order: o }: { order: Order }) {
  const form = useForm({ text: "" }, (v) => ({ text: !v.text.trim() && "Type a note." })), send = useSend(staff.addNote, { refresh: ["/v1/orders"], done: () => form.reset({ text: "" }) });
  return <form className={ui.stack} noValidate onSubmit={form.submit((v) => void send.run(o.id, v.text.trim()))}><TextField label="Add a note" optional hint="Only staff see it." maxLength={1000} autoComplete="off" {...form.bind("text")} /><Failure error={send.error} /><div><Button type="submit" busy={send.busy} disabled={!form.values.text.trim()}>Add note</Button></div></form>;
}
function AddReturn({ order: o, onClose }: { order: Order; onClose: () => void }) {
  const open = o.lines.filter((l) => l.dispatched > l.returned), say = useToast(), [counts, setCounts] = useState<Record<string, number>>({}), lines = Object.entries(counts).filter(([, n]) => n > 0).map(([variant_id, quantity]) => ({ variant_id, quantity }));
  const form = useForm({ reason: "" }, (v) => ({ reason: !v.reason.trim() && "Say why it came back." })), send = useSend(staff.addReturn, { refresh: REFRESH, done: () => { say("Return recorded. Approve it below, then say when it arrived."); onClose(); } });
  return (
    <Dialog title="Record a return" open onClose={onClose}><form className={ui.stack} noValidate onSubmit={form.submit((v) => { if (lines.length) void send.run(o.id, { lines, reason: v.reason.trim() }); })}>
      <p>For goods that came back without a request, or after the time for returns.</p>
      <ul className={s.rows}>{open.map((l) => <li key={l.variant_id}><div>{l.title}<br /><span className="small soft">{l.dispatched - l.returned} can come back</span></div><Quantity value={counts[l.variant_id] ?? 0} available={l.dispatched - l.returned} label={l.title} onChange={(n) => setCounts((c) => ({ ...c, [l.variant_id]: n }))} /></li>)}</ul>
      <TextField label="Reason" maxLength={300} {...form.bind("reason")} /><Failure error={send.error} /><Button type="submit" look="primary" busy={send.busy} disabled={!lines.length}>Record return</Button>
    </form></Dialog>
  );
}
/** A transfer from a business has a name at the bank, so that it cannot count twice. Cash has none. */
function RecordPayment({ order: o, onClose }: { order: Order; onClose: () => void }) {
  const say = useToast(), fresh = useFresh(), account = o.payment_method === "credit" ? o.organisation : null, form = useForm({ reference: "" }, (v) => ({ reference: account !== null && !v.reference.trim() && "Type the bank reference, such as the UTR." }));
  const send = useSend(staff.paymentReceived, { again: fresh.again, refresh: REFRESH, done: () => { onClose(); say("Payment recorded."); } });
  return <><Dialog title="Record the payment?" open onClose={onClose}><form className={ui.stack} noValidate onSubmit={form.submit((v) => void (account ? send.run(o.id, v.reference.trim()) : send.run(o.id)))}>
    {account ? <><p>Do this when {format(o.total)} for this order is in your bank. For one transfer that pays several orders, <Link to={`/trade/${account.id}`}>record it on the account of {account.name}</Link> instead.</p><TextField label="Bank reference" maxLength={100} hint="The UTR or cheque number on your bank statement." {...form.bind("reference")} /></> : <p>Do this when you have the money from the courier.</p>}
    <Failure error={send.error} /><div className={ui.dfoot}><Button onClick={onClose}>Go back</Button><Button type="submit" look="primary" busy={send.busy}>Record {format(o.total)}</Button></div></form></Dialog>{fresh.dialog}</>;
}
function CancelOrder({ order: o, onClose }: { order: Order; onClose: () => void }) {
  const say = useToast(), form = useForm({ reason: "" }, (v) => ({ reason: !v.reason.trim() && "Say why. The customer reads this." }));
  const send = useSend(staff.cancel, { refresh: REFRESH, done: () => { say(o.payment_state === "paid" ? "Order cancelled. The money is on its way back." : "Order cancelled."); onClose(); } });
  return <Dialog title={`Cancel ${o.number}?`} open onClose={onClose}><form className={ui.stack} noValidate onSubmit={form.submit((v) => void send.run(o.id, v.reason.trim()))}><p>{o.payment_state === "paid" ? `${format(o.total)} goes back to the customer, and the stock goes back on sale.` : "The stock goes back on sale."} This cannot be undone.</p><TextField label="Reason" maxLength={300} {...form.bind("reason")} /><Failure error={send.error} /><div className={ui.dfoot}><Button onClick={onClose}>Keep order</Button><Button type="submit" look="danger" busy={send.busy}>Cancel order</Button></div></form></Dialog>;
}
function Refund({ order: o, most, way, onClose }: { order: Order; most: number; way: OnItsWay | null; onClose: () => void }) {
  const say = useToast(), fresh = useFresh(), [amount, setAmount] = useState<Money | null>({ amount: most, currency: o.total.currency }), [restock, setRestock] = useState(false), [tried, setTried] = useState(false);
  const form = useForm({ reason: "" }, (v) => ({ reason: !v.reason.trim() && "Say why. It stays in the journal." })), wrong = !amount || amount.amount < 1 || amount.amount > most;
  // The server puts back the whole order or nothing. For some of the products there is a return.
  const whole = amount?.amount === most;
  const send = useSend(staff.refund, { again: fresh.again, refresh: REFRESH, done: (_a, _id, body) => { say(`${format(body.amount)} is on its way back.`); onClose(); } });
  return (
    <>
      <Dialog title={`Refund ${o.number}`} open onClose={onClose}><form className={ui.stack} noValidate onSubmit={(e) => { setTried(true); form.submit((v) => { if (!wrong && amount) fresh.ask(() => void send.run(o.id, { amount, reason: v.reason.trim(), restock: restock && whole })); })(e); }}>
        {way?.state === "sent" && <Note tone="wait">Another refund is on its way and is not taken off below. Ask only for what is left after it.</Note>}
        <MoneyField label="Amount" currency={o.total.currency} value={amount} onAmount={setAmount} hint={`Up to ${format({ ...o.total, amount: most })} can be refunded.`} error={tried && wrong ? `Type an amount up to ${format({ ...o.total, amount: most })}.` : undefined} />
        <TextField label="Reason" maxLength={300} {...form.bind("reason")} />
        <Check label="Put the items back in stock" hint={whole ? "Only when they are in your hands and can be sold." : "Only with a refund of everything that is left. For some of the products, record a return."} disabled={!whole} checked={restock && whole} onChange={(e) => setRestock(e.target.checked)} />
        <Failure error={send.error} /><Button type="submit" look="primary" busy={send.busy}>Refund {amount && !wrong ? format(amount) : ""}</Button>
      </form></Dialog>
      {fresh.dialog}
    </>
  );
}
const NEXT: Partial<Record<Return["state"], [Return["state"], string][]>> = { requested: [["approved", "Approve"], ["rejected", "Refuse"]], approved: [["received", "It arrived"]], received: [["refunded", "Refund"]] };
/** `unpaid` says how much came back of an order that nobody has paid, or "none" when no money is left to return. */
function ReturnActions({ of: r, most, currency, unpaid }: { of: Return; most: number; currency: string; unpaid: "all" | "part" | "none" | null }) {
  const say = useToast(), fresh = useFresh(), { can } = useStaff(), [open, setOpen] = useState<"arrived" | "paying" | null>(null), [restock, setRestock] = useState(true), [amount, setAmount] = useState<Money | null>(null);
  const send = useSend(staff.saveReturn, { again: fresh.again, refresh: REFRESH, done: (_a, _id, body) => { setOpen(null); say(body.state === "refunded" ? body.refund ? `${format(body.refund)} is on its way back.` : "Return closed." : `Return: ${RETURN[body.state][1].toLowerCase()}.`); } });
  const steps = (NEXT[r.state] ?? []).filter(([to]) => to !== "refunded" || can("orders:refund")), close = () => { send.clear(); setOpen(null); };
  if (r.state === "received" && unpaid === "part") return <p className="small soft">Nobody has paid this order yet. Record the payment first, then refund what came back.</p>;
  if (r.state === "received" && (unpaid === "all" || unpaid === "none")) return can("orders:refund") ? <div className={ui.row}><Button busy={send.busy} onClick={() => fresh.ask(() => void send.run(r.id, { state: "refunded" }))}>{unpaid === "all" ? "Close, nothing was paid" : "Close, no money is left to return"}</Button><Failure error={send.error} />{fresh.dialog}</div> : null;
  return (
    <div className={ui.row}>{steps.map(([to, label]) => <Button key={to} busy={send.busy} onClick={() => to === "refunded" ? setOpen("paying") : to === "received" ? setOpen("arrived") : void send.run(r.id, { state: to })}>{label}</Button>)}{!open && <Failure error={send.error} />}
      {open === "arrived" && <Dialog title="Did it arrive?" open onClose={close}><p>{r.lines.reduce((n, l) => n + l.quantity, 0)} items. The next step is the refund.</p><Check label="Put the items back in stock" hint="Leave it out when they cannot be sold again." checked={restock} onChange={(e) => setRestock(e.target.checked)} /><Failure error={send.error} /><div className={ui.dfoot}><Button onClick={close}>Go back</Button><Button look="primary" busy={send.busy} onClick={() => void send.run(r.id, { state: "received", restock })}>It arrived</Button></div></Dialog>}
      {open === "paying" && <Dialog title="Refund this return" open onClose={close}><MoneyField label="Amount" currency={currency} value={amount} onAmount={setAmount} hint={`Up to ${format({ amount: most, currency })}.`} /><Failure error={send.error} /><Button look="primary" busy={send.busy} disabled={!amount || amount.amount < 1 || amount.amount > most} onClick={() => amount && fresh.ask(() => void send.run(r.id, { state: "refunded", refund: amount }))}>Refund {amount ? format(amount) : ""}</Button></Dialog>}{fresh.dialog}</div>
  );
}
export function Returns() {
  const [params, setParams] = useSearchParams(), state = params.get("state") ?? "", list = useList(staff.returns(state)), { can } = useStaff();
  return (
    <Page title="Returns">
      <div className={work.filters}><SelectField label="Show" value={state} onChange={(e) => setParams(e.target.value ? { state: e.target.value } : {})}><option value="">Every return</option>{Object.entries(RETURN).map(([v, [, label]]) => <option key={v} value={v}>{label}</option>)}</SelectField></div>
      <ListTable list={list} label="Returns" id={(r) => r.id} empty={<Empty title="No returns here">When a customer asks to send something back, you answer it here.</Empty>}
        columns={[{ head: "Order", cell: (r) => <Link to={`/orders/${r.order_id}`}>{r.order_number}</Link> }, { head: "Asked", cell: (r) => date(r.created_at) }, { head: "Reason", cell: (r) => r.reason }, { head: "Items", right: true, cell: (r) => r.lines.reduce((n, l) => n + l.quantity, 0) }, { head: "State", cell: (r) => <Tag tone={RETURN[r.state][0]}>{RETURN[r.state][1]}</Tag> }, { head: "Next step", cell: (r) => can("orders:write") ? r.state === "received" ? <ButtonLink to={`/orders/${r.order_id}`}>Open to refund</ButtonLink> : <ReturnActions of={r} most={0} currency="INR" unpaid={null} /> : null }]} />
    </Page>
  );
}
export function OrderInvoice() {
  const { id = "" } = useParams(), q = useGet(staff.invoice(id));
  return <Page title="Invoice" back={[`/orders/${id}`, "Order"]}><Load of={q} gone={noPaper}>{(v) => <InvoiceSheet of={v} />}</Load></Page>;
}
const noPaper = (e: unknown) => hasCode(e, "no_invoice") ? <Empty title="There is no invoice yet">It is made when the order is paid or accepted.</Empty> : isStatus(e, 403) ? <Empty title="You cannot see invoices">An invoice names the buyer, so it needs the permission “See customers”.</Empty> : undefined;
export function OrderCreditNotes() {
  const { id = "" } = useParams(), q = useGet(staff.creditNotes(id));
  return <Page title="Credit notes" back={[`/orders/${id}`, "Order"]}><Load of={q} gone={noPaper}>{(all) => <InvoiceSheets of={all} />}</Load></Page>;
}
