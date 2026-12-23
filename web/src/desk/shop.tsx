// SPDX-License-Identifier: AGPL-3.0-only
// Shop settings and the theme editor. A colour that cannot be read is corrected, and says so.
import type { HomeSection, Media, PaymentMethod, Theme } from "@lynerrum/client";
import type { HomeInput, ShopSettings } from "@lynerrum/client/staff";
import * as shopApi from "@lynerrum/client/shop";
import * as staff from "@lynerrum/client/staff";
import { useQueryClient } from "@tanstack/react-query";
import { useEffect, useId, useState } from "react";
import { useLocation } from "react-router";
import { keyOf, useGet, useSend } from "../lib/api";
import { legalMissing, legalProblems } from "../lib/legal";
import { hasCode } from "../lib/problem";
import { METHOD } from "../lib/states";
import { derive, themeCss } from "../lib/theme";
import { Icon } from "../ui/icons";
import { Button, Check, Failure, IconButton, Load, Note, Proof, SelectField, Tag, TextArea, TextField, ui, useToast } from "../ui/kit";
import { Card, Page } from "../ui/work";
import { Pictures } from "./products";
import { claimAt } from "./claims";
import { useFresh, useStaff } from "./session";
import s from "./desk.module.css";

export function ShopSettingsPage() {
  const q = useGet(staff.shopSettings()), info = useGet(shopApi.info(), { stale: 60_000 });
  return <Load of={q}>{(v) => info.isPending ? null : <Editor saved={v} logo={info.data?.logo ?? null} home={info.data?.home ?? []} />}</Load>;
}
const TITLES: Record<HomeInput["type"], string> = { hero: "Large opening", products: "Row of products", categories: "List of categories", text: "Text" };
const blank = (type: HomeInput["type"]): HomeInput => type === "hero" ? { type, title: "", text: "", media_id: null, link: "/search", link_label: "See all products" } : type === "products" ? { type, title: "New products", category_id: null, limit: 5 } : type === "categories" ? { type, title: "Categories" } : { type, blocks: [{ type: "paragraph", text: "" }] };

function toLegal() { const at = document.getElementById("legal"); at?.scrollIntoView(); at?.querySelector<HTMLElement>("input")?.focus({ preventScroll: true }); }
/** The server refuses an empty title or text in a section, so the page names it first. */
function emptySection(home: HomeInput[]): string | undefined {
  const at = home.findIndex((h) => h.type === "hero" ? [h.title, h.text, h.link_label, h.link].some((x) => !x.trim()) : h.type !== "text" && !h.title.trim()), one = home[at];
  return one && `Section ${at + 1} of the front page, ${TITLES[one.type].toLowerCase()}, ${one.type === "hero" ? "needs a title, a text, a button and where it goes" : "needs a title"}.`;
}
/** Spaces around a name are refused too. */
const tidy = (v: ShopSettings): ShopSettings => ({ ...v, name: v.name.trim(), tagline: v.tagline?.trim() || null, legal: { business_name: v.legal.business_name.trim(), address: v.legal.address.trim(), gstin: v.legal.gstin?.trim() || null, support_email: v.legal.support_email.trim(), support_phone: v.legal.support_phone.trim(), grievance_officer: v.legal.grievance_officer.trim() }, home: v.home.map((h) => h.type === "hero" ? { ...h, title: h.title.trim(), text: h.text.trim(), link: h.link.trim(), link_label: h.link_label.trim() } : h.type === "text" ? h : { ...h, title: h.title.trim() }) });

