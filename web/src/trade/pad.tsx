// SPDX-License-Identifier: AGPL-3.0-only
// The contract catalogue as an order sheet. A buyer types down the quantity column and never needs the mouse.
import type { TradeRow } from "@lynerrum/client";
import * as trade from "@lynerrum/client/trade";
import { memo, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { useNavigate } from "react-router";
import { useList, useSend } from "../lib/api";
import { format, sum, times } from "../lib/money";
import { nextTier, snap, snapReason, unitAt } from "../lib/quantity";
import { Icon } from "../ui/icons";
import { Amount, Bones, Button, ButtonLink, Check, Dialog, Empty, Failure, More, Note, Picture, Tag, TextArea, TextField, ui, useDebounced } from "../ui/kit";
import { Page, work } from "../ui/work";
import { taxOf, usePad } from "./session";
import s from "./trade.module.css";

export function OrderPad() {
  const [q, setQ] = useState(""), slow = useDebounced(q.trim(), 200), list = useList(trade.catalog(slow || undefined)), { pad, set, save, lines } = usePad(), [only, setOnly] = useState(false), [pasting, setPasting] = useState(false), go = useNavigate(), sheet = useRef<HTMLTableSectionElement>(null);
  
  const rows = useMemo(() => only ? list.items.filter((r) => pad[r.variant_id]) : list.items, [list.items, only, pad]);
  const priced = lines.flatMap((l) => { const r = list.items.find((x) => x.variant_id === l.variant_id), unit = r && unitAt(r.tiers, l.quantity); return unit ? [times(unit, l.quantity)] : []; });
  const tax = taxOf(list.items), chosenTax = taxOf(list.items.filter((r) => pad[r.variant_id]));
  // Prices with and without GST do not add up to one honest number, so then the review shows the first total.
  const currency = priced[0]?.currency ?? "INR", complete = priced.length === lines.length && chosenTax !== "mixed";
  /** Enter and the arrow keys walk down the column, like a spreadsheet. */
  const walk = (e: KeyboardEvent<HTMLElement>) => {
    if (!(e.target instanceof HTMLInputElement)) return;
    if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); e.target.blur(); void go("/review"); return; }
    const by = e.key === "Enter" || e.key === "ArrowDown" ? 1 : e.key === "ArrowUp" ? -1 : 0; if (!by) return;
    e.preventDefault();
    const all = [...(sheet.current?.querySelectorAll<HTMLInputElement>("input:enabled") ?? [])], to = all[all.indexOf(e.target) + by]; if (to) { to.focus(); to.select(); } else e.target.blur();
  };
  return (
    <Page title="Write an order" lead={tax === "in" ? "Your contract prices, GST included." : tax === "out" ? "Your contract prices, before GST." : "Your contract prices. Each line says whether GST is in it."} actions={<Button onClick={() => setPasting(true)}><Icon name="copy" size={16} />Paste a list</Button>}>
      <div className={work.filters}><div className={work.grow}><TextField label="Find a product" required={false} type="search" placeholder="Name or code" value={q} onChange={(e) => setQ(e.target.value)} onKeyDown={(e) => { if (e.key === "Enter" || e.key === "ArrowDown") { e.preventDefault(); sheet.current?.querySelector<HTMLInputElement>("input:enabled")?.focus(); } }} /></div><Check label={`Only what I ordered (${lines.length})`} disabled={!lines.length && !only} checked={only} onChange={(e) => setOnly(e.target.checked)} /></div>
      {list.loading ? <Bones rows={10} /> : list.error ? <Failure error={list.error} retry={list.retry} /> : !rows.length ? <div className={ui.panel}><Empty title={only ? "Your order is empty" : slow ? "No product matches" : "Your price list is empty"}>{only ? "Type a quantity beside a product." : slow ? "Try a shorter word or a product code." : "Ask the shop to add products to your contract."}</Empty></div> : (
        <table className={s.sheet} aria-describedby="pad-help"><caption className="sr">Products at your contract prices</caption><thead><tr><th scope="col">Product</th><th scope="col">Price by quantity</th><th scope="col" className={s.right}>In stock</th><th scope="col">Quantity</th><th scope="col" className={s.right}>Line total</th></tr></thead>
          <tbody ref={sheet} onKeyDown={walk}>{rows.map((r) => <Row key={r.variant_id} row={r} quantity={pad[r.variant_id] ?? 0} mixed={tax === "mixed"} onSet={set} />)}</tbody></table>
      )}
      <More list={list} />
      <div className={s.foot}><p id="pad-help" className="small soft"><kbd className={work.key}>Enter</kbd> next line, <kbd className={work.key}>Ctrl</kbd> <kbd className={work.key}>Enter</kbd> review</p>{lines.length > 0 && <Button look="quiet" onClick={() => save({})}>Clear</Button>}<p role="status"><b>{lines.length}</b> {lines.length === 1 ? "line" : "lines"}{lines.length > 0 && complete && <>, <b><Amount of={sum(priced, currency)} /></b> {chosenTax === "in" ? "with GST" : "before GST"}</>}</p><ButtonLink look="primary" to="/review" aria-disabled={!lines.length || undefined}>Review order</ButtonLink></div>
      {pasting && <Paste onClose={() => setPasting(false)} />}
    </Page>
  );
}
const Row = memo(function Row({ row: r, quantity, mixed, onSet }: { row: TradeRow; quantity: number; mixed: boolean; onSet: (id: string, n: number) => void }) {
  const [text, setText] = useState<string | null>(null), [why, setWhy] = useState(""), unit = unitAt(r.tiers, quantity), next = nextTier(r.tiers, quantity), none = r.available < r.pack_size, name = r.variant_title && r.variant_title !== r.title ? `${r.title}, ${r.variant_title}` : r.title;
  const commit = () => { if (text === null) return; const wanted = Number.parseInt(text, 10) || 0, got = snap(wanted, r.pack_size, r.available); setWhy(snapReason(wanted, got, r.pack_size, r.available)); setText(null); if (got !== quantity) onSet(r.variant_id, got); };
  // A number that can be sold as it stands counts at once, so the total and the button follow the typing.
  // Anything else waits until the person leaves the field, because "1" may still become "12".
  const type = (value: string) => {
    const digits = value.replace(/\D/g, "").slice(0, 7), wanted = Number(digits);
    setText(digits); setWhy("");
    if (wanted > 0 && wanted !== quantity && snap(wanted, r.pack_size, r.available) === wanted) onSet(r.variant_id, wanted);
  };
  const now = r.tiers.findLast((t) => quantity >= t.min_quantity);
  return (
    <tr data-in={quantity > 0 || undefined}>
      <th scope="row"><span className={s.pic}><Picture media={r.image} /></span><span>{name}<br /><span className="small soft">{r.sku}, {r.pack_size > 1 ? `pack of ${r.pack_size}` : "single"}{r.last_ordered ? `. Last time ${r.last_ordered}` : ""}</span></span></th>
      <td data-label="Price"><ul className={s.tiers}>{r.tiers.map((t) => <li key={t.min_quantity} data-now={quantity > 0 && t === now ? "" : undefined}><span className="soft">{t.min_quantity}+</span> <Amount of={t.unit} /></li>)}</ul>{mixed && <span className="small soft">{r.tax_inclusive ? "GST included" : "before GST"}</span>}</td>
      <td data-label="In stock" className={s.right}>{none ? <Tag tone="stop">Sold out</Tag> : <span className="num">{r.available.toLocaleString("en-IN")}</span>}</td>
      <td data-label="Quantity"><input className={s.count} inputMode="numeric" autoComplete="off" enterKeyHint="next" aria-label={`Quantity of ${name}`} aria-describedby={why ? `why-${r.variant_id}` : undefined} disabled={none} placeholder="0" value={text ?? (quantity || "")} onFocus={(e) => e.target.select()} onChange={(e) => type(e.target.value)} onBlur={commit} />
        {why ? <p className={s.why} id={`why-${r.variant_id}`} role="status">{why}</p> : quantity > 0 && next && next.min_quantity <= r.available && next.min_quantity - quantity <= Math.max(quantity, r.pack_size * 2) && <p className={s.hint}>{next.min_quantity - quantity} more: {format(next.unit)} each</p>}</td>
      <td data-label="Line total" className={s.right}>{quantity > 0 && unit ? <b><Amount of={times(unit, quantity)} /></b> : <span className="soft">–</span>}</td>
    </tr>
  );
});
function Paste({ onClose }: { onClose: () => void }) {
  const [text, setText] = useState(""), { pad, save } = usePad(), [result, setResult] = useState<trade.PastedLines | null>(null);
  const read = useSend(trade.lines, { done: (r) => { const next: Record<string, number> = { ...pad }; for (const l of r.lines) next[l.variant_id] = l.quantity; save(next); if (r.unknown.length) setResult(r); else onClose(); } });
  return (
    <Dialog title="Paste a list" open onClose={onClose}>
      {result ? <><Note tone="ok" live>{result.lines.length} {result.lines.length === 1 ? "line is" : "lines are"} in your order.</Note><Note tone="wait">We could not read these:<ul>{result.unknown.map((u, i) => <li key={i}><code>{u}</code></li>)}</ul></Note><div className={ui.dfoot}><Button onClick={() => { setText(result.unknown.join("\n")); setResult(null); }}>Correct these lines</Button><Button look="primary" onClick={onClose}>Continue</Button></div></>
        : <form className={ui.stack} onSubmit={(e) => { e.preventDefault(); if (text.trim()) void read.run(text); }}><TextArea label="One product on each line" hint="The code, then the quantity. Copy it from a spreadsheet, an email or a chat." rows={8} autoFocus placeholder={"KADAI-5L 24\nTAWA-28 60"} value={text} onChange={(e) => setText(e.target.value)} /><Failure error={read.error} /><Button type="submit" look="primary" busy={read.busy} disabled={!text.trim()}>Add to order</Button></form>}
    </Dialog>
  );
}
