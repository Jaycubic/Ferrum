// SPDX-License-Identifier: AGPL-3.0-only
import type { Organisation } from "@lynerrum/client";
import * as shop from "@lynerrum/client/shop";
import * as trade from "@lynerrum/client/trade";
import { useQueryClient } from "@tanstack/react-query";
import { lazy, Suspense, useEffect } from "react";
import { Route, Routes, useNavigate } from "react-router";
import { keyOf, useGet, useSend } from "../lib/api";
import { useSessionEnd, useSignOut } from "../lib/session";
import { useWaitingToken } from "../lib/host-session";
import { isGstin, isPhone } from "../lib/india";
import { hasCode, isStatus } from "../lib/problem";
import { applyTheme } from "../lib/theme";
import { Bones, Button, ButtonLink, Empty, Failure, Note, SelectField, TextField, ui, useForm, useToast } from "../ui/kit";
import { CodeSignIn } from "../ui/signin";
import { useFramed } from "../ui/panel";
import { Gate } from "../ui/gate";
import { Workspace, type Place } from "../ui/work";
import { OrderPad } from "./pad";
import { TradeSession, usePad, useTrade } from "./session";

const Review = lazy(() => import("./review").then((m) => ({ default: m.Review })));
const Orders = lazy(() => import("./orders").then((m) => ({ default: m.Orders })));
const OrderPage = lazy(() => import("./orders").then((m) => ({ default: m.OrderPage })));
const Approvals = lazy(() => import("./orders").then((m) => ({ default: m.Approvals })));
const Supply = lazy(() => import("./orders").then((m) => ({ default: m.Supply })));
const StatementPage = lazy(() => import("./account").then((m) => ({ default: m.StatementPage })));
const Members = lazy(() => import("./account").then((m) => ({ default: m.Members })));

export function Trade() {
  const info = useGet(shop.info(), { stale: 300_000 }), who = useGet(shop.me(), { stale: 60_000 }), me = useGet(who.data ? trade.me() : null, { stale: 30_000 }), inFrame = useFramed(), hostToken = useWaitingToken();
  useEffect(() => { if (info.data) applyTheme(info.data); }, [info.data]);
  useSessionEnd(shop.me);
  const brand = info.data?.name ?? "Trade";
  if (hostToken) return <Gate kind="Trade" brand={brand} title="Confirm your email"><p>This email address already has an account here. Prove once that it is yours, and this page opens it from now on.</p><CodeSignIn hostToken={hostToken} onDone={() => undefined} /></Gate>;
  if (who.isPending) return <main><Bones rows={8} /></main>;
  if (!who.data) return isStatus(who.error, 401) ? <Gate kind="Trade" brand={brand} title="Trade orders"><CodeSignIn onDone={() => undefined} {...(info.data?.sign_in.google && !inFrame ? { google: "/trade-desk" } : {})}><p>Contract prices for businesses that buy from us or supply us.</p>{inFrame ? <Note>The page around this normally signs you in. If this form stays, reload the page or use your work email.</Note> : <Note>New here? Sign in with your work email, then apply for an account.</Note>}</CodeSignIn></Gate> : <main><Failure error={who.error} retry={() => void who.refetch()} /></main>;
  if (me.data) return <TradeSession value={me.data}><Inside brand={brand} /></TradeSession>;
  if (me.isPending) return <main><Bones rows={8} /></main>;
  if (hasCode(me.error, "no_organisation") || isStatus(me.error, 403) || isStatus(me.error, 404)) return <Apply brand={brand} email={who.data.email} />;
  return <main><Failure error={me.error} retry={() => void me.refetch()} /></main>;
}
function useOut() { const go = useNavigate(), say = useToast(); return useSignOut(shop.signOut, shop.me, () => { void go("/"); say("You are signed out."); }); }

