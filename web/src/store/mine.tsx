// SPDX-License-Identifier: AGPL-3.0-only
// What a customer ordered here: all of it, what has not left yet, and what they may want again.
import type { Id, Order } from "@lynerrum/client";
import * as shop from "@lynerrum/client/shop";
import { useState, type ReactNode } from "react";
import { Link, useSearchParams } from "react-router";
import { useGet, useList } from "../lib/api";
import { date } from "../lib/dates";
import { BUYER } from "../lib/states";
import { Icon, type IconName } from "../ui/icons";
import { Amount, Bones, Button, ButtonLink, cx, Empty, Failure, More, Picture, Tag, ui, useToast } from "../ui/kit";
import { useCart, useSetLine } from "./context";
import s from "./store.module.css";

const SHOW = [["", "All orders"], ["waiting", "Not yet shipped"], ["again", "Buy again"]] as const;
/** Paid or waiting to be, and nothing of it has left. */
export const notShipped = (o: Pick<Order, "state" | "shipments">): boolean => (o.state === "payment_pending" || o.state === "awaiting_approval" || o.state === "paid" || o.state === "fulfilling") && o.shipments.length === 0;
export interface Bought { variant_id: Id; sku: string; title: string; quantity: number; last: string }
/** Each product once, the latest first. An order that ended without goods does not count. */
export function boughtBefore(orders: readonly Pick<Order, "state" | "lines" | "placed_at">[]): Bought[] {
  const all = new Map<Id, Bought>();
  for (const o of [...orders].sort((a, b) => b.placed_at.localeCompare(a.placed_at))) if (o.state !== "expired" && o.state !== "cancelled") for (const l of o.lines) if (!all.has(l.variant_id)) all.set(l.variant_id, { variant_id: l.variant_id, sku: l.sku, title: l.title, quantity: l.quantity, last: o.placed_at });
  return [...all.values()];
}
/** An order keeps names and prices, not pictures, so the shop is asked for the product as it is now. */
const useNow = (sku: string) => useGet(shop.products({ q: sku, limit: 1 }), { stale: 600_000 }).data?.items[0];

export function Orders() {
  const list = useList(shop.myOrders()), [params] = useSearchParams(), show = params.get("show") ?? "";
  const waiting = list.items.filter(notShipped), again = boughtBefore(list.items), orders = show === "waiting" ? waiting : list.items;
  return (
    <>
      <nav className={ui.tabs} aria-label="Which orders">{SHOW.map(([key, label]) => <Link key={key} to={key ? `/account?show=${key}` : "/account"} aria-current={show === key ? "page" : undefined}>{label}{key === "waiting" && waiting.length > 0 && <span className="num"> {waiting.length}</span>}</Link>)}</nav>
      {list.loading ? <Bones /> : list.error ? <Failure error={list.error} retry={list.retry} />
        : !list.items.length ? <div className={ui.panel}><Empty of="parcel" title="No orders yet" action={<ButtonLink look="primary" to="/search">See all products</ButtonLink>}>Orders you place with this email appear here, also those without signing in.</Empty></div>
          : show === "again" ? <Again of={again} />
            : orders.length ? orders.map((o) => <Card key={o.id} of={o} />)
              : <div className={ui.panel}><Empty of="done" title="Everything has left" action={<ButtonLink to="/account">See all orders</ButtonLink>}>Nothing you ordered is still waiting to be sent.</Empty></div>}
      {list.more && <div className={ui.row}><More list={list} /><span className="small soft">Older orders come after these.</span></div>}
    </>
  );
}
function Card({ of: o }: { of: Order }) {
  const [tone, state] = BUYER[o.state], to = `/orders/${encodeURIComponent(o.number)}`, sent = o.shipments.at(-1), more = o.lines.length - 3;
  const when = sent?.delivered_at ? `Delivered on ${date(sent.delivered_at)}` : sent ? `Left on ${date(sent.dispatched_at)} with ${sent.carrier}` : null;
  return (
    <article className={cx(ui.panel, s.ordercard)} aria-label={`Order ${o.number}`}>
      <dl className={s.orderfacts}><div><dt>Placed</dt><dd>{date(o.placed_at)}</dd></div><div><dt>Total</dt><dd><Amount of={o.total} /></dd></div><div><dt>Sent to</dt><dd>{o.shipping.name}</dd></div><div><dt>Order</dt><dd><Link to={to}>{o.number}</Link></dd></div></dl>
      <div className={s.orderbody}>
        <div className={ui.stack}><div className={ui.row}><h2>{when ?? state}</h2>{when && <Tag tone={tone}>{state}</Tag>}</div>
          <ul className={s.bought}>{o.lines.slice(0, 3).map((l) => <Line key={l.variant_id} sku={l.sku} title={l.title} note={`Quantity ${l.quantity}`} />)}</ul>
          {more > 0 && <Link to={to}>And {more} more {more === 1 ? "product" : "products"}</Link>}</div>
        <div className={s.orderacts}><ButtonLink to={to} look="primary">{sent && !sent.delivered_at ? "Track parcel" : "See order"}</ButtonLink>{o.state === "completed" && <ButtonLink to={to}>Return items</ButtonLink>}{o.lines.length > 0 && <Repeat of={o.lines} />}</div>
      </div>
    </article>
  );
}
function Line({ sku, title, note, children }: { sku: string; title: string; note: string; children?: ReactNode }) {
  const now = useNow(sku);
  return <li><span className={s.thumb} aria-hidden="true"><Picture media={now?.image} /></span><div>{now ? <Link to={`/p/${now.slug}`}>{title}</Link> : title}<p className="small soft">{note}</p></div>{children}</li>;
}
/** Adds the same products to what is in the cart. The cart then says what is sold out or costs something else now. */
function Repeat({ of: lines, label = "Buy again", icon = "returns" }: { of: readonly { variant_id: Id; quantity: number }[]; label?: string; icon?: IconName }) {
  const say = useToast(), set = useSetLine(), cart = useCart().data, [busy, setBusy] = useState(false);
  const all = async () => {
    setBusy(true); let done = 0;
    for (const l of lines) if (await set.run(l.variant_id, l.quantity + (cart?.lines.find((x) => x.variant_id === l.variant_id)?.quantity ?? 0))) done++;
    setBusy(false);
    if (done === lines.length) say(done === 1 ? "It is in your cart." : `${done} products are in your cart.`); else if (done) say(`${done} of ${lines.length} products are in your cart. The others cannot be bought now.`);
  };
  return <><Button busy={busy} onClick={() => void all()}>{!busy && <Icon name={icon} size={18} />}{label}</Button><Failure error={set.error} /></>;
}
function Again({ of: all }: { of: Bought[] }) {
  const [shown, setShown] = useState(12);
  return (
    <div className={cx(ui.panel, s.again)}><ul className={s.bought}>{all.slice(0, shown).map((b) => <Line key={b.variant_id} sku={b.sku} title={b.title} note={`Last bought ${date(b.last)}`}><Repeat of={[b]} label="Add to cart" icon="cart" /></Line>)}</ul>
      {all.length > shown && <Button look="quiet" onClick={() => setShown((n) => n + 12)}>Show more products</Button>}</div>
  );
}