function Editor({ saved, logo: oldLogo, home }: { saved: ShopSettings; logo: Media | null; home: HomeSection[] }) {
  const write = useStaff().can("settings:write"), client = useQueryClient(), say = useToast(), fresh = useFresh(), [v, setV] = useState(saved), [tried, setTried] = useState(false), cats = useGet(staff.categories(), { stale: 300_000 }).data ?? [];
  const [logo, setLogo] = useState<Media[]>(oldLogo && saved.logo_id ? [oldLogo] : []), [pics, setPics] = useState<Media[]>(home.flatMap((h) => h.type === "hero" && h.media ? [h.media] : []));
  const set = <K extends keyof ShopSettings>(k: K, x: ShopSettings[K]) => setV((o) => ({ ...o, [k]: x })), legal = (k: keyof ShopSettings["legal"], x: string) => set("legal", { ...v.legal, [k]: k === "gstin" ? x.toUpperCase() || null : x }), theme = <K extends keyof Theme>(k: K, x: Theme[K]) => set("theme", { ...v.theme, [k]: x });
  const send = useSend(staff.saveShopSettings, { again: fresh.again, refresh: ["/shop/info"], done: (next) => { client.setQueryData(keyOf(staff.shopSettings()), next); setV(next); say("Settings saved. Shoppers see them now."); } });
  const changed = JSON.stringify(v) !== JSON.stringify(saved), derived = derive(v.theme.accent);
  const bad = { name: !v.name.trim() ? "Give the shop a name." : undefined, ...legalProblems(v.legal), home: emptySection(v.home), accent: !derived ? "Type a colour such as #0b4a7a." : undefined, days: !Number.isInteger(v.return_days ?? 7) || (v.return_days ?? 7) < 0 || (v.return_days ?? 7) > 90 ? "Type a number from 0 to 90." : undefined };
  const { hash } = useLocation(), unready = legalMissing(saved.legal);
  useEffect(() => { if (hash === "#legal") toLegal(); }, [hash]);
  useEffect(() => { if (!changed) return; const warn = (e: BeforeUnloadEvent) => e.preventDefault(); window.addEventListener("beforeunload", warn); return () => window.removeEventListener("beforeunload", warn); }, [changed]);
  const section = (i: number, next: HomeInput) => set("home", v.home.map((h, n) => n === i ? next : h)), move = (i: number, by: number) => { const next = [...v.home], [x] = next.splice(i, 1); if (x) next.splice(i + by, 0, x); set("home", next); };
  return (
    <Page title="Shop and theme" actions={<a className={ui.btn} href="/" target="_blank" rel="noreferrer"><Icon name="external" size={16} />Open the shop</a>}>
      <form className={`${ui.stack} ${ui.loose}`} noValidate onSubmit={(e) => { e.preventDefault(); setTried(true); if (Object.values(bad).some(Boolean)) requestAnimationFrame(() => document.querySelector<HTMLElement>("[aria-invalid=true]")?.focus()); else void send.run(tidy(v)); }}>
        {unready && <Note tone="wait" action={<Button onClick={toLegal}>Go to legal details</Button>}><b>Fill in the legal details first.</b> No setting on this page can be saved without them: the registered name, address, support email, support phone and grievance officer.</Note>}
        <fieldset disabled={!write} className={s.theme}>
          <Card title="Look">
            <div className={s.colour}><input type="color" aria-label="Pick the main colour" value={derived ? v.theme.accent : "#0b4a7a"} onChange={(e) => theme("accent", e.target.value)} /><TextField label="Main colour" value={v.theme.accent} maxLength={7} error={bad.accent} onChange={(e) => theme("accent", e.target.value.trim().toLowerCase())} /></div>
            {derived && <div role="status">{derived.adjusted ? <Note tone="wait">White pages need 4.5 to 1 contrast. This colour has {derived.ratio.toFixed(1)}. Text and buttons use the darker {derived.light["--ly-accent"]} instead.</Note> : <Note tone="ok">Easy to read: {derived.ratio.toFixed(1)} to 1 contrast. The rule is 4.5.</Note>}</div>}
            <SelectField label="Letters" value={v.theme.font} onChange={(e) => theme("font", e.target.value as Theme["font"])}><option value="anek">Anek, for ten Indian scripts</option><option value="system">The letters of the device</option><option value="serif">Serif</option></SelectField>
            <div className={ui.field}><label className={ui.label} htmlFor="radius">Corners: {v.theme.radius} px</label><input id="radius" type="range" min={0} max={16} value={v.theme.radius} onChange={(e) => theme("radius", Number(e.target.value))} /></div>
            <SelectField label="Light or dark" value={v.theme.mode} onChange={(e) => theme("mode", e.target.value as Theme["mode"])}><option value="auto">Follow the shopper's device</option><option value="light">Always light</option><option value="dark">Always dark</option></SelectField>
            <SelectField label="Spacing" value={v.theme.density} onChange={(e) => theme("density", e.target.value as Theme["density"])}><option value="comfortable">Roomy</option><option value="compact">Compact</option></SelectField>
          </Card>
          <Preview theme={v.theme} name={v.name} />
        </fieldset>
        <fieldset disabled={!write} className={s.editor}>
          <div className={`${ui.stack} ${ui.loose}`}>
            <Card title="Name"><TextField label="Shop name" maxLength={80} value={v.name} error={tried ? bad.name : undefined} onChange={(e) => set("name", e.target.value)} /><TextField label="One line about the shop" optional maxLength={160} value={v.tagline ?? ""} onChange={(e) => set("tagline", e.target.value || null)} /><div><p className={ui.label}>Logo <span className="soft">(optional)</span></p><Pictures one media={logo} title={v.name} onChange={(m) => { setLogo(m); set("logo_id", m[0]?.id ?? null); }} /></div></Card>
            <Card title="Front page" actions={<SelectField label="Add a section" hideLabel value="" onChange={(e) => { if (e.target.value) set("home", [...v.home, blank(e.target.value as HomeInput["type"])]); }}><option value="">Add a section</option>{Object.entries(TITLES).map(([t, l]) => <option key={t} value={t}>{l}</option>)}</SelectField>}>
              {v.home.map((h, i) => <div key={i} className={s.block}><div className={ui.stack}><h3>{TITLES[h.type]}</h3>
                {h.type !== "text" && <TextField label="Title" maxLength={120} value={h.title} onChange={(e) => section(i, { ...h, title: e.target.value })} />}
                {h.type === "hero" && <><TextArea label="Text" maxLength={500} value={h.text} onChange={(e) => section(i, { ...h, text: e.target.value })} /><div className={ui.two}><TextField label="Button" maxLength={40} value={h.link_label} onChange={(e) => section(i, { ...h, link_label: e.target.value })} /><TextField label="Goes to" value={h.link} placeholder="/c/cookware" onChange={(e) => section(i, { ...h, link: e.target.value })} /></div><Pictures one title={h.title} media={pics.filter((m) => m.id === h.media_id)} onChange={(m) => { setPics((o) => [...o, ...m]); section(i, { ...h, media_id: m[0]?.id ?? null }); }} /></>}
                {h.type === "products" && <div className={ui.two}><SelectField label="From" value={h.category_id ?? ""} onChange={(e) => section(i, { ...h, category_id: e.target.value || null })}><option value="">Every category</option>{cats.map((c) => <option key={c.id} value={c.id}>{c.name}</option>)}</SelectField><TextField label="How many" type="number" min={1} max={24} value={h.limit} onChange={(e) => section(i, { ...h, limit: Math.min(24, Math.max(1, Number(e.target.value) || 1)) })} /></div>}
                {h.type === "text" && <TextArea label="Text, a new paragraph on each line" value={h.blocks.map((b) => b.type === "list" ? b.items.map((x) => `- ${x}`).join("\n") : b.type === "heading" ? `# ${b.text}` : b.text).join("\n")} hint="Start a line with # for a heading, or with - for a list." onChange={(e) => section(i, { type: "text", blocks: textBlocks(e.target.value) })} />}
              </div><div className={s.tools}><IconButton icon="up" label={`Move ${TITLES[h.type]} up`} disabled={i === 0} onClick={() => move(i, -1)} /><IconButton icon="down" label={`Move ${TITLES[h.type]} down`} disabled={i === v.home.length - 1} onClick={() => move(i, 1)} /><IconButton icon="trash" label={`Remove ${TITLES[h.type]}`} onClick={() => set("home", v.home.filter((_, n) => n !== i))} /></div></div>)}
              {!v.home.length && <p className="soft">With no sections, the front page shows all products.</p>}
            </Card>
          </div>
          <div className={`${ui.stack} ${ui.loose}`}>
            <Card title="Ways to pay">{(Object.keys(METHOD) as PaymentMethod[]).map((m) => <Check key={m} label={METHOD[m]} hint={m === "test" ? "Switch this off before you open." : m === "credit" ? "Only for trade accounts." : undefined} checked={v.payment_methods.includes(m)} onChange={(e) => set("payment_methods", e.target.checked ? [...v.payment_methods, m] : v.payment_methods.filter((x) => x !== m))} />)}{!v.payment_methods.length && <Note tone="wait">Nobody can order until you choose a way to pay.</Note>}</Card>
            <Card title="Returns"><TextField label="Days to ask for a return" type="number" min={0} max={90} hint="Counted from delivery. With 0, buyers cannot ask by themselves. Say the same on your page about returns." value={v.return_days ?? 7} error={bad.days} onChange={(e) => set("return_days", e.target.value === "" ? 0 : Number(e.target.value))} /></Card>
            <div id="legal"><Card title="Legal details"><p className="small soft">Indian rules ask every online shop to show these.</p><TextField label="Registered name" maxLength={200} error={tried ? bad.business_name : undefined} value={v.legal.business_name} onChange={(e) => legal("business_name", e.target.value)} /><TextArea label="Address" maxLength={500} error={tried ? bad.address : undefined} value={v.legal.address} onChange={(e) => legal("address", e.target.value)} /><TextField label="GSTIN" optional maxLength={15} value={v.legal.gstin ?? ""} error={bad.gstin} onChange={(e) => legal("gstin", e.target.value)} /><TextField label="Support email" type="email" value={v.legal.support_email} error={tried ? bad.support_email : undefined} onChange={(e) => legal("support_email", e.target.value)} /><TextField label="Support phone" type="tel" maxLength={24} error={tried ? bad.support_phone : undefined} value={v.legal.support_phone} onChange={(e) => legal("support_phone", e.target.value)} /><TextField label="Grievance officer" hint="A name and how to reach them." maxLength={200} error={tried ? bad.grievance_officer : undefined} value={v.legal.grievance_officer} onChange={(e) => legal("grievance_officer", e.target.value)} /></Card></div>
          </div>
        </fieldset>
        {tried && bad.home && <Note tone="bad">{bad.home}</Note>}
        {hasCode(send.error, "claim_without_evidence") ? <Note tone="bad" live><b>Reword one text, then save again.</b> {claimAt((send.error as Error).message)}</Note> : <Failure error={send.error} />}
        {write && <div className={s.savebar}><span className="soft" role="status">{changed ? "You have unsaved changes." : "Everything is saved."}</span>{changed && <Button onClick={() => setV(saved)}>Undo changes</Button>}<Button type="submit" look="primary" busy={send.busy} disabled={!changed}>Save settings</Button></div>}
      </form>{fresh.dialog}
    </Page>
  );
}
export function textBlocks(text: string): Extract<HomeSection, { type: "text" }>["blocks"] {
  const out: Extract<HomeSection, { type: "text" }>["blocks"] = [];
  for (const line of text.split("\n")) {
    const last = out.at(-1);
    if (line.startsWith("- ")) { if (last?.type === "list") last.items.push(line.slice(2)); else out.push({ type: "list", items: [line.slice(2)] }); } else if (line.startsWith("# ")) out.push({ type: "heading", text: line.slice(2) }); else out.push({ type: "paragraph", text: line });
  }
  return out;
}
/** The real tokens on real parts, scoped to this box, in both modes. */
function Preview({ theme, name }: { theme: Theme; name: string }) {
  const id = `sample${useId().replace(/\W/g, "")}`, [dark, setDark] = useState(false), css = derive(theme.accent), text = css ? themeCss(theme, css, `#${id}`) : "";
  const [sheet] = useState(() => new CSSStyleSheet());
  useEffect(() => { document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet]; return () => { document.adoptedStyleSheets = document.adoptedStyleSheets.filter((x) => x !== sheet); }; }, [sheet]);
  useEffect(() => { sheet.replaceSync(text); }, [sheet, text]);
  return (
    <div className={s.preview}><div className={`${ui.row} ${ui.between}`}><h2 className={ui.h2}>Preview</h2><Button aria-pressed={dark} onClick={() => setDark(!dark)}><Icon name={dark ? "moon" : "sun"} size={16} />{dark ? "Dark" : "Light"}</Button></div>
      <div id={id} className={s.sample} data-mode={dark ? "dark" : "light"} data-theme-sample inert aria-label="Preview of the shop"><div className={s.samplebar}><b>{name || "Your shop"}</b><span className={ui.btn}>Cart</span></div>
        <div className={s.samplebody}><div className={s.samplepic}><Icon name="box" size={48} /></div><div className={ui.stack}><h3>A product with its price</h3><p style={{ fontSize: "1.75rem", fontWeight: 650, lineHeight: 1 }}>₹1,349</p><Proof title="Why this price" open rows={[{ label: "Shop price", value: "₹1,499" }, { label: "Offer, ends 31 Dec", value: "−₹150" }, { label: "You pay", value: "₹1,349", sum: true }]} /><span><Tag tone="ok">In stock</Tag></span><span className={`${ui.btn} ${ui.primary}`}>Add to cart</span></div></div></div></div>
  );
}
