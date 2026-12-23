// SPDX-License-Identifier: AGPL-3.0-only
import type { Cart, CartLine, Quote } from "@lynerrum/client";
import * as shop from "@lynerrum/client/shop";
import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { Link } from "react-router";
import { keyOf, useSend } from "../lib/api";
import { isPincode } from "../lib/india";
import { snap } from "../lib/quantity";
import { Icon } from "../ui/icons";
import { Amount, Button, ButtonLink, cx, Empty, Failure, Load, Note, Picture, Proof, Quantity, TextField, ui, useTitle, type ProofRow } from "../ui/kit";
import { useCart, usePincode, useSetLine, useSetPincode } from "./context";
import s from "./store.module.css";

export default function CartPage() {
  useTitle("Cart");
  const cart = useCart();
  return (
    <main className={s.wrap}><h1 className={s.pagehead}>Cart</h1>
      <Load of={cart}>{(c) => c.lines.length ? <Full cart={c} /> : <div className={ui.panel}><Empty title="Your cart is empty" action={<ButtonLink look="primary" to="/search">See all products</ButtonLink>}>Prices and stock are checked again when you add something.</Empty></div>}</Load>
    </main>
  );
}
function Full({ cart }: { cart: Cart }) {
  const stuck = cart.problems.some((p) => p.variant_id !== null);
  return (
    <div className={s.cart}>
      <section className={ui.stack} aria-label="Products in your cart">
        <ul className={s.lines}>{cart.lines.map((l) => <Line key={l.variant_id} line={l} cart={cart} />)}</ul>
      </section>
      <aside className={cx(ui.panel, s.summary)} aria-label="Total">
        {cart.quote ? <Totals quote={cart.quote} place={cart.pincode} /> : <p>{stuck ? "Remove what is sold out to see your total." : cart.pincode ? `We have no price for delivery to ${cart.pincode}. Use another pincode.` : "The total cannot be worked out right now. Reload the page."}</p>}
        {!stuck && <Place cart={cart} />}
        <Coupon cart={cart} />
        {cart.problems.filter((p) => p.code === "rules_busy").map((p) => <Note key={p.code} tone="wait">{p.detail}</Note>)}
        {stuck && <Note tone="wait">Fix the marked products to go on.</Note>}
        {/* A full page load, so that only checkout runs under the wider payment policy. */}
        {stuck || !cart.quote ? <Button look="primary" wide disabled>Check out</Button> : <ButtonLink look="primary" wide to="/checkout" reloadDocument>Check out</ButtonLink>}
        <p className="small soft">No account needed. You can still change everything on the next page.</p>
      </aside>
    </div>
  );
}
function Line({ line: l, cart }: { line: CartLine; cart: Cart }) {
  const set = useSetLine(), [why, setWhy] = useState(""), priced = cart.quote?.lines.find((x) => x.variant_id === l.variant_id);
  const problem = cart.problems.find((p) => p.variant_id === l.variant_id), fits = snap(l.available, l.pack_size, l.available);
  return (
    <li className={cx(s.cartline, set.busy && s.stale)}>
      <Link to={`/p/${l.product_slug}?v=${encodeURIComponent(l.sku)}`} className={s.cartpic} tabIndex={-1} aria-hidden="true"><Picture media={l.image} /></Link>
      <div className={s.cartname}><Link to={`/p/${l.product_slug}?v=${encodeURIComponent(l.sku)}`}>{l.title}</Link><span className="small soft">{l.variant_title}</span>{priced && l.quantity > 1 && <span className="small soft"><Amount of={priced.unit} /> each</span>}</div>
      <b className={s.cartprice}>{priced ? <Amount of={priced.total} /> : "Not counted"}</b>
      <div className={s.cartedit}>
        <Quantity value={l.quantity} pack={l.pack_size} min={l.pack_size} available={Math.max(l.available, l.pack_size)} label={l.title} onChange={(n) => void set.run(l.variant_id, n)} onReason={setWhy} />
        <Button look="quiet" onClick={() => void set.run(l.variant_id, 0)} aria-label={`Remove ${l.title}`}><Icon name="trash" size={16} />Remove</Button>
      </div>
      {why && <p className={cx("small", s.cartnote)} role="status">{why}</p>}
      {problem && <div className={s.cartnote}><Note tone="bad" action={problem.code === "less_stock" && fits > 0 ? <Button busy={set.busy} onClick={() => void set.run(l.variant_id, fits)}>Take {fits}</Button> : <Button busy={set.busy} onClick={() => void set.run(l.variant_id, 0)}>Remove</Button>}>{problem.detail}</Note></div>}
      {Boolean(set.error) && !problem && <div className={s.cartnote}><Failure error={set.error} /></div>}
    </li>
  );
}
/** Delivery costs depend on the place, so the total is whole only when the cart knows it. */
function Place({ cart }: { cart: Cart }) {
  const [known, save] = usePincode(), [pin, setPin] = useState(cart.pincode ?? known), [edit, setEdit] = useState(false), send = useSetPincode(), asked = useRef(false), { run } = send;
  useEffect(() => { if (!asked.current && !cart.pincode && isPincode(known)) { asked.current = true; void run(known); } }, [cart.pincode, known, run]);
  if (cart.pincode && !edit) return <div className={cx(ui.row, ui.between)}><span>Delivery to <b className="num">{cart.pincode}</b></span><Button look="quiet" onClick={() => { setPin(cart.pincode ?? ""); setEdit(true); }}>Change</Button></div>;
  return (
    <form className={ui.stack} onSubmit={(e) => { e.preventDefault(); if (isPincode(pin)) void run(pin).then((c) => { if (c) { save(pin); setEdit(false); } }); }}>
      <div className={s.pin}><TextField label="Deliver to pincode" inputMode="numeric" autoComplete="postal-code" maxLength={6} value={pin} onChange={(e) => { setPin(e.target.value.replace(/\D/g, "")); send.clear(); }} /><Button type="submit" busy={send.busy} disabled={!isPincode(pin)}>Show cost</Button></div>
      <Failure error={send.error} />
    </form>
  );
}
/** The steps come from the server and add up to the total exactly. */
export function stepRows(quote: Pick<Quote, "steps" | "total" | "tax_inclusive" | "lines">): ProofRow[] {
  const many = quote.lines.length > 1;
  return [...quote.steps.filter((x) => x.amount.amount !== 0 || x.kind === "shipping").map((x) => {
    const line = many ? quote.lines.find((l) => l.variant_id === x.variant_id) : undefined;
    return { label: line ? `${x.label}: ${line.title}` : x.label, value: x.amount.amount === 0 ? "Free" : <Amount of={x.amount} /> };
  }), { label: quote.tax_inclusive ? "You pay, GST included" : "You pay", value: <Amount of={quote.total} />, sum: true }];
}
/** `place` is null while nobody has said where to deliver; then the cost of delivery is not known. */
export function Totals({ quote: q, open, place }: { quote: Quote; open?: boolean; place: string | null }) {
  return (
    <div className={ui.stack}>
      <dl className={s.totals}>
        <dt>Products</dt><dd><Amount of={q.subtotal} /></dd>
        {q.discount.amount !== 0 && <><dt>You save</dt><dd><Amount of={{ ...q.discount, amount: -Math.abs(q.discount.amount) }} /></dd></>}
        <dt>Delivery</dt><dd>{q.shipping.amount ? <Amount of={q.shipping} /> : place ? "Free" : "Type your pincode"}</dd>
        {!q.tax_inclusive && <><dt>GST</dt><dd><Amount of={q.tax} exact /></dd></>}
        <dt className={s.grand}>{place ? "Total" : "Before delivery"}</dt><dd className={s.grand}><Amount of={q.total} /></dd>
      </dl>
      {q.tax_inclusive && <p className="small soft">Includes <Amount of={q.tax} exact /> GST. Nothing is added later.</p>}
      <Proof title="How this total is made" rows={stepRows(q)} open={open ?? false} />
    </div>
  );
}
function Coupon({ cart }: { cart: Cart }) {
  const client = useQueryClient(), [code, setCode] = useState("");
  const send = useSend(shop.setCoupon, { done: (c) => { client.setQueryData(keyOf(shop.cart()), c); setCode(""); } });
  const problem = cart.problems.find((p) => p.code === "coupon_not_valid");
  if (cart.coupon) return <div className={ui.stack}><div className={cx(ui.row, ui.between)}><span>Coupon <b>{cart.coupon}</b></span><Button look="quiet" busy={send.busy} onClick={() => void send.run(null)}>Remove coupon</Button></div>{problem && <Note tone="wait">{problem.detail}</Note>}</div>;
  return (
    <details className={s.coupon}><summary>Add a coupon</summary>
      <form className={s.pin} onSubmit={(e) => { e.preventDefault(); if (code.trim()) void send.run(code.trim()); }}><TextField label="Coupon code" value={code} autoCapitalize="characters" onChange={(e) => { setCode(e.target.value.toUpperCase()); send.clear(); }} /><Button type="submit" busy={send.busy}>Use</Button></form>
      <Failure error={send.error} />
    </details>
  );
}
