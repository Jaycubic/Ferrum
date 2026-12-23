// SPDX-License-Identifier: AGPL-3.0-only
// The frame of every workspace: a fixed list of places with counts, and one page beside it.
import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { Link, NavLink, useLocation } from "react-router";
import type { Leaving } from "../lib/session";
import { chooseMode, chosenMode, type Mode } from "../lib/theme";
import { Icon, type IconName } from "./icons";
import { Button, Choices, Failure, IconButton, useTitle } from "./kit";
import { Mark } from "./mark";
import w from "./work.module.css";

export { w as work };
export interface Place { to: string; label: string; icon: IconName; count?: number | undefined; group?: string }
export interface Person { name: string; email?: string | undefined; note?: string | undefined; security?: string | undefined }

export function Workspace({ name, kind, places, who, out, find, help, children }: { name: string; kind: string; places: Place[]; who: Person; out: Leaving; find?: { open: () => void; label: string }; help?: ReactNode; children: ReactNode }) {
  const drawer = useRef<HTMLDialogElement>(null), side = useRef<HTMLDivElement>(null), { pathname } = useLocation();
  useEffect(() => { drawer.current?.close(); side.current?.querySelector("[aria-current=page]")?.scrollIntoView({ block: "nearest" }); }, [pathname]);
  const groups = [...new Set(places.map((p) => p.group ?? ""))];
  const list = (label: string) => <nav className={w.nav} aria-label={label}>{groups.map((g) => <div key={g}>{g && <h2>{g}</h2>}<ul>{places.filter((p) => (p.group ?? "") === g).map((p) => <li key={p.to}><NavLink to={p.to} end={p.to === "/"}><Icon name={p.icon} size={18} />{p.label}{p.count ? <b><span className="sr">, </span>{p.count}<span className="sr"> waiting</span></b> : null}</NavLink></li>)}</ul></div>)}</nav>;
  const brand = <div className={w.shop}><Mark size={30} /><div><b title={name}>{name}</b><span>{kind}</span></div></div>;
  return (
    <div className={w.work}>
      <div ref={side} className={w.side}>{brand}{list(kind)}</div>
      <div className={w.page}>
        <header className={w.top} data-noprint>
          <IconButton className={w.menu} icon="menu" label="Menu" onClick={() => drawer.current?.showModal()} /><b className={w.topname}>{name}</b>
          {find && <button type="button" className={w.find} aria-keyshortcuts="Control+K" onClick={find.open}><Icon name="search" size={18} /><span>{find.label}</span><kbd>Ctrl K</kbd></button>}
          <div className={w.tools}>{help && <Pop label="Help" face={<Icon name="help" />} className={w.helpbtn}><div className={w.help}>{help}</div></Pop>}<Account who={who} out={out} /></div>
        </header>
        <main className={w.main}>{children}</main>
      </div>
      <dialog ref={drawer} className={w.drawer} aria-label="Menu" onClick={(e) => { if (e.target === drawer.current || (e.target as HTMLElement).closest("a")) drawer.current?.close(); }}>
        <div className={w.drawerhead}>{brand}<IconButton icon="close" label="Close menu" onClick={() => drawer.current?.close()} /></div>{list("Menu")}</dialog>
    </div>
  );
}
/** A button and what it opens. The browser closes it with Escape, or with a press somewhere else. */
function Pop({ label, named = false, face, className, children }: { label: string; /** The face says the name in words itself. */ named?: boolean; face: ReactNode; className?: string | undefined; children: ReactNode }) {
  const id = useId(), box = useRef<HTMLDivElement>(null), { pathname } = useLocation();
  useEffect(() => { box.current?.hidePopover(); }, [pathname]);
  return <div className={w.pop}><button type="button" className={className} {...(named ? {} : { "aria-label": label, title: label })} popoverTarget={id}>{face}</button><div ref={box} id={id} popover="auto" role="group" aria-label={label} className={w.sheet}>{children}</div></div>;
}
const initials = (name: string) => name.split(/[^\p{L}\p{N}]+/u).filter(Boolean).slice(0, 2).map((x) => x[0]?.toUpperCase()).join("");
function Account({ who, out }: { who: Person; out: Leaving }) {
  const [mode, setMode] = useState<Mode>(chosenMode() ?? "auto");
  return (
    <Pop named label={`Your account: ${who.name}`} className={w.person} face={<><span className="sr">Your account: </span><span className={w.face} aria-hidden="true">{initials(who.name)}</span><span className={w.personname}>{who.name}</span><Icon name="down" size={14} /></>}>
      <div className={w.me}><span className={w.face} aria-hidden="true">{initials(who.name)}</span><div><b>{who.name}</b>{who.email && who.email !== who.name && <span>{who.email}</span>}{who.note && <span>{who.note}</span>}</div></div>
      <Choices legend="Colours" value={mode} onChange={(m) => { chooseMode(m); setMode(m); }} options={[["auto", <><Icon key="i" name="screen" size={16} />Device</>], ["light", <><Icon key="i" name="sun" size={16} />Light</>], ["dark", <><Icon key="i" name="moon" size={16} />Dark</>]]} />
      {who.security && <Link className={w.item} to={who.security}><Icon name="lock" size={18} />Password and two-step sign-in</Link>}
      <Failure error={out.error} />
      <Button wide busy={out.busy} onClick={out.run}>{!out.busy && <Icon name="out" size={18} />}Sign out</Button>
    </Pop>
  );
}
export function Page({ title, lead, actions, back, children }: { title: string; lead?: ReactNode; actions?: ReactNode; back?: [to: string, label: string]; children: ReactNode }) {
  useTitle(title);
  return <><div className={w.head}><div>{back && <nav className={w.crumbs} aria-label="Where you are"><Link to={back[0]}>{back[1]}</Link><Icon name="right" size={12} /><span aria-current="page">{title}</span></nav>}<h1>{title}</h1>{lead && <div className="soft">{lead}</div>}</div>{actions && <div className={w.actions}>{actions}</div>}</div>{children}</>;
}
export function Card({ title, actions, children }: { title?: string; actions?: ReactNode; children: ReactNode }) {
  return <section className={w.card}>{title && (actions ? <div className={w.cardhead}><h2>{title}</h2>{actions}</div> : <h2>{title}</h2>)}{children}</section>;
}

