// SPDX-License-Identifier: AGPL-3.0-only
import type { DeliveryPromise, ShopProduct, ShopVariant } from "@lynerrum/client";
import * as shop from "@lynerrum/client/shop";
import { useState } from "react";
import { Link, useParams, useSearchParams } from "react-router";
import { useGet, useList, useSend } from "../lib/api";
import { ago, date, shortDate, weekday } from "../lib/dates";
import { isPincode } from "../lib/india";
import { explain, hasCode, isStatus } from "../lib/problem";
import { times } from "../lib/money";
import { nextTier, unitAt } from "../lib/quantity";
import { Icon } from "../ui/icons";
import { Amount, Blocks, Bone, Button, ButtonLink, cx, Dialog, Failure, KeyValues, Load, More, Note, Picture, Proof, Quantity, Stars, Tag, TextArea, TextField, ui, useForm, useTitle, useToast } from "../ui/kit";
import { useCart, usePincode, useSetLine, useShop } from "./context";
import { Lost } from "./lost";
import { Lowest, Tile } from "./tile";
import s from "./store.module.css";

export default function ProductPage() {
  const { slug = "" } = useParams(), product = useGet(shop.product(slug), { stale: 20_000 });
  return <Load of={product} bones={<ProductBones />} gone={(error) => isStatus(error, 404) ? <Lost /> : <main className={s.wrap}><Failure error={error} retry={() => void product.refetch()} /></main>}>{(p) => <Product key={p.id} of={p} />}</Load>;
}
const ProductBones = () => <main className={cx(s.wrap, s.product)} aria-busy="true" data-waiting><Bone h="30rem" /><div className={ui.stack}><Bone h="2rem" /><Bone w="60%" /><Bone h="8rem" /></div><Bone h="24rem" /></main>;

function Product({ of: p }: { of: ShopProduct }) {
  useTitle(p.title);
  const [params, setParams] = useSearchParams(), shown = p.variants.filter((v) => v.active);
  const variant = shown.find((v) => v.sku === params.get("v")) ?? shown.find((v) => v.stock.available >= v.pack_size) ?? shown[0];
  const choose = (v: ShopVariant) => setParams({ v: v.sku }, { replace: true, preventScrollReset: true });
  const { categories } = useShop(), cat = categories.find((c) => p.category_ids.includes(c.id) && c.parent_id) ?? categories.find((c) => p.category_ids.includes(c.id));
  const facts: [string, string | null][] = [...p.attributes, ["Weight", variant?.weight_grams ? weight(variant.weight_grams) : null]];
  return (
    <main className={s.wrap}>
      {cat && <p className={cx("small", s.crumb)}><Link to={`/c/${cat.slug}`}><Icon name="left" size={14} />{cat.name}</Link></p>}
      <div className={s.product}>
        <Gallery media={p.media} />
        <div className={cx(ui.stack, ui.loose, s.name)}>
          <div className={cx(ui.stack, ui.tight)}><h1>{p.title}</h1>{p.brand && <p className="soft">{p.brand}</p>}{p.rating && p.rating.count > 0 && <a className={s.rate} href="#reviews"><Stars rating={p.rating} /></a>}</div>
          {variant && shown.length > 1 && <Variants all={shown} now={variant} onChoose={choose} />}
        </div>
        {variant ? <Buy key={variant.id} product={p} variant={variant} /> : <aside className={cx(ui.panel, s.buy)}><p>This product is not on sale now.</p></aside>}
        <div className={cx(ui.stack, ui.loose, s.details)}>
          <Blocks blocks={p.description} />
          <section className={cx(ui.stack, ui.tight)}><h2 className={s.small2}>Details</h2><KeyValues rows={facts} /></section>
          <section className={cx(ui.stack, ui.tight)}><h2 className={s.small2}>Seller and origin</h2><KeyValues rows={[["Made in", p.country_of_origin], ["Maker", p.maker], ["Sold by", <SellerName key="s" />], ["Product code", variant?.sku], ["HSN code", p.hsn]]} /></section>
        </div>
      </div>
      <Reviews slug={p.slug} rating={p.rating} />
      {p.related.length > 0 && <section className={s.band}><div className={s.bandhead}><h2>Goes well with this</h2></div><ul className={cx(s.tiles, s.four)}>{p.related.slice(0, 4).map((r) => <Tile key={r.id} of={r} />)}</ul></section>}
    </main>
  );
}
const weight = (g: number) => g < 1000 ? `${g} g` : `${Math.floor(g / 1000)}${g % 1000 ? `.${String(g % 1000).padStart(3, "0").replace(/0+$/, "")}` : ""} kg`;
const SellerName = () => { const { legal } = useShop(); return <Link to="/legal/seller">{legal.business_name}</Link>; };

