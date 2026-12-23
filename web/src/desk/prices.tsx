// SPDX-License-Identifier: AGPL-3.0-only
import type { Money, PriceList, PriceRow, Promotion } from "@lynerrum/client";
import * as staff from "@lynerrum/client/staff";
import { useState } from "react";
import { Link, useParams } from "react-router";
import { useGet, useList, useSend } from "../lib/api";
import { date, moment, toLocalInput } from "../lib/dates";
import { format, percent } from "../lib/money";
import { Icon } from "../ui/icons";
import { Amount, Button, Check, Dialog, Empty, Failure, IconButton, ListTable, Load, MoneyField, Note, Proof, SelectField, Tag, TextField, ui, useForm, useToast } from "../ui/kit";
import { Page, work } from "../ui/work";
import { useFilters } from "./filters";
import { CategoryChecks } from "./products";
import { useStaff } from "./session";
import s from "./desk.module.css";

export function PriceLists() {
  const list = useList(staff.priceLists()), { can } = useStaff(), [edit, setEdit] = useState<PriceList | "new" | null>(null);
  return (
    <Page title="Prices" lead="Shop prices are for everyone. A contract list is for trade accounts you give it to." actions={can("prices:write") && <Button look="primary" onClick={() => setEdit("new")}><Icon name="plus" size={16} />Add contract list</Button>}>
      <ListTable list={list} label="Price lists" id={(l) => l.id} empty={<Empty title="No price lists">Every shop has one list. Reload the page if it does not appear.</Empty>}
        columns={[{ head: "List", cell: (l) => <Link to={`/prices/${l.id}`}>{l.name}</Link> }, { head: "For", cell: (l) => l.kind === "base" ? "Everyone" : "Trade accounts" }, { head: "GST", cell: (l) => l.tax_inclusive ? "Inside the price" : "Added at checkout" }, { head: "Currency", cell: (l) => l.currency }, { head: "State", cell: (l) => l.active ? <Tag tone="ok">In use</Tag> : <Tag>Off</Tag> }, { head: "Action", hideHead: true, right: true, cell: (l) => can("prices:write") && <Button onClick={() => setEdit(l)} aria-label={`Change ${l.name}`}>Change</Button> }]} />
      {edit && <EditList of={edit} onClose={() => setEdit(null)} />}
    </Page>
  );
}
function EditList({ of, onClose }: { of: PriceList | "new"; onClose: () => void }) {
  const old = of === "new" ? null : of, say = useToast(), form = useForm({ name: old?.name ?? "", tax: old?.tax_inclusive ?? false, active: old?.active ?? true }, (v) => ({ name: !v.name.trim() && "Give the list a name." }));
  const options = { refresh: ["/v1/price-lists"], done: () => { say("Price list saved."); onClose(); } }, create = useSend(staff.createPriceList, options), save = useSend(staff.savePriceList, options);
  return <Dialog title={old ? "Change price list" : "Add a contract list"} open onClose={onClose}><form className={ui.stack} noValidate onSubmit={form.submit((v) => { const body = { name: v.name.trim(), currency: old?.currency ?? "INR", kind: old?.kind ?? "contract" as const, tax_inclusive: v.tax, active: v.active }; if (old) void save.run(old.id, body); else void create.run(body); })}><TextField label="Name" {...form.bind("name")} /><Check label="Prices already include GST" checked={form.values.tax} onChange={(e) => form.set("tax", e.target.checked)} /><Check label="In use" checked={form.values.active} disabled={old?.kind === "base"} onChange={(e) => form.set("active", e.target.checked)} /><Failure error={create.error ?? save.error} /><Button type="submit" look="primary" busy={create.busy || save.busy}>Save list</Button></form></Dialog>;
}
export function PriceListPage() {
  const { id = "" } = useParams(), f = useFilters(), lists = useList(staff.priceLists()), now = lists.items.find((l) => l.id === id), list = useList(staff.prices(id, f.get("q"))), { can } = useStaff(), [row, setRow] = useState<PriceRow | null>(null), [past, setPast] = useState<PriceRow | null>(null);
  return (
    <Page title={now?.name ?? "Price list"} back={["/prices", "Prices"]} lead={now && (now.tax_inclusive ? "Prices include GST." : "GST is added to these prices.")}>
      <div className={work.filters}><div className={work.grow}><TextField label="Find a product" required={false} type="search" placeholder="Name or code" value={f.text} onChange={(e) => f.type(e.target.value)} /></div></div>
      <ListTable list={list} label="Prices" id={(r) => r.variant_id} empty={<Empty title="No product matches">Try a shorter word.</Empty>}
        columns={[{ head: "Product", cell: (r) => <>{r.title}<br /><span className="small soft">{r.sku}</span></> }, { head: "Price", right: true, cell: (r) => r.tiers[0] ? <Amount of={r.tiers[0].unit} /> : <Tag tone="wait">No price</Tag> }, { head: "Quantity prices", cell: (r) => r.tiers.length > 1 ? r.tiers.slice(1).map((t) => `${format(t.unit)} from ${t.min_quantity}`).join(", ") : <span className="soft">None</span> }, { head: "Action", hideHead: true, right: true, cell: (r) => <span className={ui.row} style={{ justifyContent: "flex-end", flexWrap: "nowrap" }}>{now?.kind === "base" && <Button look="quiet" onClick={() => setPast(r)} aria-label={`Price history of ${r.title}`}>History</Button>}{can("prices:write") && <Button onClick={() => setRow(r)} aria-label={`Change the price of ${r.title}`}>Change</Button>}</span> }]} />
      {row && now && <EditPrice list={now} row={row} onClose={() => setRow(null)} />}{past && <History row={past} onClose={() => setPast(null)} />}
    </Page>
  );
}
function EditPrice({ list, row, onClose }: { list: PriceList; row: PriceRow; onClose: () => void }) {
  const say = useToast(), [tiers, setTiers] = useState<{ min: number; unit: Money | null }[]>(() => row.tiers.length ? row.tiers.map((t) => ({ min: t.min_quantity, unit: t.unit })) : [{ min: 1, unit: null }]), [bad, setBad] = useState("");
  const send = useSend(staff.setPrice, { refresh: ["/v1/price-lists", "/v1/variants"], done: () => { say("Price saved."); onClose(); } });
  const set = (i: number, next: Partial<(typeof tiers)[number]>) => setTiers((old) => old.map((t, n) => n === i ? { ...t, ...next } : t));
  const submit = () => { const clean = tiers.flatMap((t) => t.unit && t.unit.amount > 0 ? [{ min_quantity: t.min, unit: t.unit }] : []).sort((a, b) => a.min_quantity - b.min_quantity);
    if (clean.length !== tiers.length) setBad("Type a price in every row."); else if (new Set(clean.map((t) => t.min_quantity)).size !== clean.length) setBad("Two rows start at the same quantity."); else if (clean.some((t, i) => i > 0 && t.unit.amount >= (clean[i - 1]?.unit.amount ?? 0))) setBad("A larger quantity needs a lower price."); else { setBad(""); void send.run(list.id, row.variant_id, clean); } };
  return <Dialog title="Change price" open onClose={onClose}><form className={ui.stack} noValidate onSubmit={(e) => { e.preventDefault(); submit(); }}><p><b>{row.title}</b><br /><span className="soft">{list.name}</span></p>
    <div className={s.tiers}>{tiers.map((t, i) => <div key={i}><TextField label="From" hideLabel={i > 0} inputMode="numeric" disabled={i === 0} value={t.min || ""} onChange={(e) => set(i, { min: Number(e.target.value.replace(/\D/g, "")) })} /><MoneyField label="Price for one" hideLabel={i > 0} currency={list.currency} value={t.unit} onAmount={(m) => set(i, { unit: m })} />{i > 0 ? <IconButton icon="trash" label={`Remove the price from ${t.min}`} onClick={() => setTiers((old) => old.filter((_, n) => n !== i))} /> : <span style={{ width: 36 }} />}</div>)}</div>
    <div><Button onClick={() => setTiers((old) => [...old, { min: (old.at(-1)?.min ?? 1) * 2 || 10, unit: null }])}><Icon name="plus" size={16} />Add a quantity price</Button></div>
    {bad && <p className={ui.bad} role="alert">{bad}</p>}{list.kind === "base" && <Proof title="What shoppers will see">The shop shows the lowest price of the 30 days before a price drop. It comes from the history and nobody can type it.</Proof>}<Failure error={send.error} /><Button type="submit" look="primary" busy={send.busy}>Save price</Button></form></Dialog>;
}
function History({ row, onClose }: { row: PriceRow; onClose: () => void }) {
  const q = useGet(staff.priceHistory(row.variant_id));
  return <Dialog title="Price history" open onClose={onClose}><p><b>{row.title}</b></p><Load of={q}>{(all) => all.length ? <ol className={s.history}>{all.map((h, i) => { const before = all[i + 1]; return <li key={h.at}><time dateTime={h.at}>{date(h.at)}</time><b>{h.unit ? <Amount of={h.unit} /> : "Taken off the list"}</b><span className="soft">{!before ? "First price" : h.unit && before.unit ? <Amount sign of={{ ...h.unit, amount: h.unit.amount - before.unit.amount }} /> : ""}</span></li>; })}</ol> : <Empty title="No price yet" />}</Load></Dialog>;
}

