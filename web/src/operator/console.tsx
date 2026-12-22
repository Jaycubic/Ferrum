// SPDX-License-Identifier: AGPL-3.0-only
// The people who run the platform. Nothing here shows a shop's orders, customers or products.
import type { Money } from "@lynerrum/client";
import type { DomainClaim, LimitName, Limits, Plan, Tenant, TrailLine } from "@lynerrum/client/operator";
import * as op from "@lynerrum/client/operator";
import { useQueryClient } from "@tanstack/react-query";
import { Fragment, useEffect, useState, type ReactNode } from "react";
import { Link, Route, Routes, useNavigate, useParams, useSearchParams } from "react-router";
import { keyOf, onSignedOut, useGet, useList, useSend } from "../lib/api";
import { ago, date, moment } from "../lib/dates";
import { isEmail } from "../lib/india";
import { bytes } from "../lib/quantity";
import { isStatus } from "../lib/problem";
import { TENANT } from "../lib/states";
import { Qr } from "../ui/qr";
import { Icon } from "../ui/icons";
import { Amount, Bones, Button, ButtonLink, Check, Confirm, Dialog, Empty, Failure, IconButton, KeyValues, ListTable, Load, MoneyField, Note, Secret, SelectField, Table, Tag, TextField, ui, useDebounced, useForm, useToast } from "../ui/kit";
import { Card, Gate, Page, work, Workspace } from "../ui/work";
import s from "./console.module.css";

