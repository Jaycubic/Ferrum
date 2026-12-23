// SPDX-License-Identifier: AGPL-3.0-only
// Guest checkout on one page. What the buyer typed stays, whatever the server answers.
import { mayRepeat, ProblemError, type Cart, type CheckoutRequest, type CheckoutResult, type Money, type PaymentMethod, type Quote } from "@lynerrum/client";
import * as shop from "@lynerrum/client/shop";
import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { useNavigate } from "react-router";
import { keyOf, useGet, useSend } from "../lib/api";
import { shortDate, weekday } from "../lib/dates";
import { isEmail, isGstin, isPincode } from "../lib/india";
import { format } from "../lib/money";
import { hasCode, isStatus } from "../lib/problem";
import { METHOD } from "../lib/states";
import { AddressFields, blankAddress, checkAddress, toAddress } from "../ui/address";
import { Icon } from "../ui/icons";
import { Amount, Button, ButtonLink, Check, cx, Empty, Failure, Load, Note, Picture, TextField, ui, useForm, useTitle } from "../ui/kit";
import { Totals } from "./cart";
import { useCart, usePincode, useSetPincode, useShop } from "./context";
import { useNext } from "./pay";
import s from "./store.module.css";

export default function Checkout() {
  useTitle("Checkout");
  const cart = useCart(), [paying, setPaying] = useState(false);
  return (
    <main className={s.wrap}><h1 className={s.pagehead}>Checkout</h1>
      <Load of={cart}>{(c) => (c.quote && c.lines.length) || paying ? <Form quote={c.quote} onPaying={setPaying} /> : <Empty title="There is nothing to check out" action={<ButtonLink look="primary" to="/search">See all products</ButtonLink>}>Your cart is empty.</Empty>}</Load>
    </main>
  );
}
const HINT: Record<PaymentMethod, string> = { razorpay: "Razorpay opens over this page.", test: "No money moves. For trying out the shop.", cod: "Pay the courier in cash or by UPI at your door.", credit: "Put it on your organisation's account." };

