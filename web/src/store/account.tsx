// SPDX-License-Identifier: AGPL-3.0-only
import type { Address, Id, Me } from "@lynerrum/client";
import * as shop from "@lynerrum/client/shop";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Navigate, NavLink, useNavigate, useParams, useSearchParams } from "react-router";
import { api, keyOf, useGet, useList, useSend } from "../lib/api";
import { date, isoDay } from "../lib/dates";
import { isPhone } from "../lib/india";
import { isStatus } from "../lib/problem";
import { BUYER, REVIEW, REVIEW_REASON } from "../lib/states";
import { AddressFields, AddressText, blankAddress, checkAddress, toAddress, toForm } from "../ui/address";
import { Amount, Button, ButtonLink, Check, Confirm, cx, Dialog, Empty, Failure, Load, ListTable, Note, Tag, TextField, ui, useDownload, useForm, useTitle, useToast } from "../ui/kit";
import { CodeSignIn } from "../ui/signin";
import { Link } from "react-router";
import { Lost } from "./lost";
import s from "./store.module.css";

/** Only a path inside this shop, so a link cannot send someone elsewhere after sign-in. */
export const innerPath = (next: string | null): string => (next && /^\/(?![/\\])/.test(next) ? next : "/account");
export function SignIn() {
  useTitle("Sign in");
  const [params] = useSearchParams(), go = useNavigate();
  return <main className={cx(s.wrap, s.narrow)}><h1 className={s.pagehead}>Sign in</h1><CodeSignIn onDone={() => void go(innerPath(params.get("next")), { replace: true })}><p className="soft">You do not need an account to buy. Sign in to see past orders and saved addresses.</p></CodeSignIn></main>;
}
const SECTIONS = [["", "Orders"], ["addresses", "Addresses"], ["reviews", "Reviews"], ["details", "Your details"], ["data", "Your data"]] as const;
export default function Account() {
  const { section = "" } = useParams(), me = useGet(shop.me(), { stale: 60_000 }), client = useQueryClient(), go = useNavigate();
  const out = useSend(shop.signOut, { done: () => { client.removeQueries({ predicate: (q) => String(q.queryKey[0]).startsWith("/shop/me") }); void go("/"); } });
  const now = SECTIONS.find(([p]) => p === section);
  useTitle(now?.[1] ?? "Account");
  if (!now) return <Lost />;
  if (isStatus(me.error, 401)) return <Navigate to={`/sign-in?next=/account${section ? `/${section}` : ""}`} replace />;
  return (
    <main className={s.wrap}><Load of={me}>{(who) => (
      <>
        <div className={cx(ui.row, ui.between, s.pagehead)}><div><h1>{who.name ? `Hello, ${who.name.split(" ")[0]}` : "Your account"}</h1><p className="soft">{who.email}</p></div><Button look="quiet" busy={out.busy} onClick={() => void out.run()}>Sign out</Button></div>
        <nav className={ui.tabs} aria-label="Account">{SECTIONS.map(([p, label]) => <NavLink key={p} to={p ? `/account/${p}` : "/account"} end>{label}</NavLink>)}</nav>
        <div className={s.section}>{section === "" ? <Orders /> : section === "addresses" ? <Addresses /> : section === "reviews" ? <MyReviews /> : section === "details" ? <Details me={who} /> : <Data />}</div>
      </>)}</Load></main>
  );
}
function Orders() {
  const list = useList(shop.myOrders());
  return <ListTable list={list} label="Your orders" id={(o) => o.id} empty={<Empty title="No orders yet" action={<ButtonLink look="primary" to="/search">See all products</ButtonLink>}>Orders you place with this email appear here, also those without signing in.</Empty>}
    columns={[{ head: "Order", cell: (o) => <Link to={`/orders/${encodeURIComponent(o.number)}`}>{o.number}</Link> }, { head: "Placed", cell: (o) => date(o.placed_at) }, { head: "Products", cell: (o) => <>{o.lines[0]?.title}{o.lines.length > 1 && <span className="soft"> and {o.lines.length - 1} more</span>}</> }, { head: "State", cell: (o) => <Tag tone={BUYER[o.state][0]}>{BUYER[o.state][1]}</Tag> }, { head: "Total", right: true, cell: (o) => <Amount of={o.total} /> }]} />;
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
      <Load of={list}>{(all) => all.length ? <ul className={s.addresses}>{all.map((a) => <li key={a.id}><AddressText of={a} /><div className={ui.row}><Button onClick={() => setEdit(a)}>Change</Button><Button look="quiet" onClick={() => setDrop(a.id)}>Remove</Button></div></li>)}</ul> : <Empty title="No saved addresses">Save one to fill in checkout faster.</Empty>}</Load>
      <div><Button look="primary" onClick={() => setEdit("new")}>Add an address</Button></div>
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
    <form className={cx(ui.stack, s.narrow)} noValidate onSubmit={form.submit((v) => void save.run({ name: v.name.trim(), phone: v.phone.trim() || null, marketing_consent: v.marketing }))}>
      <TextField label="Name" optional autoComplete="name" {...form.bind("name")} /><TextField label="Mobile number" optional type="tel" autoComplete="tel" {...form.bind("phone")} />
      <Check label="Send me offers by email" hint="Order emails always come. You can stop offers here at any time." checked={form.values.marketing} onChange={(e) => form.set("marketing", e.target.checked)} />
      <Failure error={save.error} /><div><Button type="submit" look="primary" busy={save.busy}>Save details</Button></div>
    </form>
  );
}
function Data() {
  const [asking, setAsking] = useState(false), [sure, setSure] = useState(""), client = useQueryClient(), go = useNavigate(), say = useToast(), download = useDownload();
  const [state, setState] = useState<{ busy: boolean; error: unknown }>({ busy: false, error: null });
  const erase = useSend(shop.eraseMe, { done: () => { client.clear(); say("Your data is erased."); void go("/"); } });
  const get = async () => { setState({ busy: true, error: null }); try { download(`my-data-${isoDay(new Date())}.json`, "application/json", JSON.stringify(await api.send(shop.exportMe()), null, 2)); setState({ busy: false, error: null }); } catch (error) { setState({ busy: false, error }); } };
  return (
    <div className={cx(ui.stack, ui.loose, s.narrow)}>
      <section className={ui.stack}><h2 className={ui.h2}>Take a copy</h2><p>One file with everything this shop holds about you: details, addresses, orders and consents.</p><Failure error={state.error} /><div><Button busy={state.busy} onClick={() => void get()}>Download my data</Button></div></section>
      <section className={ui.stack}><h2 className={ui.h2}>Erase my data</h2><p>Your name, phone, email and addresses are removed. Invoices stay as long as tax law asks, without your contact details in the shop's lists.</p><div><Button look="danger" onClick={() => setAsking(true)}>Erase my data</Button></div></section>
      <Confirm title="Erase your data?" open={asking} onClose={() => setAsking(false)} yes="Erase everything" no="Keep my account" danger busy={erase.busy} error={erase.error} onYes={() => { if (sure.trim().toLowerCase() === "erase") void erase.run(); }}>
        <Note tone="wait">This cannot be undone. Orders on the way still arrive, but you lose this page to follow them.</Note><TextField label="Type “erase” to confirm" value={sure} autoComplete="off" onChange={(e) => setSure(e.target.value)} />
      </Confirm>
    </div>
  );
}
