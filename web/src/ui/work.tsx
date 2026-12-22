// SPDX-License-Identifier: AGPL-3.0-only
// The frame of every workspace: a fixed list of places with counts, and one page beside it.
import { useEffect, useRef, useState, type ReactNode } from "react";
import { Link, NavLink, useLocation } from "react-router";
import { Icon, type IconName } from "./icons";
import { IconButton, useTitle } from "./kit";
import { ModeButton } from "./mode";
import w from "./work.module.css";

export { w as work };
export interface Place { to: string; label: string; icon: IconName; count?: number | undefined; group?: string }

export function Workspace({ name, kind, places, who, onSignOut, find, children }: { name: string; kind: string; places: Place[]; who: string; onSignOut: () => void; find?: () => void; children: ReactNode }) {
  const drawer = useRef<HTMLDialogElement>(null), side = useRef<HTMLDivElement>(null), { pathname } = useLocation();
  useEffect(() => { drawer.current?.close(); side.current?.querySelector("[aria-current=page]")?.scrollIntoView({ block: "nearest" }); }, [pathname]);
  const groups = [...new Set(places.map((p) => p.group ?? ""))];
  const list = (label: string) => <nav className={w.nav} aria-label={label}>{groups.map((g) => <div key={g}>{g && <h2>{g}</h2>}<ul>{places.filter((p) => (p.group ?? "") === g).map((p) => <li key={p.to}><NavLink to={p.to} end={p.to === "/"}><Icon name={p.icon} size={18} />{p.label}{p.count ? <b><span className="sr">, </span>{p.count}<span className="sr"> waiting</span></b> : null}</NavLink></li>)}</ul></div>)}</nav>;
  const foot = <div className={w.who}><span title={who}>{who}</span><ModeButton /><IconButton icon="out" label="Sign out" onClick={onSignOut} /></div>;
  return (
    <div className={w.work}>
      <div ref={side} className={w.side}><div className={w.shop}><b>{name}</b><span className="small soft">{kind}</span></div>
        {find && <button type="button" className={w.find} onClick={find}><Icon name="search" size={16} />Find<kbd>Ctrl K</kbd></button>}{list(kind)}{foot}</div>
      <div className={w.mobile} data-noprint><IconButton icon="menu" label="Menu" onClick={() => drawer.current?.showModal()} /><b>{name}</b>{find && <IconButton icon="search" label="Find" onClick={find} />}</div>
      <dialog ref={drawer} className={w.drawer} aria-label="Menu" onClick={(e) => { if (e.target === drawer.current || (e.target as HTMLElement).closest("a")) drawer.current?.close(); }}>
        <div className={w.mobile}><IconButton icon="close" label="Close menu" onClick={() => drawer.current?.close()} /><b>{name}</b></div>{list("Menu")}{foot}</dialog>
      <main className={w.main}>{children}</main>
    </div>
  );
}
export function Page({ title, lead, actions, back, children }: { title: string; lead?: ReactNode; actions?: ReactNode; back?: [to: string, label: string]; children: ReactNode }) {
  useTitle(title);
  return <><div className={w.head}><div>{back && <Link className={w.back} to={back[0]}><Icon name="left" size={14} />{back[1]}</Link>}<h1>{title}</h1>{lead && <div className="soft">{lead}</div>}</div>{actions && <div className={w.actions}>{actions}</div>}</div>{children}</>;
}
export function Card({ title, actions, children }: { title?: string; actions?: ReactNode; children: ReactNode }) {
  return <section className={w.card}>{title && (actions ? <div className={w.cardhead}><h2>{title}</h2>{actions}</div> : <h2>{title}</h2>)}{children}</section>;
}
export const Gate = ({ brand, title, children }: { brand: string; title: string; children: ReactNode }) => { useTitle(title); return <main className={w.enter}><div className={w.gate}><p>{brand}</p><h1>{title}</h1>{children}</div></main>; };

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
