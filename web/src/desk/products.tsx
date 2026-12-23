// SPDX-License-Identifier: AGPL-3.0-only
import type { Block, Category, Media, Product, ProductInput, VariantInput } from "@lynerrum/client";
import * as staff from "@lynerrum/client/staff";
import { useEffect, useRef, useState } from "react";
import { Link, useNavigate, useParams } from "react-router";
import { useGet, useList, useSend } from "../lib/api";
import { date } from "../lib/dates";
import { isStatus } from "../lib/problem";
import type { Tone } from "../ui/kit";
import { Icon } from "../ui/icons";
import { Button, ButtonLink, Check, Confirm, Dialog, Empty, Failure, IconButton, ListTable, Load, Note, Picture, SelectField, Tag, TextArea, TextField, ui, useDownload, useForm, useToast } from "../ui/kit";
import { Card, Page, work } from "../ui/work";
import { useFilters } from "./filters";
import { useStaff } from "./session";
import s from "./desk.module.css";

const STATE: Record<Product["state"], [Tone, string]> = { active: ["ok", "On sale"], draft: ["wait", "Draft"], archived: ["plain", "Archived"] };
export const slugOf = (text: string) => text.normalize("NFKD").toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 80);

export function Products() {
  const f = useFilters(), { can } = useStaff(), cats = useGet(staff.categories(), { stale: 300_000 }).data ?? [], list = useList(staff.products({ q: f.get("q"), state: f.get("state"), category: f.get("category") }));
  return (
    <Page title="Products" actions={can("catalog:write") && <><ButtonLink to="/products/import"><Icon name="upload" size={16} />Import</ButtonLink><ButtonLink look="primary" to="/products/new"><Icon name="plus" size={16} />Add product</ButtonLink></>}>
      <div className={work.filters}><div className={work.grow}><TextField label="Find a product" required={false} type="search" placeholder="Name or code" value={f.text} onChange={(e) => f.type(e.target.value)} /></div>
        <SelectField label="State" value={f.get("state")} onChange={(e) => f.set({ state: e.target.value })}><option value="">Every state</option>{Object.entries(STATE).map(([v, [, l]]) => <option key={v} value={v}>{l}</option>)}</SelectField>
        <SelectField label="Category" value={f.get("category")} onChange={(e) => f.set({ category: e.target.value })}><option value="">Every category</option>{cats.map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}</SelectField></div>
      <ListTable list={list} label="Products" id={(p) => p.id} empty={f.any(["q", "state", "category"]) ? <Empty title="No product matches">Try a shorter word, or clear the filters.</Empty> : <Empty title="Add your first product" action={can("catalog:write") && <ButtonLink look="primary" to="/products/new">Add product</ButtonLink>}>Give it a name, a picture and a price. It stays a draft until you put it on sale.</Empty>}
        columns={[{ head: "Product", cell: (p) => <span className={ui.row} style={{ flexWrap: "nowrap" }}><span style={{ width: 40, height: 40, flex: "none" }}><Picture media={p.media[0]} /></span><Link to={`/products/${p.id}`}>{p.title}</Link></span> }, { head: "State", cell: (p) => <Tag tone={STATE[p.state][0]}>{STATE[p.state][1]}</Tag> }, { head: "Category", cell: (p) => cats.find((c) => p.category_ids.includes(c.id))?.name ?? "None" }, { head: "Versions", right: true, cell: (p) => p.variants.length }, { head: "Code", cell: (p) => <span className={ui.keep}>{p.variants[0]?.sku ?? "None"}</span> }, { head: "Changed", lesser: true, cell: (p) => date(p.updated_at) }]} />
    </Page>
  );
}

