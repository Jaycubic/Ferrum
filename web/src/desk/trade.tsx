// SPDX-License-Identifier: AGPL-3.0-only
import type { Id, Money, Organisation, OrganisationPayment } from "@lynerrum/client";
import * as staff from "@lynerrum/client/staff";
import { useState } from "react";
import { Link, useNavigate, useParams } from "react-router";
import { useGet, useList, useSend } from "../lib/api";
import { date } from "../lib/dates";
import { isEmail, isGstin, isPhone } from "../lib/india";
import { format, zero } from "../lib/money";
import { isStatus } from "../lib/problem";
import { ORGANISATION } from "../lib/states";
import { Icon } from "../ui/icons";
import { Amount, Bones, Button, ButtonLink, Check, Confirm, Dialog, Empty, Failure, IconButton, KeyValues, ListTable, Load, MoneyField, More, Note, SelectField, Tag, TextArea, TextField, ui, useDebounced, useForm, useToast } from "../ui/kit";
import { Card, Page, work } from "../ui/work";
import { useFresh, useStaff } from "./session";
import s from "./desk.module.css";

const KIND = { buyer: "Buys from you", supplier: "Supplies you", both: "Buys and supplies" };
export const ROLE = { buyer: "Can order", approver: "Can approve orders", admin: "Manages the account" };
export function Organisations() {
  const list = useList(staff.organisations()), { can } = useStaff(), [adding, setAdding] = useState(false), go = useNavigate();
  const sorted = { ...list, items: [...list.items].sort((a, b) => Number(b.state === "pending") - Number(a.state === "pending")) };
  return (
    <Page title="Trade accounts" lead="Businesses that buy at contract prices, and suppliers." actions={can("trade:write") && <Button look="primary" onClick={() => setAdding(true)}><Icon name="plus" size={16} />Add account</Button>}>
      <ListTable list={sorted} label="Trade accounts" id={(o) => o.id} empty={<Empty title="No trade accounts yet">Businesses can apply at /trade-desk, or you add them here.</Empty>}
        columns={[{ head: "Business", cell: (o) => <Link to={`/trade/${o.id}`}>{o.name}</Link> }, { head: "State", cell: (o) => <Tag tone={ORGANISATION[o.state][0]}>{ORGANISATION[o.state][1]}</Tag> }, { head: "Kind", cell: (o) => KIND[o.kind] }, { head: "GSTIN", cell: (o) => o.gstin ?? <span className="soft">None</span> }, { head: "Credit used", right: true, cell: (o) => o.credit_limit.amount ? <><Amount of={o.credit_used} /> <span className="soft">of {format(o.credit_limit)}</span></> : <span className="soft">No credit</span> }]} />
      {adding && <EditOrganisation of={null} onClose={() => setAdding(false)} onSaved={(o) => void go(`/trade/${o.id}`)} />}
    </Page>
  );
}
const percentUsed = (o: Organisation) => (o.credit_limit.amount ? Math.max(0, Math.min(100, Math.round((o.credit_used.amount * 100) / o.credit_limit.amount))) : 0);
export function OrganisationPage() {
  const { id = "" } = useParams(), q = useGet(staff.organisation(id)), lists = useList(staff.priceLists()), members = useList(staff.members(id)), { can } = useStaff(), write = can("trade:write"), say = useToast(), [open, setOpen] = useState<"edit" | "pay" | "member" | "supplies" | null>(null), [drop, setDrop] = useState<string | null>(null);
  const remove = useSend(staff.removeMember, { refresh: ["/v1/organisations"], done: () => { setDrop(null); say("Removed from the account."); } }), used = q.data ? percentUsed(q.data) : 0;
  return (
    <Load of={q} gone={(e) => isStatus(e, 404) ? <Empty title="This account does not exist" action={<ButtonLink to="/trade">Go to trade accounts</ButtonLink>} /> : undefined}>{(o) => (
      <Page title={o.name} back={["/trade", "Trade accounts"]} lead={<><Tag tone={ORGANISATION[o.state][0]}>{ORGANISATION[o.state][1]}</Tag> {KIND[o.kind]}</>} actions={write && <><Button onClick={() => setOpen("pay")}>Record a payment</Button><Button {...(o.state === "pending" ? { look: "primary" as const } : {})} onClick={() => setOpen("edit")}>{o.state === "pending" ? "Review and approve" : "Change terms"}</Button></>}>
        {o.state === "pending" && <Note tone="wait">This business is waiting for you. Give it a price list and credit terms, then set it to active.</Note>}
        <div className={work.cols}>
          <Card title="People" actions={write && <Button onClick={() => setOpen("member")}><Icon name="plus" size={16} />Add person</Button>}><ListTable list={members} label="People on this account" id={(m) => m.id} empty={<Empty title="Nobody yet">Add the person who orders.</Empty>} columns={[{ head: "Name", cell: (m) => m.name || m.email }, { head: "Email", cell: (m) => m.email }, { head: "Role", cell: (m) => ROLE[m.role] }, { head: "Limit for one order", right: true, cell: (m) => m.order_limit ? <Amount of={m.order_limit} /> : <span className="soft">None</span> }, { head: "Action", hideHead: true, right: true, cell: (m) => write && <IconButton icon="trash" label={`Remove ${m.name || m.email}`} onClick={() => setDrop(m.id)} /> }]} /></Card>
          <Card title="Credit">{o.credit_limit.amount > 0 ? <><p><b className={s.figure}><Amount of={{ ...o.credit_limit, amount: Math.max(0, o.credit_limit.amount - o.credit_used.amount) }} /></b> left of <Amount of={o.credit_limit} /></p><div className={s.meter} data-high={used >= 90 || undefined} role="meter" aria-label="Credit used" aria-valuemin={0} aria-valuemax={100} aria-valuenow={used}><i style={{ width: `${used}%` }} /></div></> : <p className="soft">This account pays before dispatch.</p>}<KeyValues rows={[["Pays within", o.terms_days ? `${o.terms_days} days` : "At once"], ["Smallest order", o.minimum_order && <Amount key="m" of={o.minimum_order} />], ["Price list", lists.items.find((l) => l.id === o.price_list_id)?.name ?? "Shop prices"], ["GSTIN", o.gstin], ["Phone", o.phone && <a key="t" href={`tel:${o.phone}`}>{o.phone}</a>]]} /></Card>
        </div>
        <Payments of={o} />
        {o.kind !== "buyer" && <Supplies of={o} onChoose={write ? () => setOpen("supplies") : null} />}
        {open === "edit" && <EditOrganisation of={o} onClose={() => setOpen(null)} onSaved={() => setOpen(null)} />}{open === "pay" && <Payment of={o} onClose={() => setOpen(null)} />}{open === "supplies" && <ChooseSupplies of={o} onClose={() => setOpen(null)} />}{open === "member" && <AddMember org={o.id} currency={o.credit_limit.currency} onClose={() => setOpen(null)} />}
        <Confirm title="Remove this person?" open={drop !== null} onClose={() => setDrop(null)} yes="Remove" danger busy={remove.busy} error={remove.error} onYes={() => { if (drop) void remove.run(o.id, drop); }}><p>They can no longer order for {o.name}. Their past orders stay.</p></Confirm>
      </Page>
    )}</Load>
  );
}
function EditOrganisation({ of: o, onClose, onSaved }: { of: Organisation | null; onClose: () => void; onSaved: (o: Organisation) => void }) {
  const lists = useList(staff.priceLists()), say = useToast(), fresh = useFresh(), currency = o?.credit_limit.currency ?? "INR", [limit, setLimit] = useState<Money | null>(o?.credit_limit ?? zero(currency)), [least, setLeast] = useState<Money | null>(o?.minimum_order ?? null);
  const form = useForm({ name: o?.name ?? "", gstin: o?.gstin ?? "", phone: o?.phone ?? "", kind: o?.kind ?? "buyer", state: o?.state === "pending" ? "active" : o?.state ?? "active", list: o?.price_list_id ?? "", terms: String(o?.terms_days ?? 0) }, (v) => ({ name: !v.name.trim() && "Type the name of the business.", gstin: v.gstin !== "" && !isGstin(v.gstin) && "This GSTIN does not pass its check.", phone: v.phone.trim() ? !isPhone(v.phone) && "Type a 10-digit phone number." : Boolean(o?.phone) && "A number can be changed, but not removed.", terms: Number(v.terms) > 365 && "Use 365 days or less." }));
  const options = { again: fresh.again, refresh: ["/v1/organisations", "/v1/reports/today"], done: (x: Organisation) => { say("Account saved."); onSaved(x); } }, create = useSend(staff.createOrganisation, options), save = useSend(staff.saveOrganisation, options);
  return (
    <><Dialog title={!o ? "Add a trade account" : o.state === "pending" ? "Review the account" : "Change terms"} open onClose={onClose}><form className={ui.stack} noValidate onSubmit={form.submit((v) => { const body = { name: v.name.trim(), gstin: v.gstin || null, phone: v.phone.replace(/[\s-]/g, "") || null, kind: v.kind, state: v.state, price_list_id: v.list || null, credit_limit: limit ?? zero(currency), terms_days: Number(v.terms) || 0, minimum_order: least && least.amount > 0 ? least : null } as staff.OrganisationInput; if (o) void save.run(o.id, body); else void create.run(body); })}>
      <TextField label="Business name" {...form.bind("name")} /><TextField label="GSTIN" optional maxLength={15} {...form.bind("gstin")} onChange={(e) => form.set("gstin", e.target.value.toUpperCase().trim())} /><TextField label="Phone" type="tel" optional={!o?.phone} {...form.bind("phone")} />
      <div className={ui.two}><SelectField label="Kind" {...form.bind("kind")}>{Object.entries(KIND).map(([v, l]) => <option key={v} value={v}>{l}</option>)}</SelectField><SelectField label="State" {...form.bind("state")}><option value="active">Active</option>{(!o || o.state === "pending") && <option value="pending">Waiting</option>}<option value="suspended">Suspended, cannot order</option></SelectField></div>
      <SelectField label="Price list" {...form.bind("list")}><option value="">Shop prices</option>{lists.items.filter((l) => l.kind === "contract").map((l) => <option key={l.id} value={l.id}>{l.name}</option>)}</SelectField>
      <div className={ui.two}><MoneyField label="Credit limit" currency={currency} value={limit} onAmount={setLimit} hint="0 means they pay first." /><TextField label="Days to pay" inputMode="numeric" {...form.bind("terms")} onChange={(e) => form.set("terms", e.target.value.replace(/\D/g, ""))} /></div>
      <MoneyField label="Smallest order" optional hint="The goods alone, without delivery and GST." currency={currency} value={least} onAmount={setLeast} /><Failure error={create.error ?? save.error} /><Button type="submit" look="primary" busy={create.busy || save.busy}>{o?.state === "pending" ? "Approve account" : "Save account"}</Button></form></Dialog>{fresh.dialog}</>
  );
}
function Payment({ of: o, onClose }: { of: Organisation; onClose: () => void }) {
  const say = useToast(), fresh = useFresh(), [amount, setAmount] = useState<Money | null>(null), [tried, setTried] = useState(false), form = useForm({ reference: "" }, (v) => ({ reference: !v.reference.trim() && "Type the bank reference, such as the UTR." })), send = useSend(staff.recordPayment, { again: fresh.again, refresh: ["/v1/organisations"], done: (_a, _id, b) => { say(`${format(b.amount)} recorded.`); onClose(); } }), wrong = !amount || amount.amount < 1;
  return <><Dialog title="Record a payment" open onClose={onClose}><form className={ui.stack} noValidate onSubmit={(e) => { setTried(true); form.submit((v) => { if (amount && !wrong) void send.run(o.id, { amount, reference: v.reference.trim() }); })(e); }}><p>{o.name} owes <b><Amount of={o.credit_used} /></b>. Record money only after it is in your bank.</p><MoneyField label="Amount received" currency={o.credit_limit.currency} value={amount} onAmount={setAmount} error={tried && wrong ? "Type the amount you received." : undefined} /><TextField label="Bank reference" maxLength={100} hint="Each transfer counts once. For a transfer that pays one order, use “Record payment” on that order instead." {...form.bind("reference")} /><Failure error={send.error} /><Button type="submit" look="primary" busy={send.busy}>Record payment</Button></form></Dialog>{fresh.dialog}</>;
}
function AddMember({ org, currency, onClose }: { org: string; currency: string; onClose: () => void }) {
  const say = useToast(), [limit, setLimit] = useState<Money | null>(null), form = useForm({ email: "", name: "", role: "buyer" }, (v) => ({ email: !isEmail(v.email.trim()) && "Type an email address.", name: !v.name.trim() && "Type a name." })), send = useSend(staff.addMember, { refresh: ["/v1/organisations"], done: () => { say("Person added. They sign in with their email."); onClose(); } });
  return <Dialog title="Add a person" open onClose={onClose}><form className={ui.stack} noValidate onSubmit={form.submit((v) => void send.run(org, { email: v.email.trim(), name: v.name.trim(), role: v.role as "buyer", order_limit: v.role !== "admin" && limit && limit.amount > 0 ? limit : null }))}><TextField label="Name" {...form.bind("name")} /><TextField label="Email" type="email" {...form.bind("email")} /><SelectField label="Role" {...form.bind("role")}>{Object.entries(ROLE).map(([v, l]) => <option key={v} value={v}>{l}</option>)}</SelectField>{form.values.role === "admin" ? <p className="small soft">An admin has no limit.</p> : <MoneyField label="Limit for one order" optional currency={currency} value={limit} onAmount={setLimit} hint={form.values.role === "buyer" ? "Larger orders wait for an approver." : "They can neither place nor approve a larger order alone."} />}<Failure error={send.error} /><Button type="submit" look="primary" busy={send.busy}>Add person</Button></form></Dialog>;
}
/** Who did it, in words. The ledger keeps "staff:<id>" or "key:<id>". */
function useNames(): (actor: string) => string {
  const { staff: me, can } = useStaff(), all = useList(can("staff:manage") ? staff.staff() : null).items;
  return (actor) => {
    const [kind, id] = actor.split(":");
    return kind === "key" ? "An API key" : id === me.id ? "You" : all.find((x) => x.id === id)?.name ?? "A colleague";
  };
}
function Payments({ of: o }: { of: Organisation }) {
  const list = useList(staff.organisationPayments(o.id)), { can } = useStaff(), name = useNames(), [undo, setUndo] = useState<OrganisationPayment | null>(null);
  return (
    <Card title="Payments"><ListTable list={list} label="Payments" id={(p) => p.id} empty={<Empty title="No payments yet">Money that you record for this account appears here.</Empty>}
      columns={[{ head: "Recorded", cell: (p) => <>{date(p.created_at)}<br /><span className="small soft">{name(p.recorded_by)}</span></> }, { head: "Bank reference", cell: (p) => <span className="num">{p.reference}</span> }, { head: "Pays for", cell: (p) => p.order_id ? <Link to={`/orders/${p.order_id}`}>One order</Link> : "The account" }, { head: "Amount", right: true, cell: (p) => p.reversed ? <s><Amount of={p.amount} /></s> : <Amount of={p.amount} /> },
        { head: "Action", hideHead: true, right: true, cell: (p) => p.reversed ? <><Tag tone="stop">Taken back</Tag><br /><span className="small soft">{date(p.reversed.at)}, {name(p.reversed.by)}: {p.reversed.reason}</span></> : p.order_id === null && can("trade:write") && <Button onClick={() => setUndo(p)} aria-label={`Take back the payment ${p.reference}`}>Take back</Button> }]} />
      {undo && <TakeBack org={o} payment={undo} onClose={() => setUndo(null)} />}</Card>
  );
}
function TakeBack({ org: o, payment: p, onClose }: { org: Organisation; payment: OrganisationPayment; onClose: () => void }) {
  const say = useToast(), fresh = useFresh(), form = useForm({ reason: "" }, (v) => ({ reason: !v.reason.trim() && "Say what was wrong." }));
  const send = useSend(staff.reversePayment, { again: fresh.again, refresh: ["/v1/organisations"], done: () => { say("Payment taken back. You can record it again with the right amount."); onClose(); } });
  return <><Dialog title="Take back this payment?" open onClose={onClose}><form className={ui.stack} noValidate onSubmit={form.submit((v) => fresh.ask(() => void send.run(o.id, p.id, v.reason.trim())))}>
    <p>Use this when <b><Amount of={p.amount} /></b> with the reference <span className="num">{p.reference}</span> was typed wrongly. {o.name} owes that amount again. Both entries stay on the statement.</p><TextArea label="What was wrong?" maxLength={1000} {...form.bind("reason")} />
    <Failure error={send.error} /><div className={ui.dfoot}><Button onClick={onClose}>Go back</Button><Button type="submit" look="danger" busy={send.busy}>Take back payment</Button></div></form></Dialog>{fresh.dialog}</>;
}
function Supplies({ of: o, onChoose }: { of: Organisation; onChoose: (() => void) | null }) {
  const q = useGet(staff.supplies(o.id));
  return <Card title="Products they send" actions={onChoose && q.data && <Button onClick={onChoose}>Choose products</Button>}><Load of={q}>{({ product_ids: all }) => all.length ? <p><b className="num">{all.length}</b> {all.length === 1 ? "product" : "products"}. Its people see the orders for these, with the addresses they go to, but no prices.</p> : <p className="soft">None yet. Choose the products that this business sends to your customers itself.</p>}</Load></Card>;
}
function ChooseSupplies({ of: o, onClose }: { of: Organisation; onClose: () => void }) {
  const q = useGet(staff.supplies(o.id)), { can } = useStaff();
  return <Dialog title={`Products that ${o.name} sends`} open onClose={onClose} wide>{can("catalog:read") ? <Load of={q}>{(x) => <SupplyList org={o.id} before={x.product_ids} onClose={onClose} />}</Load> : <Note>To choose products you also need the permission to see products. Ask the owner for it.</Note>}</Dialog>;
}
function SupplyList({ org, before, onClose }: { org: Id; before: readonly Id[]; onClose: () => void }) {
  const say = useToast(), [text, setText] = useState(""), slow = useDebounced(text.trim(), 200), list = useList(staff.products({ limit: 50, ...(slow ? { q: slow } : {}) })), [chosen, setChosen] = useState<ReadonlySet<Id>>(() => new Set(before));
  const send = useSend(staff.saveSupplies, { refresh: ["/v1/organisations"], done: () => { say("Products saved."); onClose(); } });
  const flip = (id: Id) => { const next = new Set(chosen); if (!next.delete(id)) next.add(id); setChosen(next); };
  return (
    <form className={ui.stack} onSubmit={(e) => { e.preventDefault(); void send.run(org, [...chosen]); }}>
      <TextField label="Find a product" required={false} type="search" value={text} onChange={(e) => setText(e.target.value)} />
      {list.loading ? <Bones rows={5} /> : list.error ? <Failure error={list.error} retry={list.retry} /> : list.items.length ? <fieldset className={s.picks}><legend className="sr">Products</legend>{list.items.map((p) => <Check key={p.id} label={p.title} checked={chosen.has(p.id)} onChange={() => flip(p.id)} />)}<More list={list} /></fieldset> : <p className="soft">No product matches. Try a shorter word.</p>}
      <Failure error={send.error} /><div className={ui.dfoot}><p role="status" className="soft">{chosen.size} chosen</p><Button onClick={onClose}>Go back</Button><Button type="submit" look="primary" busy={send.busy} disabled={chosen.size > 1000}>Save products</Button></div>
    </form>
  );
}