function Apply({ brand, email }: { brand: string; email: string }) {
  const client = useQueryClient(), out = useOut(), form = useForm({ name: "", gstin: "", phone: "", kind: "buyer" }, (v) => ({ name: !v.name.trim() && "Type the registered name of your business.", gstin: v.gstin !== "" && !isGstin(v.gstin) && "This GSTIN does not pass its check.", phone: !isPhone(v.phone) && "Type a 10-digit phone number." }));
  const send = useSend(trade.apply, { done: () => client.invalidateQueries({ queryKey: keyOf(trade.me()) }) });
  // Somebody whom another website signed in has not shown yet that the address is theirs. What they typed stays.
  if (hasCode(send.error, "address_not_proven")) return <Gate kind="Trade" brand={brand} title="Confirm your email"><p>Before you apply, show that <b>{email}</b> is yours. Sign in with a code, and then send your application.</p><CodeSignIn onDone={() => send.clear()} /></Gate>;
  return (
    <Gate kind="Trade" brand={brand} title="Apply for a trade account">
      <p>You are signed in as <b>{email}</b>. We check each business before we show contract prices.</p>
      <form className={ui.stack} noValidate onSubmit={form.submit((v) => void send.run({ name: v.name.trim(), gstin: v.gstin || null, phone: v.phone.replace(/\D/g, "").slice(-10), kind: v.kind as Organisation["kind"] }))}>
        <TextField label="Business name" autoComplete="organization" {...form.bind("name")} /><TextField label="GSTIN" optional maxLength={15} {...form.bind("gstin")} onChange={(e) => form.set("gstin", e.target.value.toUpperCase().trim())} /><TextField label="Phone" type="tel" autoComplete="tel" {...form.bind("phone")} />
        <SelectField label="What do you want to do?" {...form.bind("kind")}><option value="buyer">Buy at trade prices</option><option value="supplier">Supply products</option><option value="both">Both</option></SelectField>
        <Failure error={send.error} /><Button type="submit" look="primary" busy={send.busy}>Send application</Button><Failure error={out.error} /><Button look="quiet" busy={out.busy} onClick={out.run}>Use another email</Button>
      </form>
    </Gate>
  );
}
function Inside({ brand }: { brand: string }) {
  const { organisation: o, member: m } = useTrade(), out = useOut(), { lines } = usePad(), buys = o.kind !== "supplier", supplies = o.kind !== "buyer", decides = m.role !== "buyer";
  const open = o.state === "active", waiting = useGet(buys && decides && o.state === "active" ? trade.approvals() : null, { stale: 30_000 }).data?.items.length, supply = useGet(supplies && o.state === "active" ? trade.supplyOrders() : null, { stale: 30_000 }).data?.items.filter((x) => x.state === "new").length;
  // A business on hold can still read what it ordered and what it owes, so that it can pay.
  if (!open && !(o.state === "suspended" && buys)) return <Gate kind="Trade" brand={brand} title={o.state === "pending" ? "We are checking your business" : "This account is on hold"}><p>{o.state === "pending" ? <>We have the application of <b>{o.name}</b>. You get an email when it is ready.</> : <><b>{o.name}</b> cannot order now. Write to the shop to open it again.</>}</p><Failure error={out.error} /><Button busy={out.busy} onClick={out.run}>Sign out</Button></Gate>;
  const places: Place[] = [...(buys && open ? [{ to: "/", label: "Write an order", icon: "edit" as const }, { to: "/review", label: "Review and send", icon: "cart" as const, count: lines.length }] : []), ...(buys ? [{ to: open ? "/orders" : "/", label: "Past orders", icon: "orders" as const }] : []), ...(buys && decides && open ? [{ to: "/approvals", label: "Approvals", icon: "check" as const, count: waiting }] : []), ...(supplies && open ? [{ to: buys ? "/supply" : "/", label: "Orders to send", icon: "truck" as const, count: supply }] : []), ...(buys ? [{ to: "/statement", label: "Statement and credit", icon: "journal" as const, group: o.name }] : []), ...(m.role === "admin" && open ? [{ to: "/members", label: "People", icon: "people" as const, group: o.name }] : [])];
  return (
    <Workspace name={brand} kind={o.name} places={places} who={{ name: m.name || m.email, email: m.email, note: o.name }} out={out}>
      {!open && <Note tone="bad"><b>{o.name}</b> is on hold and cannot order now. You can still see your orders and pay what is due. Write to the shop to open the account again.</Note>}
      <Suspense fallback={<Bones rows={8} />}><Routes>
        <Route index element={!open ? <Orders /> : buys ? <OrderPad /> : <Supply />} />
        {buys && open && <Route path="review" element={<Review />} />}{buys && <><Route path="orders" element={<Orders />} /><Route path="orders/:id" element={<OrderPage />} /><Route path="statement" element={<StatementPage />} /></>}
        {buys && decides && open && <Route path="approvals" element={<Approvals />} />}{supplies && open && <Route path="supply" element={<Supply />} />}{m.role === "admin" && open && <Route path="members" element={<Members />} />}
        <Route path="*" element={<Empty title="There is no screen here" action={<ButtonLink to="/">Go to the start</ButtonLink>} />} />
      </Routes></Suspense>
    </Workspace>
  );
}
