// SPDX-License-Identifier: AGPL-3.0-only
import type { ComplianceCheck, Money } from "@lynerrum/client";
import * as staff from "@lynerrum/client/staff";
import { useState } from "react";
import { Link, useSearchParams } from "react-router";
import { api, useGet, useList } from "../lib/api";
import { ago, date, daysAgo, isoDay, moment, rangeProblem, shortDate } from "../lib/dates";
import { LEGAL_CHECKS } from "../lib/legal";
import { percent, sum } from "../lib/money";
import { hasCode } from "../lib/problem";
import { Bars, Lanes } from "../ui/chart";
import { Icon } from "../ui/icons";
import { Amount, Button, Empty, Failure, ListTable, Load, Proof, SelectField, Table, Tag, TextField, ui, useDownload, useToast } from "../ui/kit";
import { Card, Page, work } from "../ui/work";
import { useFresh, useStaff } from "./session";
import s from "./desk.module.css";

function useExport() {
  const fresh = useFresh(), download = useDownload(), say = useToast(), [state, setState] = useState<{ busy: boolean; error: unknown }>({ busy: false, error: null });
  const send = (name: staff.ExportName, from: string, to: string) => {
    setState({ busy: true, error: null });
    api.send(staff.exportCsv(name, from, to)).then((csv) => { download(`${name}-${from}-to-${to}.csv`, "text/csv", csv); say("Export downloaded. It holds personal data, so store it safely."); setState({ busy: false, error: null }); }, (error: unknown) => {
      const stale = hasCode(error, "fresh_sign_in_required");
      setState({ busy: false, error: stale ? null : error });
      if (stale) fresh.again(() => send(name, from, to));
    });
  };
  const run = (name: staff.ExportName, from: string, to: string) => fresh.ask(() => send(name, from, to));
  return { run, dialog: fresh.dialog, ...state };
}
type By = "day" | "product" | "category";
export function Sales() {
  const [params, setParams] = useSearchParams(), from = params.get("from") ?? daysAgo(29), to = params.get("to") ?? isoDay(new Date()), by = (["day", "product", "category"] as const).find((b) => b === params.get("by")) ?? "day", { can } = useStaff(), out = useExport(), [name, setName] = useState<staff.ExportName>("orders");
  const wrong = rangeProblem(from, to), q = useGet(wrong ? null : staff.sales({ from, to, by }), { keep: true }), set = (next: Record<string, string>) => setParams({ from, to, by, ...next }, { replace: true });
  const days = (label: string, n: number) => <Button key={n} aria-pressed={from === daysAgo(n - 1) && to === isoDay(new Date())} onClick={() => set({ from: daysAgo(n - 1), to: isoDay(new Date()) })}>{label}</Button>;
  return (
    <Page title="Sales">
      <div className={work.filters}><TextField label="From" type="date" max={to} value={from} onChange={(e) => e.target.value && set({ from: e.target.value })} /><TextField label="To" type="date" value={to} error={wrong} onChange={(e) => e.target.value && set({ to: e.target.value })} /><SelectField label="Show by" value={by} onChange={(e) => set({ by: e.target.value as By })}><option value="day">Day</option><option value="product">Product</option><option value="category">Category</option></SelectField><div className={ui.row} style={{ flex: "0 1 auto" }}>{days("7 days", 7)}{days("30 days", 30)}{days("90 days", 90)}{days("1 year", 365)}</div></div>
      {!wrong && <Load of={q}>{(r) => r.rows.some((x) => x.orders > 0 || x.total.amount !== 0) ? (
        <><Card><p><b className={s.figure}><Amount of={r.total} /></b> <span className="soft">from {date(from)} to {date(to)}, with GST, less what you gave back</span></p>{by === "day" ? <Bars label="Sales by day" data={r.rows.map((x) => ({ label: shortDate(x.key), long: date(x.key), value: x.total, note: `${x.orders} orders` }))} height={260} /> : <Lanes data={r.rows.slice(0, 12).map((x) => ({ label: x.label, value: x.total }))} />}</Card>
          <details open={by !== "day"}><summary>The same numbers as a table</summary><Table label="Sales" rows={by === "day" ? [...r.rows].reverse() : r.rows} id={(x) => x.key} columns={[{ head: by === "day" ? "Day" : by === "product" ? "Product" : "Category", cell: (x) => by === "day" ? date(x.key) : x.label }, { head: "Orders", right: true, cell: (x) => x.orders }, { head: "Units", right: true, cell: (x) => x.units }, { head: "Sales", right: true, cell: (x) => <Amount of={x.total} /> }]} /></details></>
      ) : <Card><Empty title="No sales in these days">Choose a longer time.</Empty></Card>}</Load>}
      {can("reports:export") && <Card title="Export"><p>One CSV file for your accounts. You confirm your password first, because it can hold personal data.</p><div className={work.filters}><SelectField label="What" value={name} onChange={(e) => setName(e.target.value as staff.ExportName)}><option value="orders">Orders</option>{can("customers:read") && <option value="customers">Customers</option>}<option value="products">Products</option><option value="gst">GST lines</option></SelectField><Button busy={out.busy} disabled={Boolean(wrong) && name !== "products"} style={{ flex: "none" }} onClick={() => out.run(name, from, to)}><Icon name="download" size={16} />Download CSV</Button></div>{name === "products" && <p className="small soft">This file has every product, whatever days you chose.</p>}<Failure error={out.error} /></Card>}{out.dialog}
    </Page>
  );
}
export function Gst() {
  const [params, setParams] = useSearchParams(), month = params.get("month") ?? isoDay(new Date()).slice(0, 7), q = useGet(/^\d{4}-\d{2}$/.test(month) ? staff.gst(month) : null, { keep: true }), out = useExport(), { can } = useStaff(), last = isoDay(new Date(Number(month.slice(0, 4)), Number(month.slice(5)), 0));
  return (
    <Page title="GST" lead="Tax on invoices less credit notes, by rate. Compare it with your GSTR-1 before you file." actions={can("reports:export") && <Button busy={out.busy} onClick={() => out.run("gst", `${month}-01`, last)}><Icon name="download" size={16} />Download lines</Button>}>
      <div className={work.filters}><TextField label="Month" type="month" value={month} max={isoDay(new Date()).slice(0, 7)} onChange={(e) => e.target.value && setParams({ month: e.target.value }, { replace: true })} /></div><Failure error={out.error} />
      <Load of={q}>{({ rows, taxable, tax }) => { const add = (...parts: Money[]): Money => sum(parts, tax.currency), all = [...rows.map((r) => ({ ...r, label: percent(r.rate_bp), tax: add(r.cgst, r.sgst, r.igst) })), { label: "Total", rate_bp: -1, taxable, tax, cgst: add(...rows.map((r) => r.cgst)), sgst: add(...rows.map((r) => r.sgst)), igst: add(...rows.map((r) => r.igst)) }]; return rows.length ? <Table label="GST by rate" rows={all} id={(r) => r.rate_bp} columns={[{ head: "Rate", cell: (r) => r.label }, { head: "Taxable value", right: true, cell: (r) => <Amount of={r.taxable} exact /> }, { head: "CGST", right: true, cell: (r) => <Amount of={r.cgst} exact /> }, { head: "SGST", right: true, cell: (r) => <Amount of={r.sgst} exact /> }, { head: "IGST", right: true, cell: (r) => <Amount of={r.igst} exact /> }, { head: "Tax", right: true, cell: (r) => <b><Amount of={r.tax} exact /></b> }]} /> : <Card><Empty title="No tax in this month">Orders appear here on the day of their invoice.</Empty></Card>; }}</Load>{out.dialog}
    </Page>
  );
}
const CHECK: Record<ComplianceCheck["state"], ["ok" | "wait" | "stop", string]> = { ok: ["ok", "In order"], attention: ["wait", "Look at this"], missing: ["stop", "Missing"] };
export function Compliance() {
  const q = useGet(staff.compliance());
  return <Page title="Compliance" lead="What Indian rules ask of an online shop. This is a check list, not legal advice."><Load of={q}>{(all) => <ul className={`${ui.panel} ${s.checks}`}>{[...all].sort((a, b) => ["missing", "attention", "ok"].indexOf(a.state) - ["missing", "attention", "ok"].indexOf(b.state)).map((c) => <li key={c.code}><Tag tone={CHECK[c.state][0]}>{CHECK[c.state][1]}</Tag><div><b>{c.title}</b><br /><span className="soft">{c.detail}</span></div>{c.link?.startsWith("/") && !c.link.startsWith("//") ? <Link to={LEGAL_CHECKS.includes(c.code) ? `${c.link}#legal` : c.link}>Open</Link> : <span />}</li>)}</ul>}</Load></Page>;
}
export function Journal() {
  const list = useList(staff.journal()), seals = useList(staff.seals()), newest = seals.items[0];
  return (
    <Page title="Journal" lead="Every order and price change, in one sequence that cannot be changed later.">
      {newest && <Proof title={`Sealed ${ago(newest.sealed_at)}: entries up to ${newest.last_seq.toLocaleString("en-IN")}`}><p>Each seal holds the fingerprint of the one before it. If anyone alters an old entry, every later seal stops matching. Run <code>lynerrum verify</code> to check it yourself.</p><p className={s.hash}>{newest.hash}</p></Proof>}
      <ListTable list={list} label="Journal" id={(e) => e.seq ?? `${e.entity_id} ${e.kind} ${e.at}`} empty={<Empty title="Nothing is written yet" />} columns={[{ head: "Entry", cell: (e) => e.seq?.toLocaleString("en-IN") ?? "Waiting" }, { head: "When", cell: (e) => moment(e.at) }, { head: "What", cell: (e) => e.kind.replace(/[._]/g, " ") }, { head: "Seal", cell: (e) => e.sealed ? <Tag tone="ok">Sealed</Tag> : <Tag tone="wait">In the next seal</Tag> }, { head: "About", cell: (e) => e.kind.startsWith("order.") ? <Link to={`/orders/${e.entity_id}`}>Open order</Link> : <span className={s.hash}>{e.entity_id.slice(0, 8)}</span> }]} />
    </Page>
  );
}