export function ProductEditor() {
  const { id = "" } = useParams(), fresh = id === "new", product = useGet(fresh ? null : staff.product(id), { stale: 5_000 });
  if (fresh) return <Editor key="new" product={null} />;
  return <Load of={product} gone={(e) => isStatus(e, 404) ? <Empty title="This product does not exist" action={<ButtonLink to="/products">Go to products</ButtonLink>} /> : undefined}>{(p) => <Editor key={p.id} product={p} />}</Load>;
}
type Keyed<T> = T & { key: number };
interface Draft extends Omit<ProductInput, "media_ids" | "variants" | "description" | "attributes"> { media: Media[]; variants: Keyed<VariantInput>[]; description: Keyed<Block>[]; attributes: Keyed<{ name: string; value: string }>[] }
let counter = 0;
const keyed = <T extends object>(x: T): Keyed<T> => ({ ...x, key: ++counter });
const blankVariant = (): Keyed<VariantInput> => keyed({ sku: "", title: "", options: {}, barcode: null, weight_grams: null, pack_size: 1, active: true });
const open = (p: Product | null): Draft => p ? { slug: p.slug, title: p.title, brand: p.brand, category_ids: p.category_ids, state: p.state, hsn: p.hsn, tax_class: p.tax_class, country_of_origin: p.country_of_origin, maker: p.maker, media: p.media, variants: p.variants.map(keyed), description: p.description.map(keyed), attributes: p.attributes.map(([name, value]) => keyed({ name, value })) }
  : { slug: "", title: "", brand: null, category_ids: [], state: "draft", hsn: null, tax_class: "gst_18", country_of_origin: "India", maker: null, media: [], variants: [blankVariant()], description: [keyed<Block>({ type: "paragraph", text: "" })], attributes: [] };
const unkey = <T extends object>({ key: _key, ...rest }: Keyed<T>) => rest as unknown as T;
const filled = (b: Block) => (b.type === "list" ? b.items.some((i) => i.trim()) : b.text.trim() !== "");
const pack = (d: Draft): ProductInput => {
  const { media, variants, description, attributes, ...rest } = d;
  return { ...rest, title: d.title.trim(), slug: d.slug || slugOf(d.title), media_ids: media.map((m) => m.id), variants: variants.map((v) => { const x = unkey(v); return { ...x, sku: x.sku.trim(), title: x.title.trim() || Object.values(x.options).join(", ") || d.title.trim() }; }),
    description: description.filter(filled).map((b) => { const x = unkey<Block>(b); return x.type === "list" ? { ...x, items: x.items.map((i) => i.trim()).filter(Boolean) } : { ...x, text: x.text.trim() }; }), attributes: attributes.filter((a) => a.name.trim() && a.value.trim()).map((a) => [a.name.trim(), a.value.trim()]) };
};