function Gallery({ media }: { media: ShopProduct["media"] }) {
  const [at, setAt] = useState(0), [large, setLarge] = useState(false), many = media.length > 1, now = media[at] ?? media[0] ?? null;
  const step = (by: number) => setAt((i) => (i + by + media.length) % media.length);
  const Turn = () => many && <><button type="button" className={s.turn} aria-label="Previous picture" onClick={() => step(-1)}><Icon name="left" /></button><button type="button" className={cx(s.turn, s.turnnext)} aria-label="Next picture" onClick={() => step(1)}><Icon name="right" /></button><span className={cx(s.count, "num")} role="status"><span className="sr">Picture </span>{at + 1} / {media.length}</span></>;
  return (
    <div className={cx(s.gallery, many && s.many)}>
      {many && <ul className={s.thumbs}>{media.map((m, i) => <li key={m.id}><button type="button" aria-label={`Picture ${i + 1} of ${media.length}: ${m.alt}`} aria-pressed={i === at} onClick={() => setAt(i)}><img src={m.url} alt="" width={72} height={72} loading="lazy" /></button></li>)}</ul>}
      <div className={s.big}><Picture media={now} eager />{now && <button type="button" className={s.enlarge} aria-label="See the picture larger" onClick={() => setLarge(true)}><span><Icon name="plus" size={16} />Larger</span></button>}{Turn()}</div>
      <Dialog title={now?.alt ?? ""} open={large} onClose={() => setLarge(false)} wide><div className={s.large}><Picture media={now} eager />{Turn()}</div></Dialog>
    </div>
  );
}

function Variants({ all, now, onChoose }: { all: ShopVariant[]; now: ShopVariant; onChoose: (v: ShopVariant) => void }) {
  const names = [...new Set(all.flatMap((v) => Object.keys(v.options)))];
  return <>{names.map((name) => (
    <fieldset key={name} className={s.options}><legend>{name}: <span className="soft">{now.options[name]}</span></legend>
      {[...new Set(all.map((v) => v.options[name]).filter((x): x is string => !!x))].map((value) => {
        // The variant that keeps the other choices, or else the first one with this value.
        const target = all.find((v) => v.options[name] === value && names.every((n) => n === name || v.options[n] === now.options[n])) ?? all.find((v) => v.options[name] === value);
        const none = !target || target.stock.available < target.pack_size;
        return <label key={value} className={cx(none && s.none)}><input type="radio" name={name} checked={now.options[name] === value} onChange={() => target && onChoose(target)} />{value}{none && <span className="sr">, out of stock</span>}</label>;
      })}</fieldset>
  ))}</>;
}