const live = (p: Promotion): ["ok" | "wait" | "plain", string] => !p.active ? ["plain", "Off"] : p.ends_at && Date.parse(p.ends_at) < Date.now() ? ["plain", "Ended"] : Date.parse(p.starts_at) > Date.now() ? ["wait", "Starts later"] : ["ok", "Running"];
export function Offers() {
  const list = useList(staff.promotions()), { can } = useStaff(), [edit, setEdit] = useState<Promotion | "new" | null>(null);
  return (
    <Page title="Offers" lead="Every offer shows its reason and its real end date in the shop." actions={can("prices:write") && <Button look="primary" onClick={() => setEdit("new")}><Icon name="plus" size={16} />Add offer</Button>}>
      <ListTable list={list} label="Offers" id={(p) => p.id} empty={<Empty title="No offers yet">Give a discount by itself, or with a coupon code.</Empty>}
        columns={[{ head: "Offer", cell: (p) => p.name }, { head: "Code", cell: (p) => p.code ?? <span className="soft">Works by itself</span> }, { head: "Discount", right: true, cell: (p) => p.kind === "percent" ? percent(p.percent_bp ?? 0) : p.amount && <Amount of={p.amount} /> }, { head: "State", cell: (p) => { const [tone, word] = live(p); return <Tag tone={tone}>{word}</Tag>; } }, { head: "Ends", cell: (p) => p.ends_at ? moment(p.ends_at) : "No end" }, { head: "Used", right: true, cell: (p) => p.max_uses ? `${p.uses} of ${p.max_uses}` : p.uses }, { head: "Action", hideHead: true, right: true, cell: (p) => can("prices:write") && <Button onClick={() => setEdit(p)} aria-label={`Change ${p.name}`}>Change</Button> }]} />
      {edit && <EditOffer of={edit} onClose={() => setEdit(null)} />}
    </Page>
  );
}
function EditOffer({ of, onClose }: { of: Promotion | "new"; onClose: () => void }) {
  const old = of === "new" ? null : of, say = useToast(), cats = useGet(staff.categories(), { stale: 300_000 }).data ?? [], [amount, setAmount] = useState<Money | null>(old?.amount ?? null), [least, setLeast] = useState<Money | null>(old?.min_total ?? null), [tried, setTried] = useState(false), [chosen, setChosen] = useState(old?.category_ids ?? []);
  const form = useForm({ name: old?.name ?? "", code: old?.code ?? "", kind: old?.kind ?? "percent", percent: old?.percent_bp ? String(old.percent_bp / 100) : "", starts: toLocalInput(old?.starts_at ?? new Date().toISOString()), ends: old?.ends_at ? toLocalInput(old.ends_at) : "", max: old?.max_uses ? String(old.max_uses) : "", active: old?.active ?? true },
    (v) => ({ name: !v.name.trim() && "Give the offer a name. Shoppers read it.", code: v.code !== "" && !/^[A-Z0-9-]{3,32}$/.test(v.code) && "Use 3 to 32 letters or digits.", percent: v.kind === "percent" && (!/^\d{1,2}(\.\d{1,2})?$/.test(v.percent) || Number(v.percent) <= 0) && "Type a percentage from 0.01 to 99.99.", starts: !v.starts && "Choose when it starts.", ends: v.ends !== "" && v.ends <= v.starts && "It must end after it starts." }));
  const options = { refresh: ["/v1/promotions"], done: () => { say("Offer saved."); onClose(); } }, create = useSend(staff.createPromotion, options), save = useSend(staff.savePromotion, options), wrong = form.values.kind === "amount" && (!amount || amount.amount < 1);
  return (
    <Dialog title={old ? "Change offer" : "Add an offer"} open onClose={onClose}><form className={ui.stack} noValidate onSubmit={(e) => { setTried(true); form.submit((v) => { if (wrong) return; const [whole = "0", part = ""] = v.percent.split("."); const body = { name: v.name.trim(), code: v.code || null, kind: v.kind, percent_bp: v.kind === "percent" ? Number(whole) * 100 + Number(part.padEnd(2, "0")) : null, amount: v.kind === "amount" ? amount : null, min_total: least && least.amount > 0 ? least : null, category_ids: chosen, product_ids: old?.product_ids ?? [], starts_at: new Date(v.starts).toISOString(), ends_at: v.ends ? new Date(v.ends).toISOString() : null, max_uses: Number(v.max) || null, active: v.active }; if (old) void save.run(old.id, body); else void create.run(body); })(e); }}>
      <TextField label="Name" hint="Shown to shoppers in “How this total is made”." maxLength={100} {...form.bind("name")} />
      <TextField label="Coupon code" optional hint="Leave empty to give it to everyone." autoCapitalize="characters" {...form.bind("code")} onChange={(e) => form.set("code", e.target.value.toUpperCase().trim())} />
      <div className={ui.two}><SelectField label="Discount" {...form.bind("kind")}><option value="percent">Percentage</option><option value="amount">Fixed amount</option></SelectField>{form.values.kind === "percent" ? <TextField label="Percent off" inputMode="decimal" {...form.bind("percent")} /> : <MoneyField label="Amount off" currency="INR" value={amount} onAmount={setAmount} error={tried && wrong ? "Type an amount." : undefined} />}</div>
      <div className={ui.two}><TextField label="Starts" type="datetime-local" {...form.bind("starts")} /><TextField label="Ends" optional type="datetime-local" {...form.bind("ends")} /></div>
      <div className={ui.two}><MoneyField label="Smallest order" optional currency="INR" value={least} onAmount={setLeast} /><TextField label="Times it can be used" optional inputMode="numeric" {...form.bind("max")} onChange={(e) => form.set("max", e.target.value.replace(/\D/g, ""))} /></div>
      <details><summary>Only for some categories ({chosen.length || "all"})</summary><CategoryChecks all={cats} chosen={chosen} onChange={setChosen} /></details>
      <Check label="Switched on" checked={form.values.active} onChange={(e) => form.set("active", e.target.checked)} />
      {!form.values.ends && !form.values.code && <Note tone="wait">An offer without an end soon becomes the normal price. The shop then stops showing the old price beside it.</Note>}
      <Failure error={create.error ?? save.error} /><Button type="submit" look="primary" busy={create.busy || save.busy}>Save offer</Button>
    </form></Dialog>
  );
}