function Editor({ product }: { product: Product | null }) {
  const { can } = useStaff(), write = can("catalog:write"), go = useNavigate(), say = useToast(), cats = useGet(staff.categories(), { stale: 300_000 }).data ?? [];
  const known = useGet(can("prices:read") ? staff.taxClasses() : null, { stale: 300_000 }).data ?? [];
  const [d, setD] = useState<Draft>(() => open(product)), [saved, setSaved] = useState(() => JSON.stringify(pack(open(product)))), [tried, setTried] = useState(false), [archiving, setArchiving] = useState(false);
  const set = <K extends keyof Draft>(k: K, v: Draft[K]) => setD((old) => ({ ...old, [k]: v }));
  // The present one stays in the list, even when this person may not read the others.
  const rates = known.some((t) => t.code === d.tax_class) ? known : [...known, { code: d.tax_class, name: /^gst_\d+$/.test(d.tax_class) ? `${d.tax_class.slice(4)}%` : d.tax_class }];
  const body = pack(d), changed = JSON.stringify(body) !== saved;
  useEffect(() => { if (!changed) return; const warn = (e: BeforeUnloadEvent) => e.preventDefault(); window.addEventListener("beforeunload", warn); return () => window.removeEventListener("beforeunload", warn); }, [changed]);
  const codes = d.variants.map((v) => v.sku.trim());
  const bad = { title: !d.title.trim() ? "Give the product a name." : undefined, variants: d.variants.map((v, i) => !v.sku.trim() ? "Give this version a code." : codes.indexOf(v.sku.trim()) !== i ? "Another version has this code." : undefined) };
  const missing = [!d.media.length && "a picture", !d.hsn && "an HSN code", !d.country_of_origin && "the country of origin", !d.maker && "the maker"].filter(Boolean);
  const done = (p: Product) => { const next = open(p); setD(next); setSaved(JSON.stringify(pack(next))); say("Product saved."); if (!product) void go(`/products/${p.id}`, { replace: true }); };
  const create = useSend(staff.createProduct, { refresh: ["/v1/products"], done }), save = useSend(staff.saveProduct, { refresh: ["/v1/products"], done });
  const archive = useSend(staff.archiveProduct, { refresh: ["/v1/products"], done: () => { say("Product archived."); void go("/products"); } });
  const submit = () => { setTried(true); if (bad.title || bad.variants.some(Boolean)) { requestAnimationFrame(() => document.querySelector<HTMLElement>("[aria-invalid=true]")?.focus()); return; } if (product) void save.run(product.id, body); else void create.run(body); };
  const variant = (key: number, next: Partial<VariantInput>) => set("variants", d.variants.map((v) => v.key === key ? { ...v, ...next } : v));
  return (
    <Page title={product ? product.title : "Add a product"} back={["/products", "Products"]} lead={product && <><Tag tone={STATE[product.state][0]}>{STATE[product.state][1]}</Tag> Changed {date(product.updated_at)}</>} actions={product && <>{product.state === "active" && <a className={ui.btn} href={`/p/${product.slug}`} target="_blank" rel="noreferrer"><Icon name="external" size={16} />See in the shop</a>}{write && product.state !== "archived" && <Button onClick={() => setArchiving(true)}>Archive</Button>}</>}>
      <form noValidate onSubmit={(e) => { e.preventDefault(); submit(); }} className={`${ui.stack} ${ui.loose}`}>
        <fieldset disabled={!write} className={s.editor}>
          <div className={`${ui.stack} ${ui.loose}`}>
            <Card><TextField label="Name" maxLength={200} value={d.title} error={tried ? bad.title : undefined} onChange={(e) => set("title", e.target.value)} />
              <TextField label="Web address" optional maxLength={80} hint={`/p/${d.slug || slugOf(d.title) || "name-of-the-product"}`} value={d.slug} onChange={(e) => set("slug", e.target.value.toLowerCase().replace(/[^a-z0-9-]/g, "-"))} /></Card>
            <Card title="Pictures"><Pictures media={d.media} onChange={(m) => set("media", m)} title={d.title} /></Card>
            <Card title="Description"><Description blocks={d.description} onChange={(b) => set("description", b)} /></Card>
            <Card title="Versions" actions={<Button onClick={() => set("variants", [...d.variants, blankVariant()])}><Icon name="plus" size={16} />Add a version</Button>}><p className="small soft">One for each size or colour. Prices are set under Prices, and stock under Stock.</p>
              {d.variants.map((v, i) => <Version key={v.key} of={v} error={tried ? bad.variants[i] : undefined} onChange={(x) => variant(v.key, x)} onDrop={d.variants.length > 1 ? () => set("variants", d.variants.filter((x) => x.key !== v.key)) : null} />)}</Card>
            <Card title="Details table" actions={<Button onClick={() => set("attributes", [...d.attributes, keyed({ name: "", value: "" })])}><Icon name="plus" size={16} />Add a row</Button>}>{d.attributes.length ? d.attributes.map((a, i) => <div key={a.key} className={ui.row} style={{ flexWrap: "nowrap", alignItems: "end" }}><TextField label="Name" hideLabel={i > 0} placeholder="Material" value={a.name} onChange={(e) => set("attributes", d.attributes.map((x) => x.key === a.key ? { ...x, name: e.target.value } : x))} /><TextField label="Value" hideLabel={i > 0} placeholder="Cast iron" value={a.value} onChange={(e) => set("attributes", d.attributes.map((x) => x.key === a.key ? { ...x, value: e.target.value } : x))} /><IconButton icon="trash" label={`Remove row ${a.name || i + 1}`} onClick={() => set("attributes", d.attributes.filter((x) => x.key !== a.key))} /></div>) : <p className="soft">Rows here also become filters in the shop.</p>}</Card>
          </div>
          <div className={`${ui.stack} ${ui.loose}`}>
            <Card title="On sale"><SelectField label="State" value={d.state} onChange={(e) => set("state", e.target.value as Product["state"])}><option value="draft">Draft, only staff see it</option><option value="active">On sale</option><option value="archived">Archived</option></SelectField>{d.state === "active" && missing.length > 0 && <Note tone="wait">Shoppers and the law expect {missing.join(", ")}.</Note>}</Card>
            <Card title="Categories"><CategoryChecks all={cats} chosen={d.category_ids} onChange={(ids) => set("category_ids", ids)} /></Card>
            <Card title="Legal details"><TextField label="Brand" optional value={d.brand ?? ""} onChange={(e) => set("brand", e.target.value || null)} /><TextField label="Maker, packer or importer" optional value={d.maker ?? ""} onChange={(e) => set("maker", e.target.value || null)} /><TextField label="Country of origin" optional value={d.country_of_origin ?? ""} onChange={(e) => set("country_of_origin", e.target.value || null)} /><TextField label="HSN code" optional inputMode="numeric" maxLength={8} hint="4 to 8 digits, for the GST invoice." value={d.hsn ?? ""} onChange={(e) => set("hsn", e.target.value.replace(/\D/g, "") || null)} />
              <SelectField label="GST rate" value={d.tax_class} onChange={(e) => set("tax_class", e.target.value)}>{rates.map((t) => <option key={t.code} value={t.code}>{t.name}</option>)}</SelectField></Card>
          </div>
        </fieldset>
        <Failure error={create.error ?? save.error} />
        {write && <div className={s.savebar}><span className="soft" role="status">{changed ? "You have unsaved changes." : product ? "Everything is saved." : "It stays a draft until you put it on sale."}</span>{changed && product && <Button onClick={() => setD(open(product))}>Undo changes</Button>}<Button type="submit" look="primary" busy={create.busy || save.busy} disabled={!changed}>Save product</Button></div>}
      </form>
      <Confirm title="Archive this product?" open={archiving} onClose={() => setArchiving(false)} yes="Archive" busy={archive.busy} error={archive.error} onYes={() => { if (product) void archive.run(product.id); }}><p>It leaves the shop now. Old orders keep it, and you can put it back on sale later.</p></Confirm>
    </Page>
  );
}
function Version({ of: v, onChange, onDrop, error }: { of: Keyed<VariantInput>; onChange: (next: Partial<VariantInput>) => void; onDrop: (() => void) | null; error: string | undefined }) {
  const [options, setOptions] = useState(() => Object.entries(v.options).map(([k, x]) => `${k}: ${x}`).join(", "));
  return (
    <div className={s.variant}>
      <div className={ui.two}><TextField label="Code (SKU)" maxLength={64} value={v.sku} error={error} onChange={(e) => onChange({ sku: e.target.value.toUpperCase() })} /><TextField label="Options" optional placeholder="Size: M, Colour: Blue" value={options} onChange={(e) => { setOptions(e.target.value); onChange({ options: Object.fromEntries(e.target.value.split(",").map((p) => p.split(":").map((x) => x.trim())).filter((p): p is [string, string] => !!p[0] && !!p[1])), title: "" }); }} /></div>
      <div className={ui.two}><TextField label="Pack size" inputMode="numeric" hint="Orders are multiples of this." value={v.pack_size} onChange={(e) => onChange({ pack_size: Math.max(1, Number(e.target.value.replace(/\D/g, "")) || 1) })} /><TextField label="Weight in grams" optional inputMode="numeric" value={v.weight_grams ?? ""} onChange={(e) => onChange({ weight_grams: Number(e.target.value.replace(/\D/g, "")) || null })} /><TextField label="Barcode" optional value={v.barcode ?? ""} onChange={(e) => onChange({ barcode: e.target.value.trim() || null })} /></div>
      <div className={`${ui.row} ${ui.between}`}><Check label="Can be ordered" checked={v.active} onChange={(e) => onChange({ active: e.target.checked })} />{onDrop && <Button look="quiet" onClick={onDrop}><Icon name="trash" size={16} />Remove version</Button>}</div>
    </div>
  );
}
const KIND: Record<Block["type"], string> = { paragraph: "Text", heading: "Heading", list: "List" };
function Description({ blocks, onChange }: { blocks: Keyed<Block>[]; onChange: (b: Keyed<Block>[]) => void }) {
  const move = (i: number, by: number) => { const next = [...blocks], [x] = next.splice(i, 1); if (x) next.splice(i + by, 0, x); onChange(next); };
  return (
    <div>{blocks.map((b, i) => <div key={b.key} className={s.block}>
      {b.type === "list" ? <TextArea label={`${KIND[b.type]}, one point on each line`} value={b.items.join("\n")} onChange={(e) => onChange(blocks.map((x) => x.key === b.key ? { ...b, items: e.target.value.split("\n") } : x))} />
        : b.type === "heading" ? <TextField label="Heading" value={b.text} onChange={(e) => onChange(blocks.map((x) => x.key === b.key ? { ...b, text: e.target.value } : x))} /> : <TextArea label="Text" value={b.text} onChange={(e) => onChange(blocks.map((x) => x.key === b.key ? { ...b, text: e.target.value } : x))} />}
      <div className={s.tools}><IconButton icon="up" label="Move up" disabled={i === 0} onClick={() => move(i, -1)} /><IconButton icon="down" label="Move down" disabled={i === blocks.length - 1} onClick={() => move(i, 1)} /><IconButton icon="trash" label={`Remove this ${KIND[b.type].toLowerCase()}`} onClick={() => onChange(blocks.filter((x) => x.key !== b.key))} /></div></div>)}
      <div className={ui.row}><Button onClick={() => onChange([...blocks, keyed<Block>({ type: "paragraph", text: "" })])}>Add text</Button><Button onClick={() => onChange([...blocks, keyed<Block>({ type: "list", items: [""] })])}>Add a list</Button><Button onClick={() => onChange([...blocks, keyed<Block>({ type: "heading", text: "" })])}>Add a heading</Button></div></div>
  );
}
const TYPES = ["image/png", "image/jpeg", "image/webp"];
export function Pictures({ media, onChange, title, one }: { media: Media[]; onChange: (m: Media[]) => void; title: string; one?: boolean }) {
  const [file, setFile] = useState<File | null>(null), [bad, setBad] = useState(""), [over, setOver] = useState(false), [alt, setAlt] = useState(""), input = useRef<HTMLInputElement>(null);
  const send = useSend(staff.uploadMedia, { done: (m) => { onChange(one ? [m] : [...media, m]); setFile(null); setAlt(""); } });
  const take = (f: File | undefined) => { setBad(""); if (!f) return; if (!TYPES.includes(f.type)) setBad("Use a PNG, JPEG or WebP picture."); else if (f.size > 10_000_000) setBad("This picture is over 10 MB. Make it smaller first."); else { setFile(f); setAlt(title); } };
  const move = (i: number) => { const next = [...media], [x] = next.splice(i, 1); if (x) next.splice(i - 1, 0, x); onChange(next); };
  return (
    <div className={ui.stack}>
      {media.length > 0 && <ul className={s.pictures}>{media.map((m, i) => <li key={m.id}><img src={m.url} alt={m.alt} width={m.width} height={m.height} loading="lazy" /><div className={s.tools}>{!one && <IconButton icon="left" label={`Move picture ${i + 1} forward`} disabled={i === 0} onClick={() => move(i)} />}<IconButton icon="trash" label={`Remove picture ${i + 1}`} onClick={() => onChange(media.filter((x) => x.id !== m.id))} /></div></li>)}</ul>}
      {!(one && media.length > 0) && <label className={s.drop} data-over={over} onDragOver={(e) => { e.preventDefault(); setOver(true); }} onDragLeave={() => setOver(false)} onDrop={(e) => { e.preventDefault(); setOver(false); take(e.dataTransfer.files[0]); }}><Icon name="upload" size={24} /><span><b>Choose a picture</b> or drop it here</span><span className="small soft">PNG, JPEG or WebP, up to 10 MB</span><input ref={input} className="sr" type="file" accept={TYPES.join(",")} onChange={(e) => { take(e.target.files?.[0]); e.target.value = ""; }} /></label>}
      {bad && <p className={ui.bad} role="alert">{bad}</p>}
      {file && <Dialog title="Describe the picture" open onClose={() => setFile(null)}><p>{file.name}</p><TextField label="What does it show?" hint="Read aloud to people who cannot see it." maxLength={200} value={alt} onChange={(e) => setAlt(e.target.value)} /><Failure error={send.error} /><Button look="primary" busy={send.busy} disabled={!alt.trim()} onClick={() => void send.run(file, alt.trim())}>Add picture</Button></Dialog>}
    </div>
  );
}
export const treeOf = (all: readonly Category[]): Category[] => { const kids = (id: string | null): Category[] => all.filter((c) => c.parent_id === id).sort((a, b) => a.position - b.position).flatMap((c) => [c, ...kids(c.id)]); return kids(null); };
export function CategoryChecks({ all, chosen, onChange }: { all: readonly Category[]; chosen: string[]; onChange: (ids: string[]) => void }) {
  if (!all.length) return <p className="soft">No categories yet.</p>;
  return <div>{treeOf(all).map((c) => <div key={c.id} style={{ paddingLeft: c.parent_id ? "1.5rem" : 0 }}><Check label={c.name} checked={chosen.includes(c.id)} onChange={(e) => onChange(e.target.checked ? [...chosen, c.id] : chosen.filter((x) => x !== c.id))} /></div>)}</div>;
}