function Form({ quote, onPaying }: { quote: Quote | null; onPaying: (on: boolean) => void }) {
  const { payment_methods } = useShop(), [pin, setPin] = usePincode(), client = useQueryClient(), cart = useCart(), go = useNavigate();
  const [other, setOther] = useState(false), [risen, setRisen] = useState<Money | null>(null);
  const [method, setMethod] = useState<PaymentMethod | "">(payment_methods.length === 1 ? payment_methods[0] ?? "" : "");
  const ship = useForm({ ...blankAddress, pincode: pin }, checkAddress), bill = useForm(blankAddress, checkAddress);
  const about = useForm({ email: "", gstin: "" }, (v) => ({ email: !isEmail(v.email.trim()) && "Type an email address, such as name@example.com.", gstin: v.gstin.trim() !== "" && !isGstin(v.gstin.trim()) && "This GSTIN does not pass its check. Compare it with your certificate." }));
  const place = useGet(isPincode(ship.values.pincode) ? shop.delivery(ship.values.pincode) : null, { stale: 600_000 });
  const next = useNext(), seen = useRef<Money | null>(quote?.total ?? null), form = useRef<HTMLFormElement>(null), [tried, setTried] = useState(false);
  // The order is placed and only the payment is missing. The same request again gives the same order.
  const [held, setHeld] = useState<CheckoutRequest | null>(null), last = useRef<CheckoutRequest | null>(null), locate = useSetPincode(), { run: tell, busy: telling } = locate, told = useRef("");
  const refreshed = () => client.invalidateQueries({ queryKey: keyOf(shop.cart()) });
  const send = useSend(shop.checkout, {
    done: (r: CheckoutResult) => { onPaying(true); void next(r); },
    failed: (error) => {
      if (hasCode(error, "gateway_unavailable")) { onPaying(true); setHeld(last.current); return; }
      if (hasCode(error, "price_changed")) {
        setRisen(seen.current);
        const now = (error as ProblemError).problem.quote;
        if (now) client.setQueryData<Cart>(keyOf(shop.cart()), (old) => old && { ...old, quote: now });
      }
      if (isStatus(error, 409)) void refreshed();
    },
  });
  const methods = payment_methods.filter((m) => m !== "cod" || place.data?.cash_on_delivery !== false);
  const chosen = method && methods.includes(method) ? method : "", unreachable = isStatus(place.error, 404);
  useEffect(() => { if (isPincode(ship.values.pincode) && place.data) setPin(ship.values.pincode); }, [ship.values.pincode, place.data, setPin]);
  // The total on the button must have the delivery cost of this address, not of an earlier one.
  const pincode = ship.values.pincode, placed = cart.data?.pincode === pincode;
  useEffect(() => {
    // Once for each pincode: a refusal must not be repeated in a circle.
    if (!isPincode(pincode) || !place.data || placed || telling || told.current === pincode) return;
    told.current = pincode; void tell(pincode);
  }, [pincode, place.data, placed, telling, tell]);
  const stock = cart.data?.problems.filter((p) => p.variant_id) ?? [];

  const order = () => {
    if (!quote || !chosen) return;
    seen.current = quote.total; setRisen(null);
    const shipping = toAddress(ship.values);
    const next: CheckoutRequest = { email: about.values.email.trim(), shipping, billing: other ? toAddress(bill.values) : null, gstin: about.values.gstin.trim() || null, payment_method: chosen, expected_total: quote.total, quote };
    // The cart gets a new quote now and then. After a lost answer the old one must go out again,
    // or the server sees another request and not a repeat of this one.
    const plain = (r: CheckoutRequest) => JSON.stringify({ ...r, quote: null, expected_total: r.expected_total.amount });
    if (!(last.current && mayRepeat(send.error) && plain(last.current) === plain(next))) last.current = next;
    void send.run(last.current);
  };
  const all = () => {
    setTried(true);
    const ok = [about, ship, ...(other ? [bill] : [])].map((f, i) => { let passed = false; f.submit(() => { passed = true; })({ preventDefault() {}, currentTarget: i === 0 ? form.current : null } as never); return passed; });
    if (ok.every(Boolean) && chosen && !unreachable && quote && placed && !stock.length) order();
    else requestAnimationFrame(() => (form.current?.querySelector<HTMLElement>("[aria-invalid=true]") ?? form.current?.querySelector<HTMLElement>("[data-pay] input"))?.focus());
  };
  if (held) return (
    <section className={cx(ui.panel, ui.pad, ui.stack, s.narrow)} role="status"><h2 className={ui.h2}>Your order is placed, but not paid</h2><p>The payment service does not answer at the moment. Nothing was charged. We keep your products for a short time, so try again now. It does not order twice.</p>
      {!hasCode(send.error, "gateway_unavailable") && <Failure error={send.error} />}
      <div><Button look="primary" busy={send.busy} onClick={() => void send.run(held)}>Try to pay {format(held.expected_total)}</Button></div>
    </section>
  );
  return (
    <form ref={form} className={s.cart} noValidate onSubmit={(e) => { e.preventDefault(); all(); }}>
      <div className={cx(ui.stack, s.sections)}>
        {quote && <details className={s.peek}><summary><span>Your order, {quote.lines.reduce((n, l) => n + l.quantity, 0)} {quote.lines.length === 1 && quote.lines[0]?.quantity === 1 ? "item" : "items"}</span><b><Amount of={quote.total} /></b><Icon name="down" size={16} /></summary><ul>{quote.lines.map((l) => <li key={l.variant_id}><span>{l.quantity} × {l.title}</span><Amount of={l.total} /></li>)}</ul></details>}
        <section><h2>Contact</h2><TextField label="Email" type="email" inputMode="email" autoComplete="email" hint="Your receipt and tracking link go here." {...about.bind("email")} /></section>
        <section><h2>Delivery</h2><AddressFields form={ship} />
          <div role="status">{unreachable ? <Note tone="bad">No courier delivers to {ship.values.pincode}. Use another address.</Note> : place.data && <p className={s.arrive}><Icon name="truck" /><span><b>Arrives {weekday(place.data.earliest)} to {shortDate(place.data.latest)}</b><br /><span className="small soft">{place.data.source}</span></span></p>}</div>
        </section>
        <section><h2>Bill</h2>
          <Check label="Bill to a different address" checked={other} onChange={(e) => setOther(e.target.checked)} />
          {other && <AddressFields form={bill} section="billing" />}
          <TextField label="GSTIN" optional autoCapitalize="characters" maxLength={15} hint="For businesses that claim input tax." {...about.bind("gstin")} onChange={(e) => about.set("gstin", e.target.value.toUpperCase())} />
        </section>
        <section data-pay><h2 id="pay">Payment</h2>
          <div role="radiogroup" aria-labelledby="pay" className={s.methods}>{methods.map((m) => <label key={m}><input type="radio" name="method" checked={chosen === m} onChange={() => setMethod(m)} /><span><b>{METHOD[m]}</b><small>{HINT[m]}</small></span></label>)}</div>
          {payment_methods.includes("cod") && place.data?.cash_on_delivery === false && <p className="small soft">Cash on delivery is not offered for {ship.values.pincode}.</p>}
          {tried && !chosen && <p className={ui.bad}><Icon name="alert" size={16} />Choose how you want to pay.</p>}
        </section>
      </div>
      <aside className={cx(ui.panel, s.summary)} aria-label="Your order">
        <h2 className={ui.h2}>Your order</h2>
        <ul className={s.mini}>{cart.data?.lines.map((l) => <li key={l.variant_id}><span className={s.thumb}><Picture media={l.image} /></span><span>{l.title}<br /><span className="small soft">{[l.variant_title, `quantity ${l.quantity}`].filter(Boolean).join(", ")}</span></span></li>)}</ul>
        {quote && <Totals quote={quote} place={cart.data?.pincode ?? null} />}
        <Failure error={locate.error} retry={() => void tell(pincode)} />
        {risen && quote && quote.total.amount === risen.amount && <Note tone="wait">The price was checked again and is still {format(risen)}. Nothing was charged. Press the button once more.</Note>}
        {risen && quote && quote.total.amount !== risen.amount && <Note tone="wait">The total changed from {format(risen)} to <b>{format(quote.total)}</b> while you were here. Nothing was charged. Order again to accept the new total.</Note>}
        {stock.map((p) => <Note key={p.variant_id} tone="bad">{p.detail}</Note>)}
        {stock.length > 0 && <Button onClick={() => void go("/cart")}>Change the cart</Button>}
        {!hasCode(send.error, "price_changed") && !(hasCode(send.error, "out_of_stock") && stock.length) && <Failure error={send.error} />}
        <Button type="submit" look="primary" wide busy={send.busy} disabled={!quote || stock.length > 0 || telling}>{!quote || !placed ? chosen === "cod" || chosen === "credit" || !chosen ? "Order" : "Pay" : chosen === "cod" || chosen === "credit" ? `Order for ${format(quote.total)}` : `Pay ${format(quote.total)}`}</Button>
        <p className="small soft">By ordering you accept the shop's <a href="/legal/returns" target="_blank" rel="noreferrer">return rules</a>. You can cancel until the parcel leaves.</p>
      </aside>
      <span className="sr" role="status">{send.busy ? "Sending your order" : ""}</span>
      <Amounts total={quote?.total ?? null} />
    </form>
  );
}
/** Tells a screen reader when the total moves. */
const Amounts = ({ total }: { total: Money | null }) => <span className="sr" aria-live="polite">{total && <>Total <Amount of={total} /></>}</span>;
