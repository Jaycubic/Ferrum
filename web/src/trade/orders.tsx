// SPDX-License-Identifier: AGPL-3.0-only
import type { Order, SupplyOrder } from "@lynerrum/client";
import * as trade from "@lynerrum/client/trade";
import { useEffect, useState } from "react";
import { Link, useLocation, useNavigate, useParams } from "react-router";
import { useGet, useList, useSend } from "../lib/api";
import { date, moment } from "../lib/dates";
import { format, percent } from "../lib/money";
import { isStatus } from "../lib/problem";
import { refundOnItsWay } from "../lib/refunds";
import { BUYER, METHOD, PAYMENT } from "../lib/states";
import { useNext } from "../store/pay";
import { AddressText } from "../ui/address";
import { Icon } from "../ui/icons";
import { Amount, Bones, Button, ButtonLink, Dialog, Empty, Failure, KeyValues, ListTable, Load, More, Note, Table, Tag, TextArea, TextField, ui, useForm, useToast } from "../ui/kit";
import { useFramed } from "../ui/panel";
import { Card, Page, work } from "../ui/work";
import { usePad, useTrade } from "./session";
import s from "./trade.module.css";

/** One press: the old lines go to the order sheet, and any change is said before it is sent. */
function useRepeat() {
  const { save } = usePad(), go = useNavigate(), [changes, setChanges] = useState<string[] | null>(null);
  const send = useSend(trade.repeat, { done: (r) => { save(Object.fromEntries(r.lines.map((l) => [l.variant_id, l.quantity]))); if (r.changes.length) setChanges(r.changes); else void go("/review"); } });
  return { ...send, dialog: changes && <Dialog title="Something is different this time" open onClose={() => setChanges(null)}><ul className={s.dots}>{changes.map((c) => <li key={c}>{c}</li>)}</ul><Button look="primary" onClick={() => { setChanges(null); void go("/review"); }}>Review order</Button></Dialog> };
}
export function Orders() {
  const list = useList(trade.orders()), again = useRepeat(), open = useTrade().organisation.state === "active";
  return <Page title="Past orders"><Failure error={again.error} /><ListTable list={list} label="Past orders" id={(o) => o.id} empty={<Empty title="No orders yet" action={open && <ButtonLink look="primary" to="/">Write an order</ButtonLink>}>Your orders stay here, ready to repeat.</Empty>}
    columns={[{ head: "Order", cell: (o) => <Link to={`/orders/${o.id}`}>{o.number}</Link> }, { head: "Placed", cell: (o) => date(o.placed_at) }, { head: "Your PO", cell: (o) => o.po_number ?? <span className="soft">None</span> }, { head: "State", cell: (o) => <Tag tone={BUYER[o.state][0]}>{BUYER[o.state][1]}</Tag> }, { head: "Lines", right: true, cell: (o) => o.lines.length }, { head: "Total", right: true, cell: (o) => <Amount of={o.total} /> }, { head: "Action", hideHead: true, right: true, cell: (o) => open && <Button busy={again.busy} onClick={() => void again.run(o.id)} aria-label={`Order again: ${o.number}`}><Icon name="returns" size={16} />Order again</Button> }]} />{again.dialog}</Page>;
}
export function OrderPage() {
  const { id = "" } = useParams(), q = useGet(trade.order(id), { stale: 10_000 }), again = useRepeat(), { state, key } = useLocation() as { state: unknown; key: string }, open = useTrade().organisation.state === "active", { refetch } = q;
  // A payment ends on this same page, so the order is read again when its result arrives.
  useEffect(() => { if (state) void refetch(); }, [state, key, refetch]);
  const back = q.data ? refundOnItsWay(q.data) !== null : false;
  useGet(back ? trade.order(id) : null, { every: 5_000 });
  return (
    <Load of={q} gone={(e) => isStatus(e, 404) ? <Empty title="This order does not exist" action={<ButtonLink to="/orders">Go to past orders</ButtonLink>} /> : undefined}>{(o) => (
      <Page title={o.number} back={["/orders", "Past orders"]} lead={<><Tag tone={BUYER[o.state][0]}>{BUYER[o.state][1]}</Tag> {moment(o.placed_at)}</>} actions={open && <Button {...(o.state === "payment_pending" ? {} : { look: "primary" as const })} busy={again.busy} onClick={() => void again.run(o.id)}>Order again</Button>}>
        {state === "placed" && <Note tone="ok" live>{o.state === "awaiting_approval" ? "Sent for approval. You get an email when it is decided." : o.state === "payment_pending" ? "Order sent. We wait for the payment service to confirm your payment." : "Order sent. The shop is packing it."}</Note>}{state === "payment_failed" && <Note tone="bad">The payment did not go through. No money was taken. Your order is kept, so you can pay again.</Note>}{state === "no_gateway" && <Note tone="bad">The payment page could not open. Check your network, or switch off the blocker for this page. Then pay again.</Note>}{o.state === "payment_pending" && <Pay order={o} />}<Failure error={again.error} />
        <div className={work.cols}><div className={`${ui.stack} ${ui.loose}`}><Lines of={o} />{o.shipments.length > 0 && <Card title="Parcels"><ul className={s.rows}>{o.shipments.map((p) => <li key={p.id}><div><b>{p.carrier}</b> <span className="num">{p.tracking}</span><br /><span className="small soft">Left {moment(p.dispatched_at)}</span></div>{p.delivered_at ? <Tag tone="ok">Delivered {date(p.delivered_at)}</Tag> : <Tag tone="go">On the way</Tag>}</li>)}</ul></Card>}<Card title="What happened"><ol className={s.rows}>{[...o.events].reverse().map((e, i) => <li key={i}><span>{e.text}</span><time className="small soft" dateTime={e.at}>{moment(e.at)}</time></li>)}</ol></Card></div>
          <Card title="Details"><KeyValues rows={[["Total", <b key="t"><Amount of={o.total} /></b>], ["GST", <Amount key="g" of={o.tax} />], ["Payment", <Tag key="p" tone={PAYMENT[o.payment_state][0]}>{PAYMENT[o.payment_state][1]}</Tag>], ["Refund", back ? "On its way" : o.refunded.amount > 0 ? <Amount key="r" of={o.refunded} /> : null], ["Paid by", METHOD[o.payment_method]], ["Your PO", o.po_number]]} /><AddressText of={o.shipping} /></Card></div>{again.dialog}
      </Page>
    )}</Load>
  );
}
/** After an approval the money is still missing, and any member of the business can pay. */
function Pay({ order: o }: { order: Order }) {
  const inFrame = useFramed(), next = useNext((x) => `/orders/${x.id}`), send = useSend(trade.pay, { refresh: ["/trade/orders", "/trade/me"], done: (r) => { void next({ order: o, next: r.next }); } });
  // Both payment pages refuse to stand in a frame.
  if (inFrame) return <Note tone="wait">This order waits for {format(o.total)}. Open it on the shop's own website to pay.</Note>;
  return <Card title="Pay for this order"><p>The shop packs it when the money has arrived.</p><Failure error={send.error} /><div><Button look="primary" busy={send.busy} onClick={() => void send.run(o.id)}>Pay {format(o.total)}</Button></div></Card>;
}
const Lines = ({ of: o }: { of: Order }) => <Table label="Products in this order" rows={o.lines} id={(l) => l.variant_id} columns={[{ head: "Product", cell: (l) => <>{l.title}<br /><span className="small soft">{l.sku}</span></> }, { head: "Ordered", right: true, cell: (l) => l.quantity }, { head: "Sent", right: true, cell: (l) => l.dispatched }, { head: "Price", right: true, cell: (l) => <Amount of={l.unit} /> }, { head: "GST", right: true, cell: (l) => percent(l.tax_rate_bp) }, { head: "Total", right: true, cell: (l) => <Amount of={l.total} /> }]} />;