export function Categories() {
  const list = useGet(staff.categories()), { can } = useStaff(), write = can("catalog:write"), say = useToast(), [edit, setEdit] = useState<Category | "new" | null>(null), [drop, setDrop] = useState<Category | null>(null);
  const remove = useSend(staff.removeCategory, { refresh: ["/v1/categories"], done: () => { setDrop(null); say("Category deleted."); } });
  return (
    <Page title="Categories" actions={write && <Button look="primary" onClick={() => setEdit("new")}><Icon name="plus" size={16} />Add category</Button>}>
      <Load of={list}>{(all) => all.length ? <Card><ul className={s.tree}>{treeOf(all).map((c) => <li key={c.id} data-child={c.parent_id ? "" : undefined}><span>{c.name} <span className="small soft">/c/{c.slug}</span></span>{write && <><Button look="quiet" onClick={() => setEdit(c)} aria-label={`Change ${c.name}`}>Change</Button><IconButton icon="trash" label={`Delete ${c.name}`} onClick={() => { remove.clear(); setDrop(c); }} /></>}</li>)}</ul></Card> : <Card><Empty title="No categories yet">Shoppers find products by category. Start with three or four.</Empty></Card>}</Load>
      {edit && <EditCategory key={edit === "new" ? "new" : edit.id} of={edit} all={list.data ?? []} onClose={() => setEdit(null)} />}
      <Confirm title={`Delete ${drop?.name ?? ""}?`} open={drop !== null} onClose={() => setDrop(null)} yes="Delete category" danger busy={remove.busy} error={remove.error} onYes={() => { if (drop) void remove.run(drop.id); }}><p>The products stay. They are only taken out of this category.</p></Confirm>
    </Page>
  );
}
function EditCategory({ of, all, onClose }: { of: Category | "new"; all: readonly Category[]; onClose: () => void }) {
  const old = of === "new" ? null : of, say = useToast(), form = useForm({ name: old?.name ?? "", slug: old?.slug ?? "", parent: old?.parent_id ?? "", position: String(old?.position ?? all.length) }, (v) => ({ name: !v.name.trim() && "Give the category a name." }));
  const options = { refresh: ["/v1/categories"], done: () => { say("Category saved."); onClose(); } }, create = useSend(staff.createCategory, options), save = useSend(staff.saveCategory, options);
  return <Dialog title={old ? "Change category" : "Add a category"} open onClose={onClose}><form className={ui.stack} noValidate onSubmit={form.submit((v) => { const body = { name: v.name.trim(), slug: slugOf(v.slug || v.name), parent_id: v.parent || null, position: Number(v.position) || 0 }; if (old) void save.run(old.id, body); else void create.run(body); })}>
    <TextField label="Name" maxLength={100} {...form.bind("name")} /><TextField label="Web address" optional hint={`/c/${slugOf(form.values.slug || form.values.name) || "name"}`} {...form.bind("slug")} /><SelectField label="Inside" {...form.bind("parent")}><option value="">Top level</option>{all.filter((c) => c.parent_id === null && c.id !== old?.id).map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}</SelectField><TextField label="Place in the list" type="number" min={0} {...form.bind("position")} />
    <Failure error={create.error ?? save.error} /><Button type="submit" look="primary" busy={create.busy || save.busy}>Save category</Button></form></Dialog>;
}