function Buy({ product, variant: v }: { product: ShopProduct; variant: ShopVariant }) {
  const [quantity, setQuantity] = useState(v.pack_size), [why, setWhy] = useState(""), [pin, setPin] = usePincode();
  const cart = useCart(), inCart = cart.data?.lines.find((l) => l.variant_id === v.id)?.quantity ?? 0, say = useToast();
  const add = useSetLine(() => say(`${product.title} is in your cart.`));
  const place = useGet(isPincode(pin) ? shop.delivery(pin) : null, { stale: 600_000 });
  // Checkout arrives as a page of its own, so the address changes for real.
  const now = useSetLine(() => window.location.assign("/checkout")), others = cart.data?.lines.filter((l) => l.variant_id !== v.id).length ?? 0;
  const left = v.stock.available - inCart, sold = v.stock.available < v.pack_size;
  const unit = unitAt(v.tiers, quantity) ?? v.price, goods = times(unit, quantity), promise = place.data;
  const freight = promise ? (promise.free_above && goods.amount >= promise.free_above.amount ? { ...promise.cost, amount: 0 } : promise.cost) : null;
  const next = nextTier(v.tiers, quantity);
  return (
    <aside className={cx(ui.panel, s.buy)} aria-label="Buy">
      <div><p className={s.price}><Amount of={unit} />{v.pack_size > 1 && <span className={s.each}> each</span>}</p><Lowest price={v.price} lowest={v.lowest_30_days} /></div>
      <Proof key={promise ? "with" : "without"} title={promise ? "What you pay in full" : "Why this price"} open={promise !== undefined} rows={[
        { label: quantity > 1 ? `${quantity} at this price` : "Price today", value: <Amount of={goods} /> },
        ...(v.lowest_30_days && v.lowest_30_days.amount > v.price.amount ? [{ label: "Below the 30-day lowest by", value: <Amount of={{ ...v.price, amount: (v.lowest_30_days.amount - v.price.amount) * quantity }} /> }] : []),
        ...(promise && freight ? [{ label: `Delivery to ${promise.pincode}`, value: freight.amount ? <Amount of={freight} /> : "Free" }, { label: "You pay", value: <Amount of={{ ...goods, amount: goods.amount + freight.amount }} />, sum: true }] : []),
      ]}>{!promise && "Type your pincode below to add delivery to this."}</Proof>
      <Delivery pin={pin} onPin={setPin} promise={promise} error={place.error} busy={place.isFetching} />
      <div>{sold ? <Tag tone="stop">Out of stock</Tag> : <Tag tone="ok">{v.stock.available < 10 ? `Only ${v.stock.available} left` : `${v.stock.available.toLocaleString("en-IN")} available`}</Tag>} <span className="small soft">Counted {ago(v.stock.counted_at)}</span></div>
      {!sold && left < v.pack_size ? <Note tone="wait">Your cart already holds all {inCart} that are left.</Note> : !sold && (
        <div className={cx(ui.stack, ui.tight)}>
          <div className={cx(ui.row, ui.between)}><span className={ui.label}>Quantity{v.pack_size > 1 && <span className={ui.opt}>, in packs of {v.pack_size}</span>}</span><Quantity value={quantity} pack={v.pack_size} min={v.pack_size} available={left} label={product.title} onChange={setQuantity} onReason={setWhy} /></div>
          {why && <p className="small" role="status">{why}</p>}
          {next && next.min_quantity <= v.stock.available && <p className="small soft"><Amount of={next.unit} /> each from {next.min_quantity}</p>}
        </div>
      )}
      <Failure error={add.error ?? now.error} />
      <Button look="primary" wide busy={add.busy} disabled={sold || left < v.pack_size} onClick={() => void add.run(v.id, inCart + quantity)}>{sold ? "Out of stock" : <><Icon name="cart" size={18} />Add to cart</>}</Button>
      {!sold && left >= v.pack_size && <Button wide busy={now.busy} onClick={() => void now.run(v.id, inCart + quantity)}>Buy now</Button>}
      {inCart > 0 && <ButtonLink wide to="/cart">Go to cart, {inCart} inside</ButtonLink>}
      <p className="small soft">{others > 0 ? `“Buy now” also takes the ${others === 1 ? "other product" : `${others} other products`} in your cart. ` : ""}You do not need an account to buy.</p>
    </aside>
  );
}
function Delivery({ pin, onPin, promise, error, busy }: { pin: string; onPin: (p: string) => void; promise: DeliveryPromise | undefined; error: unknown; busy: boolean }) {
  const [text, setText] = useState(pin), [bad, setBad] = useState("");
  return (
    <div className={cx(ui.stack, ui.tight)}>
      <form className={s.pin} onSubmit={(e) => { e.preventDefault(); if (isPincode(text)) { setBad(""); onPin(text); } else setBad("A pincode has 6 digits."); }}>
        <TextField label="Deliver to pincode" inputMode="numeric" maxLength={6} autoComplete="postal-code" value={text} error={bad || undefined} onChange={(e) => setText(e.target.value.replace(/\D/g, ""))} /><Button type="submit" busy={busy}>Check</Button>
      </form>
      <div role="status">{promise ? <><p className="strong">Arrives {weekday(promise.earliest)}{promise.latest !== promise.earliest && ` to ${shortDate(promise.latest)}`}</p><p className="small soft">{promise.source}. {promise.cash_on_delivery ? "Cash on delivery is possible." : "No cash on delivery here."}</p></>
        : error ? <p className={ui.bad}>{isStatus(error, 404) ? "We cannot deliver to this pincode. Try another address." : explain(error)}</p> : null}</div>
    </div>
  );
}