export function Approvals() {
  const { member: me } = useTrade(), list = useList(trade.approvals()), say = useToast(), [refuse, setRefuse] = useState<Order | null>(null), [note, setNote] = useState("");
  const send = useSend(trade.decide, { refresh: ["/trade/approvals", "/trade/orders", "/trade/me"], done: (o, _id, b) => { setRefuse(null); setNote(""); say(b.decision === "reject" ? "Refused. The buyer gets your reason." : o.state === "payment_pending" ? "Approved. Open it under Past orders to pay." : "Approved. The shop has the order."); } });
  return (
    <Page title="Approvals" lead="Orders above the limit of the person who wrote them wait here.">
      {!refuse && <Failure error={send.error} />}{list.loading ? <Bones /> : list.error ? <Failure error={list.error} retry={list.retry} /> : !list.items.length ? <Card><Empty title="Nothing waits for you">Orders that need your approval appear here.</Empty></Card> : list.items.map((o) => { const mine = o.email === me.email, above = me.order_limit !== null && o.total.amount > me.order_limit.amount; return <Card key={o.id} title={`${o.number}, ${o.events[0]?.actor ?? o.email}`} actions={<b><Amount of={o.total} /></b>}><p className="soft">{moment(o.placed_at)}{o.po_number && `, PO ${o.po_number}`}, {METHOD[o.payment_method].toLowerCase()}</p><Lines of={o} />{mine ? <Note tone="wait">You wrote this order, so somebody else has to approve it.</Note> : <>{above && me.order_limit && <Note tone="wait">This is above your own limit of {format(me.order_limit)}. An admin can approve it. You can still refuse it.</Note>}<div className={ui.row}>{!above && <Button look="primary" busy={send.busy} onClick={() => void send.run(o.id, { decision: "approve", note: "" })}>Approve order</Button>}<Button onClick={() => { send.clear(); setNote(""); setRefuse(o); }}>Refuse</Button></div></>}</Card>; })}<More list={list} />
      {refuse && <Dialog title={`Refuse ${refuse.number}?`} open onClose={() => setRefuse(null)}><form className={ui.stack} onSubmit={(e) => { e.preventDefault(); if (note.trim()) void send.run(refuse.id, { decision: "reject", note: note.trim() }); }}><TextArea label="Tell the buyer why" maxLength={1000} value={note} onChange={(e) => setNote(e.target.value)} /><Failure error={send.error} /><div className={ui.dfoot}><Button onClick={() => setRefuse(null)}>Go back</Button><Button type="submit" look="danger" busy={send.busy} disabled={!note.trim()}>Refuse order</Button></div></form></Dialog>}
    </Page>
  );
}
export function Supply() {
  const list = useList(trade.supplyOrders()), [open, setOpen] = useState<SupplyOrder | null>(null);
  return (
    <Page title="Orders to send" lead="The shop sold these. You send them to its customer. Sent orders stay here for 30 days.">
      {list.loading ? <Bones /> : list.error ? <Failure error={list.error} retry={list.retry} /> : !list.items.length ? <Card><Empty title="Nothing to send">New orders appear here by themselves.</Empty></Card> : list.items.map((x) => <Card key={x.id} title={x.order_number} actions={x.state === "new" ? <Button look="primary" onClick={() => setOpen(x)} aria-label={`Mark as sent: ${x.order_number}`}><Icon name="truck" size={18} />Mark as sent</Button> : <Tag tone="ok">Sent</Tag>}><div className={s.supply}><ul className={s.dots}>{x.lines.map((l) => <li key={l.sku}><b className="num">{l.quantity}</b> {l.title} <span className="small soft">{l.sku}</span></li>)}</ul><AddressText of={x.ship_to} /></div><p className="small soft">Ordered: {moment(x.placed_at)}</p></Card>)}<More list={list} />
      {open && <SendSupply of={open} onClose={() => setOpen(null)} />}
    </Page>
  );
}
function SendSupply({ of, onClose }: { of: SupplyOrder; onClose: () => void }) {
  const say = useToast(), form = useForm({ carrier: "", tracking: "" }, (v) => ({ carrier: !v.carrier.trim() && "Type who carries it." })), send = useSend(trade.dispatchSupply, { refresh: ["/trade/supply/orders"], done: () => { say(`${of.order_number} is marked as sent.`); onClose(); } });
  return <Dialog title={`Send ${of.order_number}`} open onClose={onClose}><form className={ui.stack} noValidate onSubmit={form.submit((v) => void send.run(of.id, { carrier: v.carrier.trim(), tracking: v.tracking.trim() || null }))}><TextField label="Courier" maxLength={80} {...form.bind("carrier")} /><TextField label="Tracking number" optional maxLength={80} {...form.bind("tracking")} /><Failure error={send.error} /><Button type="submit" look="primary" busy={send.busy}>Mark as sent</Button></form></Dialog>;
}