export interface Hit { key: string; label: string; note?: string; icon: IconName; go: () => void }
/** Ctrl+K: every screen, and what `search` finds. */
export function Palette({ open, onClose, search }: { open: boolean; onClose: () => void; search: (text: string) => { hits: Hit[]; busy: boolean } }) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => { const d = ref.current; if (open && d && !d.open) d.showModal(); }, [open]);
  if (!open) return null;
  return <dialog ref={ref} className={w.palette} aria-label="Find" onClose={onClose} onClick={(e) => { if (e.target === ref.current) onClose(); }}><PaletteBody onClose={onClose} search={search} /></dialog>;
}
function PaletteBody({ onClose, search }: { onClose: () => void; search: (text: string) => { hits: Hit[]; busy: boolean } }) {
  const [text, setText] = useState(""), [at, setAt] = useState(0), { hits, busy } = search(text.trim()), now = Math.min(at, hits.length - 1);
  const run = (hit: Hit | undefined) => { if (hit) { onClose(); hit.go(); } };
  return (
    <>
      <input autoFocus role="combobox" aria-expanded="true" aria-controls="palette-list" aria-activedescendant={hits.length ? `palette-${now}` : undefined} aria-label="Find a screen, an order or a product" placeholder="Find a screen, an order or a product" value={text}
        onChange={(e) => { setText(e.target.value); setAt(0); }}
        onKeyDown={(e) => { if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); const next = (now + (e.key === "ArrowDown" ? 1 : -1) + hits.length) % Math.max(1, hits.length); setAt(next); document.getElementById(`palette-${next}`)?.scrollIntoView({ block: "nearest" }); } if (e.key === "Enter") { e.preventDefault(); run(hits[now]); } }} />
      <ul id="palette-list" role="listbox" aria-label="Results">{hits.map((h, i) => <li key={h.key} id={`palette-${i}`} role="option" aria-selected={i === now} onClick={() => run(h)} onPointerMove={() => setAt(i)}><Icon name={h.icon} size={18} /><span>{h.label}</span><span className="small soft">{h.note}</span></li>)}</ul>
      {!hits.length && <p className="soft" role="status">{busy ? "Looking" : "Nothing found. Try an order number, a name or a product code."}</p>}
    </>
  );
}