export function ImportProducts() {
  const [csv, setCsv] = useState<{ name: string; text: string } | null>(null), [bad, setBad] = useState(""), say = useToast(), go = useNavigate(), download = useDownload();
  const check = useSend(staff.importProducts), run = useSend(staff.importProducts, { refresh: ["/v1/products"], done: (r) => { say(`${r.created} added, ${r.updated} changed.`); void go("/products"); } });
  const [result, setResult] = useState<staff.ImportResult | null>(null);
  const take = async (f: File | undefined) => { setBad(""); setResult(null); if (!f) return; if (f.size > 5_000_000) { setBad("This file is over 5 MB. Split it into parts."); return; } const text = await f.text(); setCsv({ name: f.name, text }); setResult((await check.run(text, true)) ?? null); };
  return (
    <Page title="Import products" back={["/products", "Products"]} actions={<Button onClick={() => download("lynerrum-products.csv", "text/csv", "sku,title,price,category,hsn,description\nTAWA-28,Cast iron dosa tawa,1499,Tawas,7323,A flat heavy tawa\n")}><Icon name="download" size={16} />Example file</Button>}>
      <Card title="1. Choose a CSV file"><p>The first line names the columns. A product with a known code is changed, and a new code adds a product.</p><label className={s.drop} onDragOver={(e) => e.preventDefault()} onDrop={(e) => { e.preventDefault(); void take(e.dataTransfer.files[0]); }}><Icon name="upload" size={24} /><b>{csv ? csv.name : "Choose a file or drop it here"}</b><span className="small soft">CSV, up to 5 MB</span><input className="sr" type="file" accept=".csv,text/csv" onChange={(e) => { void take(e.target.files?.[0]); e.target.value = ""; }} /></label>{bad && <p className={ui.bad} role="alert">{bad}</p>}</Card>
      {check.busy && <Note live>Checking every line. Nothing is saved yet.</Note>}<Failure error={check.error} />
      {result && csv && <Card title="2. Check, then import"><Note live tone={result.errors.length ? "wait" : "ok"}>{result.created} to add, {result.updated} to change, {result.errors.length} with a mistake. Nothing is saved yet.</Note>{result.errors.length > 0 && <><ul className={s.rows}>{result.errors.slice(0, 50).map((e) => <li key={`${e.line}${e.detail}`}><b className="num">Line {e.line}</b><div>{e.detail}</div></li>)}</ul><p className="soft">Correct the file and choose it again, or import the rest without these lines.</p></>}<Failure error={run.error} /><div><Button look="primary" busy={run.busy} disabled={result.created + result.updated < 1} onClick={() => void run.run(csv.text, false)}>Import {result.created + result.updated} products</Button></div></Card>}
    </Page>
  );
}
