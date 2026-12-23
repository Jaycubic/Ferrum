// SPDX-License-Identifier: AGPL-3.0-only
import type { Member, Money } from "@lynerrum/client";
import * as trade from "@lynerrum/client/trade";
import { useState } from "react";
import { useSearchParams } from "react-router";
import { useGet, useList, useSend } from "../lib/api";
import { date, daysAgo, isoDay, rangeProblem } from "../lib/dates";
import { isEmail } from "../lib/india";
import { Icon } from "../ui/icons";
import { Amount, Button, Confirm, Dialog, Empty, Failure, IconButton, ListTable, Load, MoneyField, SelectField, Table, TextField, ui, useForm, useToast } from "../ui/kit";
import { Card, Page, work } from "../ui/work";
import { creditLeft, useTrade } from "./session";
import s from "./trade.module.css";

export function StatementPage() {
  const me = useTrade(), o = me.organisation, [params, setParams] = useSearchParams(), from = params.get("from") ?? daysAgo(89), to = params.get("to") ?? isoDay(new Date()), wrong = rangeProblem(from, to), q = useGet(wrong ? null : trade.statement(from, to), { keep: true }), used = o.credit_limit.amount ? Math.max(0, Math.min(100, Math.round((o.credit_used.amount * 100) / o.credit_limit.amount))) : 0, set = (next: Record<string, string>) => setParams({ from, to, ...next }, { replace: true });
  return (
    <Page title="Statement and credit" actions={<Button onClick={() => window.print()}><Icon name="print" size={16} />Print</Button>}>
      {o.credit_limit.amount > 0 && <Card><p><b className={s.total}><Amount of={creditLeft(me)} /></b> free to order, of a limit of <Amount of={o.credit_limit} /></p><div className={s.meter} role="meter" aria-label="Credit used" aria-valuemin={0} aria-valuemax={100} aria-valuenow={used}><i style={{ width: `${used}%` }} /></div><p className="small soft"><Amount of={o.credit_used} /> is used. You pay each invoice within {o.terms_days} days.</p></Card>}
      <div className={work.filters} data-noprint><TextField label="From" type="date" max={to} value={from} onChange={(e) => e.target.value && set({ from: e.target.value })} /><TextField label="To" type="date" value={to} error={wrong} onChange={(e) => e.target.value && set({ to: e.target.value })} /></div>
      {!wrong && <Load of={q}>{(x) => <div className={work.cols}><Table label="Statement" id={(e, i) => `${e.at}${i}`} rows={[{ at: "", text: "Balance before", debit: null, credit: null, balance: x.opening }, ...x.entries, { at: "", text: "Balance now", debit: null, credit: null, balance: x.closing }]} columns={[{ head: "Date", cell: (e) => e.at && date(e.at) }, { head: "What", cell: (e) => e.at ? e.text : <b>{e.text}</b> }, { head: "You owe", right: true, cell: (e) => e.debit && <Amount of={e.debit} exact /> }, { head: "You paid", right: true, cell: (e) => e.credit && <Amount of={e.credit} exact /> }, { head: "Balance", right: true, cell: (e) => <Amount of={e.balance} exact /> }]} /><Card title="To pay">{x.due.length ? <dl className={s.sums}>{x.due.map((d) => <div key={d.date} className={s.due}><dt>By {date(d.date)}</dt><dd><Amount of={d.amount} /></dd></div>)}</dl> : <p className="soft">Nothing is due.</p>}</Card></div>}</Load>}
    </Page>
  );
}
const ROLE: Record<Member["role"], string> = { buyer: "Orders", approver: "Orders and approves", admin: "Manages the account" };
export function Members() {
  const list = useList(trade.members()), me = useTrade().member, say = useToast(), [edit, setEdit] = useState<Member | "new" | null>(null), [drop, setDrop] = useState<Member | null>(null), remove = useSend(trade.removeMember, { refresh: ["/trade/members"], done: () => { setDrop(null); say("Removed."); } });
  return (
    <Page title="People" lead="Who may order for your business, and up to how much." actions={<Button look="primary" onClick={() => setEdit("new")}><Icon name="plus" size={16} />Add person</Button>}>
      <ListTable list={list} label="People" id={(m) => m.id} empty={<Empty title="Only you so far" />} columns={[{ head: "Name", cell: (m) => <>{m.name || m.email}{m.id === me.id && <span className="soft"> (you)</span>}<br /><span className="small soft">{m.email}</span></> }, { head: "Role", cell: (m) => ROLE[m.role] }, { head: "Limit for one order", right: true, cell: (m) => m.order_limit ? <Amount of={m.order_limit} /> : <span className="soft">None</span> }, { head: "Action", hideHead: true, right: true, cell: (m) => <span className={ui.row} style={{ flexWrap: "nowrap", justifyContent: "flex-end" }}><Button onClick={() => setEdit(m)} aria-label={`Change ${m.name || m.email}`}>Change</Button><IconButton icon="trash" label={`Remove ${m.name || m.email}`} disabled={m.id === me.id} onClick={() => setDrop(m)} /></span> }]} />
      {edit && <EditMember of={edit} onClose={() => setEdit(null)} />}<Confirm title={`Remove ${drop?.name || drop?.email || ""}?`} open={drop !== null} onClose={() => setDrop(null)} yes="Remove" danger busy={remove.busy} error={remove.error} onYes={() => { if (drop) void remove.run(drop.id); }}><p>They can no longer order. Their past orders stay.</p></Confirm>
    </Page>
  );
}
function EditMember({ of, onClose }: { of: Member | "new"; onClose: () => void }) {
  const old = of === "new" ? null : of, say = useToast(), currency = useTrade().organisation.credit_limit.currency, [limit, setLimit] = useState<Money | null>(old?.order_limit ?? null), form = useForm({ email: old?.email ?? "", name: old?.name ?? "", role: old?.role ?? "buyer" }, (v) => ({ email: !isEmail(v.email.trim()) && "Type an email address.", name: !v.name.trim() && "Type a name." }));
  const options = { refresh: ["/trade/members"], done: () => { say("Saved."); onClose(); } }, add = useSend(trade.addMember, options), save = useSend(trade.saveMember, options);
  return <Dialog title={old ? "Change person" : "Add a person"} open onClose={onClose}><form className={ui.stack} noValidate onSubmit={form.submit((v) => { const body = { email: v.email.trim(), name: v.name.trim(), role: v.role, order_limit: v.role !== "admin" && limit && limit.amount > 0 ? limit : null }; if (old) void save.run(old.id, body); else void add.run(body); })}><TextField label="Name" {...form.bind("name")} /><TextField label="Email" type="email" readOnly={old !== null} hint={old ? "This cannot change. For a new address, remove this person and add them again." : undefined} {...form.bind("email")} /><SelectField label="Role" {...form.bind("role")}>{Object.entries(ROLE).map(([v, l]) => <option key={v} value={v}>{l}</option>)}</SelectField>{form.values.role === "admin" ? <p className="small soft">An admin has no limit.</p> : <MoneyField label="Limit for one order" optional currency={currency} value={limit} onAmount={setLimit} hint={form.values.role === "buyer" ? "A larger order waits for an approver." : "They can neither place nor approve a larger order alone."} />}<Failure error={add.error ?? save.error} /><Button type="submit" look="primary" busy={add.busy || save.busy}>Save person</Button></form></Dialog>;
}
