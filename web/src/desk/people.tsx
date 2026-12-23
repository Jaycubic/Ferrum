// SPDX-License-Identifier: AGPL-3.0-only
import type { FullReview, ReviewReason } from "@lynerrum/client";
import * as staff from "@lynerrum/client/staff";
import { useState } from "react";
import { Link, useNavigate, useParams, useSearchParams } from "react-router";
import { useGet, useList, useSend } from "../lib/api";
import { date, moment } from "../lib/dates";
import { isStatus } from "../lib/problem";
import { ORDER, REVIEW_REASON } from "../lib/states";
import { Amount, Bones, Button, ButtonLink, Confirm, Empty, Failure, KeyValues, ListTable, Load, More, Note, SelectField, Tag, TextArea, TextField, ui, useToast } from "../ui/kit";
import { Card, Page, work } from "../ui/work";
import { useFilters } from "./filters";
import { useFresh, useStaff } from "./session";
import s from "./desk.module.css";

export function Customers() {
  const f = useFilters(), list = useList(staff.customers(f.get("q")));
  return (
    <Page title="Customers"><div className={work.filters}><div className={work.grow}><TextField label="Find a customer" required={false} type="search" placeholder="Full email or phone" hint="Contact details are sealed, so type all of it." value={f.text} onChange={(e) => f.type(e.target.value)} /></div></div>
      <ListTable list={list} label="Customers" id={(c) => c.id} empty={<Empty title={f.get("q") ? "No customer matches" : "No customers yet"}>{f.get("q") ? "Type the full email address or phone number." : "People appear here after their first order."}</Empty>}
        columns={[{ head: "Name", cell: (c) => <Link to={`/customers/${c.id}`}>{c.name || c.email}</Link> }, { head: "Email", cell: (c) => c.email }, { head: "Since", cell: (c) => date(c.created_at) }, { head: "Orders", right: true, cell: (c) => c.orders }, { head: "Spent", right: true, cell: (c) => <Amount of={c.spent} /> }, { head: "Kind", cell: (c) => c.organisation_id ? <Tag tone="go">Trade</Tag> : <span className="soft">Shopper</span> }]} />
    </Page>
  );
}
export function CustomerPage() {
  const { id = "" } = useParams(), q = useGet(staff.customer(id)), { can } = useStaff(), [asking, setAsking] = useState(false), go = useNavigate(), say = useToast(), fresh = useFresh();
  const orders = useList(q.data && can("orders:read") ? staff.orders({ q: q.data.email }) : null), erase = useSend(staff.eraseCustomer, { again: fresh.again, refresh: ["/v1/customers"], done: () => { say("Personal data erased."); void go("/customers"); } });
  return (
    <Load of={q} gone={(e) => isStatus(e, 404) ? <Empty title="This customer does not exist" action={<ButtonLink to="/customers">Go to customers</ButtonLink>}>Their data may have been erased.</Empty> : undefined}>{(c) => (
      <Page title={c.name || c.email} back={["/customers", "Customers"]} lead={`Customer since ${date(c.created_at)}`} actions={can("customers:write") && <Button look="danger" onClick={() => setAsking(true)}>Erase personal data</Button>}>
        <div className={work.cols}>
          <Card title="Orders">{can("orders:read") ? <ListTable list={orders} label="Orders of this customer" id={(o) => o.id} empty={<Empty title="No orders yet" />} columns={[{ head: "Order", cell: (o) => <Link to={`/orders/${o.id}`}>{o.number}</Link> }, { head: "Placed", cell: (o) => moment(o.placed_at) }, { head: "State", cell: (o) => <Tag tone={ORDER[o.state][0]}>{ORDER[o.state][1]}</Tag> }, { head: "Total", right: true, cell: (o) => <Amount of={o.total} /> }]} /> : <p className="soft">You need the permission to read orders.</p>}</Card>
          <Card title="Contact"><KeyValues rows={[["Email", <a key="e" href={`mailto:${c.email}`}>{c.email}</a>], ["Phone", c.phone], ["Orders", c.orders], ["Spent", <Amount key="s" of={c.spent} />], ["Offers by email", c.marketing_consent ? "Asked for them" : "Did not ask for them"], ["Trade account", c.organisation_id && can("trade:read") && <Link key="t" to={`/trade/${c.organisation_id}`}>Open</Link>]]} /></Card>
        </div>
        <Confirm title={`Erase ${c.name || c.email}?`} open={asking} onClose={() => setAsking(false)} yes="Erase personal data" danger busy={erase.busy} error={erase.error} onYes={() => void erase.run(c.id)}><p>Name, email, phone and addresses are removed for good. Orders and invoices stay without them, because tax law asks for that.</p><Note tone="wait">This cannot be undone.</Note></Confirm>{fresh.dialog}
      </Page>
    )}</Load>
  );
}
export function Reviews() {
  const [params, setParams] = useSearchParams(), state = params.get("state") ?? "pending", list = useList(staff.reviews(state));
  return (
    <Page title="Reviews" lead="Publish honest reviews, also the bad ones. Refuse only abuse, personal data or the wrong product.">
      <div className={ui.tabs} role="group" aria-label="Reviews by state">{[["pending", "To read"], ["published", "Published"], ["rejected", "Refused"]].map(([v = "", l]) => <button key={v} type="button" aria-pressed={v === state} onClick={() => setParams({ state: v })}>{l}</button>)}</div>
      {list.loading ? <Bones /> : list.error ? <Failure error={list.error} retry={list.retry} /> : <Card>{list.items.length ? <ul>{list.items.map((r) => <Row key={r.id} of={r} pending={state === "pending"} />)}</ul> : <Empty title={state === "pending" ? "No reviews to read" : "Nothing here"}>Only people who bought a product can write about it.</Empty>}</Card>}<More list={list} />
    </Page>
  );
}
function Row({ of: r, pending }: { of: FullReview; pending: boolean }) {
  const { can } = useStaff(), say = useToast(), [reply, setReply] = useState(r.reply ?? ""), [open, setOpen] = useState(false), [why, setWhy] = useState<ReviewReason | "">(""), [refusing, setRefusing] = useState(false), send = useSend(staff.saveReview, { refresh: ["/v1/reviews", "/v1/reports/today"], done: (_a, _id, body) => { setOpen(false); setRefusing(false); say(body.state === "published" ? "Review published." : "Review refused."); } });
  const act = (state: "published" | "rejected") => void send.run(r.id, { state, reason: state === "rejected" ? why || null : null, reply: reply.trim() || null });
  return (
    <li className={s.said}><div><b>{r.rating} out of 5. {r.title}</b><p style={{ maxWidth: "68ch" }}>{r.text}</p><p className="small soft">{r.author}, {date(r.created_at)}{r.verified_purchase && ", bought it here"}</p>{r.reason && <p className="small">Refused: {REVIEW_REASON[r.reason].toLowerCase()}. Only the writer and staff see this.</p>}{!open && r.reply && <p><b>Your answer:</b> {r.reply}</p>}</div>
      {can("orders:write") && <>{open && <TextArea label="Answer in public" optional maxLength={1000} value={reply} onChange={(e) => setReply(e.target.value)} />}<Failure error={send.error} /><div className={ui.row}>{pending ? <><Button look="primary" busy={send.busy} onClick={() => act("published")}>Publish{open && reply.trim() ? " with answer" : ""}</Button><Button onClick={() => setRefusing(true)}>Refuse</Button></> : open && <Button look="primary" busy={send.busy} onClick={() => act("published")}>Save answer</Button>}{!open && <Button look="quiet" onClick={() => setOpen(true)}>{r.reply ? "Change answer" : "Answer"}</Button>}{!pending && r.state === "published" && !open && <Button look="quiet" onClick={() => setRefusing(true)}>Take it down</Button>}{!pending && r.state === "rejected" && !open && <Button look="quiet" busy={send.busy} onClick={() => act("published")}>Publish after all</Button>}</div></>}
      <Confirm title="Refuse this review?" open={refusing} onClose={() => setRefusing(false)} yes="Refuse review" danger busy={send.busy} error={send.error} onYes={() => { if (why) act("rejected"); }}><p>The writer sees the reason. A low rating is not one.</p><SelectField label="Reason" value={why} error={!why ? "Choose a reason." : undefined} onChange={(e) => setWhy(e.target.value as ReviewReason | "")}><option value="">Choose a reason</option>{Object.entries(REVIEW_REASON).map(([v, l]) => <option key={v} value={v}>{l}</option>)}</SelectField></Confirm></li>
  );
}
