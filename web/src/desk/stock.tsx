// SPDX-License-Identifier: AGPL-3.0-only
import type { Location, StockRow } from "@lynerrum/client";
import * as staff from "@lynerrum/client/staff";
import { useState } from "react";
import { useGet, useList, useSend } from "../lib/api";
import { isPincode, misplaced, stateName, STATES } from "../lib/india";
import { Icon } from "../ui/icons";
import { Button, ButtonLink, Check, Dialog, Empty, Failure, ListTable, Load, SelectField, Table, Tag, TextField, ui, useForm, useToast } from "../ui/kit";
import { Card, Page, work } from "../ui/work";
import { useFilters } from "./filters";
import { useStaff } from "./session";

export function Stock() {
  const f = useFilters(), low = f.get("low") === "true", { can } = useStaff(), write = can("stock:write"), list = useList(staff.stock({ q: f.get("q"), ...(low ? { low } : {}) })), places = useGet(staff.locations(), { stale: 60_000 }).data ?? [], [row, setRow] = useState<StockRow | null>(null);
  return (
    <Page title="Stock" lead="Counted live. Held units belong to buyers who are paying now." actions={<ButtonLink to="/places">Places</ButtonLink>}>
      <div className={work.filters}><div className={work.grow}><TextField label="Find a product" required={false} type="search" placeholder="Name or code" value={f.text} onChange={(e) => f.type(e.target.value)} /></div><Check label="Almost sold out" checked={low} onChange={(e) => f.set({ low: e.target.checked ? "true" : "" })} /></div>
      <ListTable list={list} label="Stock by product and place" id={(r) => r.variant_id + r.location_id} empty={<Empty title={low ? "Nothing is almost sold out" : "No stock found"}>{low ? "Products appear here when few units are left." : "Try a shorter word."}</Empty>}
        columns={[{ head: "Product", cell: (r) => <>{r.title}<br /><span className="small soft">{r.sku}</span></> }, { head: "Place", cell: (r) => r.location }, { head: "To sell", right: true, cell: (r) => <>{r.available === 0 ? <Tag tone="stop">Sold out</Tag> : r.available < 8 ? <Tag tone="wait">Low</Tag> : null} <b>{r.available}</b></> }, { head: "Held", right: true, cell: (r) => r.held }, { head: "Sold", right: true, cell: (r) => r.sold }, ...(write ? [{ head: "Action", hideHead: true, right: true, cell: (r: StockRow) => <Button onClick={() => setRow(r)} aria-label={`Receive ${r.title} at ${r.location}`}>Receive</Button> }] : [])]} />
      {row && <Receive row={row} places={places} onClose={() => setRow(null)} />}
    </Page>
  );
}
function Receive({ row, places, onClose }: { row: StockRow; places: readonly Location[]; onClose: () => void }) {
  const say = useToast(), form = useForm({ quantity: "", place: row.location_id }, (v) => ({ quantity: !(Number(v.quantity) >= 1 && Number(v.quantity) <= 1_000_000) && "Type a number from 1 to 1,000,000." }));
  const send = useSend(staff.receiveStock, { refresh: ["/v1/stock", "/v1/reports/today"], done: (level) => { say(`${level.available} to sell now.`); onClose(); } });
  return <Dialog title="Receive stock" open onClose={onClose}><form className={ui.stack} noValidate onSubmit={form.submit((v) => void send.run({ variant_id: row.variant_id, location_id: v.place, quantity: Number(v.quantity) }))}><p><b>{row.title}</b><br /><span className="soft">{row.sku}, {row.available} to sell in {row.location}</span></p><div className={ui.two}><TextField label="Units that arrived" inputMode="numeric" autoFocus autoComplete="off" {...form.bind("quantity")} onChange={(e) => form.set("quantity", e.target.value.replace(/\D/g, ""))} /><SelectField label="Place" {...form.bind("place")}>{places.length ? places.filter((p) => p.active).map((p) => <option key={p.id} value={p.id}>{p.name}</option>) : <option value={row.location_id}>{row.location}</option>}</SelectField></div><Failure error={send.error} /><Button type="submit" look="primary" busy={send.busy}>Add to stock</Button></form></Dialog>;
}
export function Places() {
  const list = useGet(staff.locations()), { can } = useStaff(), [edit, setEdit] = useState<Location | "new" | null>(null);
  return (
    <Page title="Places" back={["/stock", "Stock"]} lead="Where stock is kept and sent from." actions={can("stock:write") && <Button look="primary" onClick={() => setEdit("new")}><Icon name="plus" size={16} />Add place</Button>}>
      <Load of={list}>{(all) => all.length ? <Table label="Places" rows={all} id={(p) => p.id} columns={[{ head: "Name", cell: (p) => p.name }, { head: "Pincode", cell: (p) => p.pincode }, { head: "State", cell: (p) => stateName(p.state_code) }, { head: "In use", cell: (p) => p.active ? <Tag tone="ok">Yes</Tag> : <Tag>No</Tag> }, { head: "Action", hideHead: true, right: true, cell: (p) => can("stock:write") && <Button onClick={() => setEdit(p)} aria-label={`Change ${p.name}`}>Change</Button> }]} /> : <Card><Empty title="Add the place you send from">A shop, a store room or your home. Its state decides the GST on each invoice.</Empty></Card>}</Load>
      {edit && <EditPlace of={edit} onClose={() => setEdit(null)} />}
    </Page>
  );
}
function EditPlace({ of, onClose }: { of: Location | "new"; onClose: () => void }) {
  const old = of === "new" ? null : of, say = useToast(), form = useForm({ name: old?.name ?? "", pincode: old?.pincode ?? "", state_code: old?.state_code ?? "", active: old?.active ?? true }, (v) => ({ name: !v.name.trim() && "Give the place a name.", pincode: !isPincode(v.pincode) ? "A pincode has 6 digits." : misplaced(v.state_code, v.pincode), state_code: !v.state_code ? "Choose a state." : misplaced(v.state_code, v.pincode) }));
  const options = { refresh: ["/v1/locations"], done: () => { say("Place saved."); onClose(); } }, create = useSend(staff.createLocation, options), save = useSend(staff.saveLocation, options);
  return <Dialog title={old ? "Change place" : "Add a place"} open onClose={onClose}><form className={ui.stack} noValidate onSubmit={form.submit((v) => { const body = { ...v, name: v.name.trim() }; if (old) void save.run(old.id, body); else void create.run(body); })}><TextField label="Name" {...form.bind("name")} /><div className={ui.two}><TextField label="Pincode" inputMode="numeric" maxLength={6} {...form.bind("pincode")} /><SelectField label="State" {...form.bind("state_code")}><option value="">Choose a state</option>{STATES.map(([c, n]) => <option key={c} value={c}>{n}</option>)}</SelectField></div><Check label="Send orders from here" checked={form.values.active} onChange={(e) => form.set("active", e.target.checked)} /><Failure error={create.error ?? save.error} /><Button type="submit" look="primary" busy={create.busy || save.busy}>Save place</Button></form></Dialog>;
}
