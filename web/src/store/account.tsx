// SPDX-License-Identifier: AGPL-3.0-only
import type { Address, Id, Me } from "@lynerrum/client";
import * as shop from "@lynerrum/client/shop";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Link, Navigate, NavLink, useNavigate, useParams, useSearchParams } from "react-router";
import { api, keyOf, useGet, useSend } from "../lib/api";
import { forget, useSessionEnd, useSignOut } from "../lib/session";
import { date, isoDay } from "../lib/dates";
import { isPhone } from "../lib/india";
import { isStatus } from "../lib/problem";
import { REVIEW, REVIEW_REASON } from "../lib/states";
import { AddressFields, AddressText, blankAddress, checkAddress, toAddress, toForm } from "../ui/address";
import { ShopGate } from "../ui/gate";
import { BackToSignIn, GoogleReturn } from "../ui/google";
import { Icon, type IconName } from "../ui/icons";
import { Button, Check, Confirm, cx, Dialog, Empty, Failure, Load, Note, Tag, TextField, ui, useDownload, useForm, useTitle, useToast } from "../ui/kit";
import { CodeSignIn } from "../ui/signin";
import { useShop } from "./context";
import { Lost } from "./lost";
import { Orders } from "./mine";
import s from "./store.module.css";

/** Only a path inside this shop, so a link cannot send someone elsewhere after sign-in. */
export const innerPath = (next: string | null): string => (next && /^\/(?![/\\])/.test(next) ? next : "/account");
const POINTS = ["Follow every parcel", "Buy the same things again", "Cancel or send something back"];
/** The shop's logo, or its name, on the coloured half of a sign-in page. */
const Brand = () => { const { logo, name } = useShop(); return <>{logo && <img src={logo.url} alt="" width={logo.width} height={logo.height} />}<span>{name}</span></>; };
const SAYS = "Your orders, returns and addresses in one place.";
export function SignIn() {
  const info = useShop(), [params] = useSearchParams(), go = useNavigate(), to = innerPath(params.get("next"));
  return (
    <ShopGate name={<Brand />} says={SAYS} points={POINTS} title="Sign in">
      <CodeSignIn {...(info.sign_in.google ? { google: to } : {})} onDone={() => void go(to, { replace: true })}><p className="soft">New here? The same form opens an account for you. There is no password to remember.</p></CodeSignIn>
      <p className="small soft">You can also buy without an account, and <Link to="/track">track an order</Link> with its number.</p>
    </ShopGate>
  );
}
export function GoogleSignInReturn() {
  const client = useQueryClient(), go = useNavigate();
  return (
    <ShopGate name={<Brand />} says={SAYS} points={POINTS} title="Sign in with Google">
      <GoogleReturn mailed make={shop.signInWithGoogle} retry={() => shop.startGoogle("/account")} back={<BackToSignIn to="/sign-in" />} done={(x) => { client.setQueryData(keyOf(shop.me()), x.customer); const to = innerPath(x.return_to); /* Trade is a page of its own, outside this router. */ if (/^\/trade-desk(\/|$)/.test(to)) window.location.replace(to); else void go(to, { replace: true }); }} />
    </ShopGate>
  );
}
const SECTIONS: readonly (readonly [path: string, label: string, icon: IconName])[] = [["", "Orders", "orders"], ["addresses", "Addresses", "truck"], ["reviews", "Reviews", "star"], ["details", "Your details", "person"], ["data", "Your data", "shield"]];
export default function Account() {
  const { section = "" } = useParams(), me = useGet(shop.me(), { stale: 60_000 }), go = useNavigate(), say = useToast();
  const out = useSignOut(shop.signOut, shop.me, () => { void go("/sign-in", { replace: true }); say("You are signed out."); });
  useSessionEnd(shop.me);
  const now = SECTIONS.find(([p]) => p === section);
  useTitle(now?.[1] ?? "Account");
  if (!now) return <Lost />;
  if (isStatus(me.error, 401)) return <Navigate to={`/sign-in?next=/account${section ? `/${section}` : ""}`} replace />;
  return (
    <main className={s.wrap}><Load of={me}>{(who) => (
      <div className={s.account}>
        <div className={s.hello}><h1>{who.name ? `Hello, ${who.name.split(" ")[0]}` : "Your account"}</h1><p className="soft">{who.email}</p></div>
        <div className={s.accountside}>
          <nav aria-label="Account">{SECTIONS.map(([p, label, icon]) => <NavLink key={p} to={p ? `/account/${p}` : "/account"} end><Icon name={icon} size={18} />{label}</NavLink>)}</nav>
          <Failure error={out.error} /><Button look="quiet" busy={out.busy} onClick={out.run}>{!out.busy && <Icon name="out" size={18} />}Sign out</Button>
        </div>
        <div className={s.accountbody}>{section === "" ? <Orders /> : section === "addresses" ? <Addresses /> : section === "reviews" ? <MyReviews /> : section === "details" ? <Details me={who} /> : <Data />}</div>
      </div>)}</Load></main>
  );
}
function MyReviews() {
  const list = useGet(shop.myReviews());
  return <Load of={list}>{(all) => all.length ? <ul className={s.said}>{all.map((r) => <li key={r.id}><p className={s.saidhead}><b>{r.rating} out of 5. {r.title}</b> <Tag tone={REVIEW[r.state][0]}>{REVIEW[r.state][1]}</Tag></p><p>{r.text}</p><p className="small soft">Written {date(r.created_at)}</p>{r.reason && <p>The shop did not publish it: {REVIEW_REASON[r.reason].toLowerCase()}.</p>}{r.reply && <p className={s.reply}><b>The shop answers:</b> {r.reply}</p>}</li>)}</ul> : <Empty title="You have not written a review">Open a product you received, and tell others about it.</Empty>}</Load>;
}
function Addresses() {
  const list = useGet(shop.addresses()), [edit, setEdit] = useState<(Address & { id: Id }) | "new" | null>(null), [drop, setDrop] = useState<Id | null>(null);
  const remove = useSend(shop.removeAddress, { refresh: ["/shop/me/addresses"], done: () => setDrop(null) });
  return (
    <div className={ui.stack}>
      <div className={cx(ui.row, ui.between)}><h2 className={ui.h2}>Addresses</h2><Button onClick={() => setEdit("new")}><Icon name="plus" size={18} />Add an address</Button></div>
      <Load of={list}>{(all) => all.length ? <ul className={s.addresses}>{all.map((a) => <li key={a.id}><AddressText of={a} /><div className={ui.row}><Button onClick={() => setEdit(a)}>Change</Button><Button look="quiet" onClick={() => setDrop(a.id)}>Remove</Button></div></li>)}</ul> : <div className={ui.panel}><Empty of="parcel" title="No saved addresses">Save one to fill in checkout faster.</Empty></div>}</Load>
      {edit && <EditAddress of={edit} onClose={() => setEdit(null)} />}
      <Confirm title="Remove this address?" open={drop !== null} onClose={() => setDrop(null)} yes="Remove address" danger busy={remove.busy} error={remove.error} onYes={() => { if (drop) void remove.run(drop); }}><p>Orders you already placed keep their address.</p></Confirm>
    </div>
  );
}
function EditAddress({ of, onClose }: { of: (Address & { id: Id }) | "new"; onClose: () => void }) {
  const [id] = useState(() => of === "new" ? crypto.randomUUID() : of.id), form = useForm(of === "new" ? blankAddress : toForm(of), checkAddress), say = useToast();
  const save = useSend(shop.saveAddress, { refresh: ["/shop/me/addresses"], done: () => { say("Address saved."); onClose(); } });
  return <Dialog title={of === "new" ? "Add an address" : "Change address"} open onClose={onClose}><form className={ui.stack} noValidate onSubmit={form.submit((v) => void save.run(id, toAddress(v)))}><AddressFields form={form} /><Failure error={save.error} /><Button type="submit" look="primary" busy={save.busy}>Save address</Button></form></Dialog>;
}
function Details({ me }: { me: Me }) {
  const client = useQueryClient(), say = useToast(), form = useForm({ name: me.name, phone: me.phone ?? "", marketing: me.marketing_consent }, (v) => ({ phone: v.phone.trim() !== "" && !isPhone(v.phone) && "Type a 10-digit mobile number." }));
  const save = useSend(shop.saveMe, { done: (next) => { client.setQueryData(keyOf(shop.me()), next); say("Details saved."); } });
  return (
    <form className={cx(ui.panel, s.sheet)} noValidate onSubmit={form.submit((v) => void save.run({ name: v.name.trim(), phone: v.phone.trim() || null, marketing_consent: v.marketing }))}>
      <h2 className={ui.h2}>Your details</h2>
      <div className={ui.two}><TextField label="Name" optional autoComplete="name" {...form.bind("name")} /><TextField label="Mobile number" optional type="tel" autoComplete="tel" {...form.bind("phone")} /></div>
      <Check label="Send me offers by email" hint="Order emails always come. You can stop offers here at any time." checked={form.values.marketing} onChange={(e) => form.set("marketing", e.target.checked)} />
      <Failure error={save.error} /><div><Button type="submit" look="primary" busy={save.busy}>Save details</Button></div>
    </form>
  );
}
function Data() {
  const [asking, setAsking] = useState(false), [sure, setSure] = useState(""), go = useNavigate(), say = useToast(), download = useDownload();
  const [state, setState] = useState<{ busy: boolean; error: unknown }>({ busy: false, error: null });
  const erase = useSend(shop.eraseMe, { done: () => { forget(shop.me()); say("Your data is erased."); setTimeout(() => void go("/", { replace: true }), 0); } });
  const get = async () => { setState({ busy: true, error: null }); try { download(`my-data-${isoDay(new Date())}.json`, "application/json", JSON.stringify(await api.send(shop.exportMe()), null, 2)); setState({ busy: false, error: null }); } catch (error) { setState({ busy: false, error }); } };
  return (
    <div className={ui.stack}>
      <section className={cx(ui.panel, s.sheet)}><h2 className={ui.h2}>Take a copy</h2><p>One file with everything this shop holds about you: details, addresses, orders and consents.</p><Failure error={state.error} /><div><Button busy={state.busy} onClick={() => void get()}>Download my data</Button></div></section>
      <section className={cx(ui.panel, s.sheet)}><h2 className={ui.h2}>Erase my data</h2><p>Your name, phone, email and addresses are removed. Invoices stay as long as tax law asks, without your contact details in the shop's lists.</p><div><Button look="danger" onClick={() => setAsking(true)}>Erase my data</Button></div></section>
      <Confirm title="Erase your data?" open={asking} onClose={() => setAsking(false)} yes="Erase everything" no="Keep my account" danger busy={erase.busy} error={erase.error} onYes={() => { if (sure.trim().toLowerCase() === "erase") void erase.run(); }}>
        <Note tone="wait">This cannot be undone. Orders on the way still arrive, but you lose this page to follow them.</Note><TextField label="Type “erase” to confirm" value={sure} autoComplete="off" onChange={(e) => setSure(e.target.value)} />
      </Confirm>
    </div>
  );
}