function Reviews({ slug, rating }: { slug: string; rating: ShopProduct["rating"] }) {
  const list = useList(shop.reviews(slug)), [writing, setWriting] = useState(false);
  return (
    <section id="reviews" className={cx(s.band, s.reviews)}>
      <div className={cx(ui.stack, ui.tight)}><h2>What buyers say</h2>{rating && rating.count > 0 ? <p className={s.score}><b className="num">{Math.floor(rating.average_tenths / 10)}.{rating.average_tenths % 10}</b> out of 5, from {rating.count} people who bought it</p> : <p className="soft">No reviews yet. Only people who bought it can write one.</p>}
        <div><Button onClick={() => setWriting(true)}>Write a review</Button></div></div>
      <div className={ui.stack}>
        {list.error && <Failure error={list.error} retry={list.retry} />}
        <ul className={s.said}>{list.items.map((r) => <li key={r.id}><p className={s.saidhead}><span className={s.marks} role="img" aria-label={`${r.rating} out of 5`}>{[1, 2, 3, 4, 5].map((n) => <i key={n} data-on={n <= r.rating || undefined} />)}</span><b>{r.title}</b></p><p>{r.text}</p><p className="small soft">{r.author}, {date(r.created_at)}{r.verified_purchase && ". Bought it here"}</p>{r.reply && <p className={s.reply}><b>The shop answers:</b> {r.reply}</p>}</li>)}</ul>
        <More list={list} />
      </div>
      {writing && <WriteReview slug={slug} onClose={() => setWriting(false)} />}
    </section>
  );
}
function WriteReview({ slug, onClose }: { slug: string; onClose: () => void }) {
  const say = useToast(), form = useForm({ rating: "", title: "", text: "" }, (v) => ({ rating: !v.rating && "Choose from 1 to 5.", title: !v.title.trim() && "Type a short title.", text: v.text.trim().length < 10 && "Write at least 10 letters." }));
  const send = useSend(shop.addReview, { refresh: ["/shop/me/reviews"], done: () => { say("Thank you. The shop reads it before it appears."); onClose(); } });
  if (isStatus(send.error, 401)) return <Dialog title="Sign in to write a review" open onClose={onClose}><p>Only people who bought this can review it, so we need to know your orders.</p><ButtonLink look="primary" to={`/sign-in?next=${encodeURIComponent(`/p/${slug}`)}`}>Sign in with email</ButtonLink></Dialog>;
  return (
    <Dialog title="Write a review" open onClose={onClose}>
      <form className={ui.stack} noValidate onSubmit={form.submit((v) => void send.run(slug, { rating: Number(v.rating), title: v.title.trim(), text: v.text.trim() }))}>
        <fieldset className={s.options}><legend>Your rating</legend>{["1", "2", "3", "4", "5"].map((n) => <label key={n}><input type="radio" name="rating" checked={form.values.rating === n} aria-invalid={form.errors.rating ? true : undefined} onChange={() => form.set("rating", n)} />{n}<span className="sr"> out of 5</span></label>)}{form.errors.rating && <p className={ui.bad}>{form.errors.rating}</p>}</fieldset>
        <TextField label="Title" maxLength={100} {...form.bind("title")} />
        <TextArea label="What should others know?" maxLength={4000} {...form.bind("text")} />
        {hasCode(send.error, "not_delivered") ? <Note tone="wait">Only people who received this product from us can write about it. Has it just arrived? Try again tomorrow.</Note> : hasCode(send.error, "already_reviewed") ? <Note tone="wait">You have written about this product already. <Link to="/account/reviews">See your reviews</Link></Note> : <Failure error={send.error} />}
        <Button type="submit" look="primary" busy={send.busy}>Send review</Button>
      </form>
    </Dialog>
  );
}