const HOST = /^(?=.{4,253}$)([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}$/;
const MB = 1_000_000;
/** The API leaves a limit out, or sends null, when there is none. */
const most = (limits: Limits, name: LimitName) => limits[name]?.toLocaleString("en-IN") ?? "No limit";

/** A long address breaks at its dots, not inside a word. */
const Domain = ({ name }: { name: string }) => name.split(".").map((part, i) => <Fragment key={i}>{i > 0 && <>.<wbr /></>}{part}</Fragment>);

export const Console = () => <Routes><Route path="/invite/:token" element={<Invite />} /><Route path="*" element={<Inside />} /></Routes>;
function Inside() {
  const me = useGet(op.session(), { stale: 60_000 }), client = useQueryClient(), out = useSend(op.signOut, { done: () => client.clear() });
  useEffect(() => onSignedOut(() => { if (client.getQueryData(keyOf(op.session()))) client.removeQueries({ queryKey: keyOf(op.session()) }); }), [client]);
  if (me.isPending) return <main><Bones rows={8} /></main>;
  if (!me.data) return isStatus(me.error, 401) ? <SignIn /> : <main><Failure error={me.error} retry={() => void me.refetch()} /></main>;
  return (
    <Workspace name="Lynerrum" kind="Console" who={me.data.email ?? "Operator"} onSignOut={() => void out.run()} places={[{ to: "/", label: "Shops", icon: "shelf" }, { to: "/plans", label: "Plans", icon: "tag" }, { to: "/health", label: "Health", icon: "server" }, { to: "/trail", label: "Trail", icon: "journal" }]}>
      <Routes><Route index element={<Tenants />} /><Route path="new" element={<NewTenant />} /><Route path="tenants/:id" element={<TenantPage />} /><Route path="plans" element={<Plans />} /><Route path="health" element={<HealthPage />} /><Route path="trail" element={<TrailPage />} /><Route path="*" element={<Empty title="There is no screen here" action={<ButtonLink to="/">Go to shops</ButtonLink>} />} /></Routes>
    </Workspace>
  );
}
function SignIn() {
  const client = useQueryClient(), form = useForm({ email: "", password: "", code: "" }, (v) => ({ email: !isEmail(v.email.trim()) && "Type your work email.", password: !v.password && "Type your password.", code: !/^\d{6}$/.test(v.code.trim()) && "The code has 6 digits." }));
  const send = useSend(op.signIn, { done: () => client.invalidateQueries({ queryKey: keyOf(op.session()) }) });
  return <Gate brand="Lynerrum Console" title="Sign in"><form className={ui.stack} noValidate onSubmit={form.submit((v) => void send.run({ email: v.email.trim(), password: v.password, code: v.code.trim() }))}><TextField label="Email" type="email" autoComplete="username" autoFocus {...form.bind("email")} /><TextField label="Password" type="password" autoComplete="current-password" {...form.bind("password")} /><TextField label="Code from your authenticator app" inputMode="numeric" autoComplete="one-time-code" maxLength={6} {...form.bind("code")} /><Failure error={send.error} /><Button type="submit" look="primary" busy={send.busy}>Sign in</Button></form></Gate>;
}
/** For operators. The link comes from the command line and works once. */
function Invite() {
  const { token = "" } = useParams(), client = useQueryClient(), go = useNavigate(), [setup, setSetup] = useState<{ secret: string; uri: string } | null>(null);
  const first = useForm({ password: "", again: "" }, (v) => ({ password: v.password.length < 12 && "Use at least 12 letters. A short sentence works well.", again: v.again !== v.password && "The two do not match." })), code = useForm({ code: "" }, (v) => ({ code: !/^\d{6}$/.test(v.code.trim()) && "The code has 6 digits." }));
  const accept = useSend(op.acceptInvite, { done: setSetup }), confirm = useSend(op.confirmInvite, { done: () => { client.clear(); void go("/", { replace: true }); } });
  return (
    <Gate brand="Lynerrum Console" title={setup ? "Connect your authenticator app" : "Choose a password"}>
      {!setup ? <form key="password" className={ui.stack} noValidate onSubmit={first.submit((v) => void accept.run(token, v.password))}><p>Next, you connect an authenticator app. An operator cannot sign in without one.</p><TextField label="New password" type="password" autoComplete="new-password" hint="12 letters or more." {...first.bind("password")} /><TextField label="New password again" type="password" autoComplete="new-password" {...first.bind("again")} />{isStatus(accept.error, 404) ? <Note tone="bad">This link has ended or was used before. Ask for a new one.</Note> : <Failure error={accept.error} />}<Button type="submit" look="primary" busy={accept.busy}>Go on</Button></form>
        : <form key="code" className={ui.stack} noValidate onSubmit={code.submit((v) => void confirm.run(token, v.code.trim()))}><p>1. Scan this with your app.</p><Qr text={setup.uri} /><details><summary>I cannot scan it</summary><p>Type this key in the app:</p><Secret label="Key for the app" value={setup.secret} /></details><p>2. Type the code the app shows.</p><TextField label="Code" inputMode="numeric" autoComplete="one-time-code" maxLength={6} {...code.bind("code")} /><Failure error={confirm.error} /><Button type="submit" look="primary" busy={confirm.busy}>Finish</Button></form>}
    </Gate>
  );
}
/** Changes need a sign-in of the last ten minutes. This asks for it, then repeats the change. */
function useAgain(): { again: (then: () => void) => void; dialog: ReactNode } {
  const email = useGet(op.session(), { stale: 60_000 }).data?.email ?? "", [then, setThen] = useState<(() => void) | null>(null);
  const form = useForm({ email: "", password: "", code: "" }, (v) => ({ email: !email && !isEmail(v.email.trim()) && "Type your work email.", password: !v.password && "Type your password.", code: !/^\d{6}$/.test(v.code.trim()) && "The code has 6 digits." }));
  const send = useSend(op.signIn, { done: () => { form.reset({ email: "", password: "", code: "" }); setThen(null); then?.(); } });
  return { again: (run) => setThen(() => run), dialog: then && (
    <Dialog title="Confirm it is you" open onClose={() => { setThen(null); send.clear(); }}><form className={ui.stack} noValidate onSubmit={form.submit((v) => void send.run({ email: email || v.email.trim(), password: v.password, code: v.code.trim() }))}>
      <p>This changes a shop or a plan. After you confirm, you are not asked again for 10 minutes.</p>
      {!email && <TextField label="Email" type="email" autoComplete="username" {...form.bind("email")} />}<TextField label="Password" type="password" autoComplete="current-password" autoFocus {...form.bind("password")} /><TextField label="Code from your authenticator app" inputMode="numeric" autoComplete="one-time-code" maxLength={6} {...form.bind("code")} />
      <Failure error={send.error} /><Button type="submit" look="primary" busy={send.busy}>Confirm</Button>
    </form></Dialog>
  ) };
}
function Tenants() {
  const [params, setParams] = useSearchParams(), [q, setQ] = useState(params.get("q") ?? ""), slow = useDebounced(q.trim(), 200), list = useList(op.tenants(slow || undefined)), plans = useGet(op.plans(), { stale: 300_000 }).data ?? [];
  useEffect(() => { setParams(slow ? { q: slow } : {}, { replace: true }); }, [slow, setParams]);
  return (
    <Page title="Shops" actions={<ButtonLink look="primary" to="/new"><Icon name="plus" size={16} />Open a shop</ButtonLink>}>
      <div className={work.filters}><div className={work.grow}><TextField label="Find a shop" required={false} type="search" placeholder="Name or domain" value={q} onChange={(e) => setQ(e.target.value)} /></div></div>
      <ListTable list={list} label="Shops" id={(t) => t.id} empty={<Empty title={slow ? "No shop matches" : "No shops yet"}>{slow ? "Try a shorter word." : "Open the first one."}</Empty>} columns={[{ head: "Shop", cell: (t) => <><Link to={`/tenants/${t.id}`}>{t.name}</Link><br /><span className="small soft"><Domain name={t.domains[0] ?? t.slug} /></span></> }, { head: "State", cell: (t) => <Tag tone={TENANT[t.state][0]}>{TENANT[t.state][1]}</Tag> }, { head: "Plan", cell: (t) => plans.find((p) => p.code === t.plan)?.name ?? t.plan }, { head: "Cell", cell: (t) => t.cell }, { head: "Orders, 30 days", right: true, cell: (t) => t.usage.orders_30_days.toLocaleString("en-IN") }, { head: "Products", right: true, cell: (t) => t.usage.products.toLocaleString("en-IN") }, { head: "Storage", right: true, cell: (t) => bytes(t.usage.storage_bytes) }, { head: "Opened", cell: (t) => date(t.created_at) }]} />
    </Page>
  );
}
function NewTenant() {
  const plans = useGet(op.plans(), { stale: 300_000 }).data ?? [], go = useNavigate(), [made, setMade] = useState<{ tenant: Tenant; invite_url: string } | null>(null);
  const form = useForm({ name: "", slug: "", plan: "", owner_email: "", host: "" }, (v) => ({ name: !v.name.trim() && "Type the name of the shop.", slug: !/^[a-z0-9]([a-z0-9-]{1,38}[a-z0-9])$/.test(v.slug) && "Use 3 to 40 small letters, digits or hyphens.", plan: !v.plan && "Choose a plan.", owner_email: !isEmail(v.owner_email.trim()) && "Type an email address.", host: !HOST.test(v.host) && "Type a domain, such as shop.example.com." }));
  const send = useSend(op.createTenant, { refresh: ["/console/tenants"], done: setMade });
  return (
    <Page title="Open a shop" back={["/", "Shops"]}><Card><form className={ui.stack} noValidate onSubmit={form.submit((v) => void send.run({ ...v, name: v.name.trim(), owner_email: v.owner_email.trim() }))}>
      <TextField label="Shop name" {...form.bind("name")} onChange={(e) => { const name = e.target.value, auto = (x: string) => x.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 40); if (form.values.slug === auto(form.values.name)) form.set("slug", auto(name)); form.set("name", name); }} />
      <div className={ui.two}><TextField label="Short name" hint="Cannot change later." {...form.bind("slug")} /><SelectField label="Plan" {...form.bind("plan")}><option value="">Choose a plan</option>{plans.map((p) => <option key={p.code} value={p.code}>{p.name}</option>)}</SelectField></div>
      <TextField label="Domain" placeholder="shop.example.com" hint="Point it at this platform first." {...form.bind("host")} onChange={(e) => form.set("host", e.target.value.trim().toLowerCase())} /><TextField label="Owner's email" type="email" {...form.bind("owner_email")} /><Failure error={send.error} /><div><Button type="submit" look="primary" busy={send.busy}>Open shop</Button></div>
    </form></Card>{made && <Dialog title={`${made.tenant.name} is open`} open onClose={() => void go(`/tenants/${made.tenant.id}`)}><p>Send this link to the owner. It works once and sets their password.</p><Secret label="Invitation link" value={made.invite_url} /><Button look="primary" onClick={() => void go(`/tenants/${made.tenant.id}`)}>Go to the shop</Button></Dialog>}</Page>
  );
}
function TenantPage() {
  const { id = "" } = useParams(), q = useGet(op.tenant(id)), plans = useGet(op.plans(), { stale: 300_000 });
  return <Load of={q} gone={(e) => isStatus(e, 404) ? <Empty title="This shop does not exist" action={<ButtonLink to="/">Go to shops</ButtonLink>} /> : undefined}>{(t) => plans.isPending ? <Bones /> : <Detail key={t.id} of={t} plans={plans.data ?? []} />}</Load>;
}
function Meter({ label, used, limit, show = (n) => n.toLocaleString("en-IN") }: { label: string; used: number; limit: number | null | undefined; show?: (n: number) => string }) {
  const part = limit ? Math.min(100, Math.round((used * 100) / limit)) : 0;
  return <div><div className={`${ui.row} ${ui.between}`}><span>{label}</span><span className="num"><b>{show(used)}</b><span className="soft">{limit ? ` of ${show(limit)}` : ", no limit"}</span></span></div>{limit ? <div className={s.meter} data-high={part >= 90 || undefined} role="meter" aria-label={label} aria-valuemin={0} aria-valuemax={100} aria-valuenow={part}><i style={{ width: `${part}%` }} /></div> : null}</div>;
}
function Detail({ of: t, plans }: { of: Tenant; plans: readonly Plan[] }) {
  const say = useToast(), refresh = ["/console/tenants"], plan = plans.find((p) => p.code === t.plan), [state, setState] = useState<Tenant["state"] | null>(null), [drop, setDrop] = useState<string | null>(null), [claim, setClaim] = useState<DomainClaim | null>(null), fresh = useAgain(), again = fresh.again, form = useForm({ name: t.name, plan: t.plan }, (v) => ({ name: !v.name.trim() && "Type a name." })), host = useForm({ host: "" }, (v) => ({ host: !HOST.test(v.host) ? "Type a domain, such as shop.example.com." : t.domains.includes(v.host) && "This shop already has it." }));
  const save = useSend(op.saveTenant, { again, refresh, done: () => { setState(null); say("Shop saved."); } }), add = useSend(op.addDomain, { again, refresh, done: (c) => { host.reset({ host: "" }); setClaim(c.verified ? null : c); if (c.verified) say(`The shop answers at ${c.host}.`); } }), remove = useSend(op.removeDomain, { again, refresh, done: () => { setDrop(null); say("Domain removed."); } }), body = { name: form.values.name.trim(), plan: form.values.plan, state: t.state };
  return (
    <Page title={t.name} back={["/", "Shops"]} lead={<><Tag tone={TENANT[t.state][0]}>{TENANT[t.state][1]}</Tag> Open since {date(t.created_at)}</>} actions={<><ButtonLink to={`/trail?tenant=${t.id}`}>What operators did</ButtonLink>{t.state !== "closing" && <Button look="danger" onClick={() => setState("closing")}>Close for good</Button>}{t.state === "active" ? <Button look="danger" onClick={() => setState("suspended")}>Suspend shop</Button> : <Button look="primary" onClick={() => setState("active")}>{t.state === "closing" ? "Keep this shop" : "Open again"}</Button>}</>}>
      {t.state === "closing" && <Note tone="bad"><b>{t.delete_after ? `Everything in this shop is deleted on ${date(t.delete_after)}.` : "This shop is about to be deleted."}</b> Until then its staff can take their data, and you can still keep the shop.</Note>}
      <div className={work.cols}><div className={`${ui.stack} ${ui.loose}`}>
        <Card title="Name and plan"><form className={ui.stack} noValidate onSubmit={form.submit(() => void save.run(t.id, body))}><div className={ui.two}><TextField label="Name" {...form.bind("name")} /><SelectField label="Plan" {...form.bind("plan")}>{!plan && <option value={t.plan}>{t.plan}</option>}{plans.map((p) => <option key={p.code} value={p.code}>{p.name}</option>)}</SelectField></div>{!state && <Failure error={save.error} />}<div><Button type="submit" busy={save.busy} disabled={body.name === t.name && body.plan === t.plan}>Save</Button></div></form></Card>
        <Card title="Domains"><ul className={s.rows}>{t.domains.map((d) => <li key={d}><span>{d}</span><IconButton icon="trash" label={`Remove ${d}`} disabled={t.domains.length < 2} onClick={() => setDrop(d)} /></li>)}{(t.pending_domains ?? []).map((d) => <li key={d}><span>{d} <Tag tone="wait">Not proved yet</Tag></span><Button busy={add.busy} onClick={() => void add.run(t.id, d)}>Check</Button></li>)}</ul>
          {claim && <Note tone="wait" live><p><b>Now prove who owns {claim.host}.</b> Add this record where the domain is managed, wait a few minutes, then check.</p><Secret label="Name of the TXT record" value={claim.txt_name} /><Secret label="Text of the record" value={claim.txt_value} /><Button busy={add.busy} onClick={() => void add.run(t.id, claim.host)}>Check now</Button></Note>}<form className={s.add} noValidate onSubmit={host.submit((v) => void add.run(t.id, v.host))}><TextField label="Add a domain" placeholder="shop.example.com" {...host.bind("host")} onChange={(e) => host.set("host", e.target.value.trim().toLowerCase())} /><Button type="submit" busy={add.busy}>Add domain</Button></form><Failure error={add.error} /></Card>
      </div><Card title="Use"><Meter label="Orders, last 30 days" used={t.usage.orders_30_days} limit={plan?.limits.orders_per_month} /><Meter label="Products" used={t.usage.products} limit={plan?.limits.products} /><Meter label="Staff" used={t.usage.staff} limit={plan?.limits.staff} /><Meter label="Storage" used={t.usage.storage_bytes} limit={plan?.limits.storage_bytes} show={bytes} /><Meter label="API requests today" used={t.usage.api_requests_today} limit={plan?.limits.api_requests_per_day} /><KeyValues rows={[["Cell", t.cell], ["Short name", t.slug]]} /></Card></div>
      <Confirm title={state === "active" ? `Open ${t.name} again?` : state === "closing" ? `Close ${t.name} for good?` : `Suspend ${t.name}?`} open={state !== null} onClose={() => setState(null)} yes={state === "active" ? "Open again" : state === "closing" ? "Close the shop" : "Suspend shop"} danger={state !== "active"} busy={save.busy} error={save.error} onYes={() => { if (state) void save.run(t.id, { name: t.name, plan: t.plan, state }); }}><p>{state === "active" ? "Shoppers can order again at once." : state === "closing" ? "Shoppers are locked out at once. Staff can still take their data. After the waiting time, everything in the shop is deleted and cannot come back." : "Shoppers and staff are locked out at once. The data stays."}</p></Confirm>
      <Confirm title={`Remove ${drop ?? ""}?`} open={drop !== null} onClose={() => setDrop(null)} yes="Remove domain" danger busy={remove.busy} error={remove.error} onYes={() => { if (drop) void remove.run(t.id, drop); }}><p>The shop stops answering at this address.</p></Confirm>{fresh.dialog}
    </Page>
  );
}
const MODULES = ["store", "trade", "extensions", "embedding", "webhooks", "reports"];
function Plans() {
  const q = useGet(op.plans()), [edit, setEdit] = useState<Plan | null>(null);
  return <Page title="Plans"><Load of={q}>{(all) => <Table label="Plans" rows={all} id={(p) => p.code} columns={[{ head: "Plan", cell: (p) => <b>{p.name}</b> }, { head: "Each month", right: true, cell: (p) => p.monthly.amount ? <Amount of={p.monthly} /> : "Free" }, { head: "Products", right: true, cell: (p) => most(p.limits, "products") }, { head: "Staff", right: true, cell: (p) => most(p.limits, "staff") }, { head: "Orders a month", right: true, cell: (p) => most(p.limits, "orders_per_month") }, { head: "Storage", right: true, cell: (p) => p.limits.storage_bytes ? bytes(p.limits.storage_bytes) : "No limit" }, { head: "API requests a day", right: true, cell: (p) => most(p.limits, "api_requests_per_day") }, { head: "Includes", cell: (p) => p.modules.map((m) => m.charAt(0).toUpperCase() + m.slice(1)).join(", ") }, { head: "Action", hideHead: true, right: true, cell: (p) => <Button onClick={() => setEdit(p)} aria-label={`Change ${p.name}`}>Change</Button> }]} />}</Load>{edit && <EditPlan of={edit} onClose={() => setEdit(null)} />}</Page>;
}
function EditPlan({ of, onClose }: { of: Plan; onClose: () => void }) {
  const say = useToast(), [monthly, setMonthly] = useState<Money | null>(of.monthly), [modules, setModules] = useState(of.modules), fresh = useAgain(), count = (v: string) => v.trim() !== "" && !(Number.isSafeInteger(Number(v)) && Number(v) > 0) && "Type a whole number above 0, or nothing.", shown = (n: LimitName, by = 1) => { const v = of.limits[n]; return v == null ? "" : String(Math.round(v / by)); };
  const form = useForm({ name: of.name, products: shown("products"), staff: shown("staff"), orders: shown("orders_per_month"), storage: shown("storage_bytes", MB), api: shown("api_requests_per_day") }, (v) => ({ name: !v.name.trim() && "Type a name.", products: count(v.products), staff: count(v.staff), orders: count(v.orders), storage: count(v.storage), api: count(v.api) })), limit = (v: string, by = 1) => v.trim() ? Number(v) * by : null, send = useSend(op.savePlan, { again: fresh.again, refresh: ["/console/plans"], done: () => { say("Plan saved."); onClose(); } });
  return <><Dialog title={`Change ${of.name}`} open onClose={onClose}><Note>Every shop on this plan gets the new limits at once. Leave a field empty for no limit. A lower limit deletes nothing.</Note><form className={ui.stack} noValidate onSubmit={form.submit((v) => { if (monthly) void send.run({ code: of.code, name: v.name.trim(), monthly, limits: { products: limit(v.products), staff: limit(v.staff), orders_per_month: limit(v.orders), storage_bytes: limit(v.storage, MB), api_requests_per_day: limit(v.api) }, modules }); })}><div className={ui.two}><TextField label="Name" {...form.bind("name")} /><MoneyField label="Each month" currency={of.monthly.currency} value={monthly} onAmount={setMonthly} /></div><div className={ui.two}><TextField label="Products" optional type="number" min={1} {...form.bind("products")} /><TextField label="Staff" optional type="number" min={1} {...form.bind("staff")} /></div><div className={ui.two}><TextField label="Orders a month" optional type="number" min={1} {...form.bind("orders")} /><TextField label="Storage in MB" optional type="number" min={1} {...form.bind("storage")} /></div><TextField label="API requests a day" optional type="number" min={1} {...form.bind("api")} /><fieldset><legend className="strong small">Includes</legend>{[...new Set([...MODULES, ...of.modules])].map((m) => <Check key={m} label={m} checked={modules.includes(m)} onChange={(e) => setModules(e.target.checked ? [...modules, m] : modules.filter((x) => x !== m))} />)}</fieldset><Failure error={send.error} /><Button type="submit" look="primary" busy={send.busy}>Save plan</Button></form></Dialog>{fresh.dialog}</>;
}
type Row = { part: string; now: string; tone: "ok" | "wait" | "stop"; word: string };
function HealthPage() {
  const q = useGet(op.health(), { stale: 5_000, every: 15_000 }), names = useGet(op.tenants(), { stale: 60_000 }).data?.items ?? [];
  return <Page title="Health" lead="Refreshes every 15 seconds."><Load of={q}>{(h) => {
    const quiet = !h.worker_seen_at || Date.now() - Date.parse(h.worker_seen_at) > 120_000, queue = (part: string, n: number): Row => ({ part, now: `${n.toLocaleString("en-IN")} waiting`, tone: n < 1000 ? "ok" : "wait", word: n < 1000 ? "Normal" : "Growing" });
    const rows: Row[] = [
      { part: "Database", now: `Answers in ${h.database_ms} ms`, tone: h.database_ms < 50 ? "ok" : h.database_ms < 250 ? "wait" : "stop", word: h.database_ms < 50 ? "Fast" : "Slow" },
      { part: "Background worker", now: h.worker_seen_at ? `Last seen ${ago(h.worker_seen_at)}${h.worker_round_ms === null ? "" : `, a round takes ${(h.worker_round_ms / 1000).toFixed(1)} s`}` : "Never seen", tone: quiet ? "stop" : "ok", word: quiet ? "Silent" : "Working" },
      queue("Journal lines to seal", h.queues.events), queue("Webhooks to send", h.queues.webhooks), queue("Mails to send", h.queues.mails),
      { part: "Jobs that failed", now: `${h.failed_jobs.toLocaleString("en-IN")} today and yesterday`, tone: h.failed_jobs ? "wait" : "ok", word: h.failed_jobs ? "Look at the log" : "None" },
    ];
    return <>
      <Table label="Health" rows={rows} id={(r) => r.part} columns={[{ head: "Part", cell: (r) => <b>{r.part}</b> }, { head: "Now", cell: (r) => r.now }, { head: "State", cell: (r) => <Tag tone={r.tone}>{r.word}</Tag> }]} />
      <Card title="Shops with trouble, today and yesterday">{h.tenants.length ? <Table label="Shops with trouble" rows={h.tenants} id={(t) => t.tenant_id} columns={[{ head: "Shop", cell: (t) => <Link to={`/tenants/${t.tenant_id}`}>{names.find((x) => x.id === t.tenant_id)?.name ?? t.tenant_id}</Link> }, { head: "Answers with an error", right: true, cell: (t) => t.errors.toLocaleString("en-IN") }, { head: "Failed jobs", right: true, cell: (t) => t.failed_jobs.toLocaleString("en-IN") }]} /> : <p className="soft">None.</p>}</Card>
      <p className="small soft">Version {h.version}. The log has the reasons, by request id.</p>
    </>;
  }}</Load></Page>;
}
const ACTION: Record<string, string> = { "tenant.created": "Opened the shop", "tenant.changed": "Changed the name or plan", "tenant.activated": "Opened the shop again", "tenant.suspended": "Suspended the shop", "tenant.closed": "Closed the shop for good", "tenant.kept": "Kept a closing shop", "plan.saved": "Changed a plan" };
/** Only ids, codes and numbers stand in it, so it is shown as it is. */
const details = (d: unknown) => typeof d === "object" && d !== null ? Object.entries(d).map(([k, v]) => `${k.replaceAll("_", " ")}: ${typeof v === "string" ? v : JSON.stringify(v)}`).join(", ") : "";
function TrailPage() {
  const [params, setParams] = useSearchParams(), id = params.get("tenant") ?? "", list = useList(op.trail(id || undefined)), names = useGet(op.tenants(), { stale: 60_000 }).data?.items ?? [], me = useGet(op.session(), { stale: 60_000 }).data?.id;
  const nameOf = (tenant: string) => names.find((x) => x.id === tenant)?.name ?? tenant;
  const who = (l: TrailLine) => !l.operator_id ? "The system" : l.operator_id === me ? "You" : `Operator ${l.operator_id.slice(-8)}`;
  return (
    <Page title="Trail" lead="What operators did, the newest first. Nobody can change or delete a line.">
      {id && <div className={work.filters}><span>Only <b>{nameOf(id)}</b></span><Button look="quiet" onClick={() => setParams({})}>Show every shop</Button></div>}
      <ListTable list={list} label="Trail" id={(l) => l.id} empty={<Empty title="Nothing yet">Each change to a shop or a plan leaves a line here.</Empty>} columns={[{ head: "When", cell: (l) => moment(l.at) }, { head: "Who", cell: who }, { head: "What", cell: (l) => ACTION[l.action] ?? l.action }, { head: "Shop", cell: (l) => l.tenant_id ? <Link to={`/tenants/${l.tenant_id}`}>{nameOf(l.tenant_id)}</Link> : "None" }, { head: "Details", cell: (l) => <span className="small" style={{ overflowWrap: "anywhere" }}>{details(l.detail)}</span> }]} />
    </Page>
  );
}
