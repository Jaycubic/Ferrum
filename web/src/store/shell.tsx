// SPDX-License-Identifier: AGPL-3.0-only
import * as shop from "@lynerrum/client/shop";
import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { Link, NavLink, useLocation, useNavigate, useSearchParams } from "react-router";
import { useGet } from "../lib/api";
import { Icon } from "../ui/icons";
import { Amount, cx, Picture, ui, useDebounced } from "../ui/kit";
import { ModeButton } from "../ui/mode";
import { childrenOf, useCart, useShop } from "./context";
import s from "./store.module.css";

function Search() {
  const { categories } = useShop(), go = useNavigate(), { pathname } = useLocation(), [params] = useSearchParams();
  const current = pathname === "/search" ? params.get("q") ?? "" : "";
  const [text, setText] = useState(current), [open, setOpen] = useState(false), [at, setAt] = useState(-1);
  const [from, setFrom] = useState(current);
  if (current !== from) { setFrom(current); setText(current); }
  const list = useId(), box = useRef<HTMLFormElement>(null), slow = useDebounced(text.trim(), 180);
  const found = useGet(open && slow.length > 1 ? shop.products({ q: slow, limit: 5 }) : null, { keep: true });
  const lower = text.trim().toLowerCase();
  const cats = lower.length > 1 ? categories.filter((c) => c.name.toLowerCase().includes(lower)).slice(0, 3) : [];
  const options = lower.length > 1 ? [...cats.map((c) => ({ to: `/c/${c.slug}`, key: c.id, node: <><Icon name="right" size={16} /><span>{c.name}</span><span className="soft small">Category</span></> })),
    ...(found.data?.items ?? []).map((p) => ({ to: `/p/${p.slug}`, key: p.id, node: <><span className={s.thumb}><Picture media={p.image} /></span><span>{p.title}</span><Amount of={p.from} /></> }))] : [];
  const shown = open && options.length > 0;
  useEffect(() => {
    const away = (e: PointerEvent) => { if (!box.current?.contains(e.target as Node)) setOpen(false); };
    document.addEventListener("pointerdown", away); return () => document.removeEventListener("pointerdown", away);
  }, []);
  const leave = (to: string) => { setOpen(false); setAt(-1); void go(to); };
  return (
    <form ref={box} className={s.search} role="search" onSubmit={(e) => { e.preventDefault(); const pick = options[at]; leave(pick ? pick.to : `/search?q=${encodeURIComponent(text.trim())}`); }}
      onBlur={(e) => { if (!e.currentTarget.contains(e.relatedTarget)) setOpen(false); }}>
      <label className="sr" htmlFor={`${list}-q`}>Search products</label>
      <input id={`${list}-q`} className={ui.input} type="search" autoComplete="off" enterKeyHint="search" placeholder="Search by name or code" value={text}
        role="combobox" aria-expanded={shown} aria-controls={list} aria-autocomplete="list" aria-activedescendant={at >= 0 && shown ? `${list}-${at}` : undefined}
        onFocus={() => setOpen(true)} onChange={(e) => { setText(e.target.value); setOpen(true); setAt(-1); }}
        onKeyDown={(e) => {
          if (e.key === "Escape" && shown) { e.preventDefault(); setOpen(false); }
          if ((e.key === "ArrowDown" || e.key === "ArrowUp") && options.length) { e.preventDefault(); setOpen(true); const step = e.key === "ArrowDown" ? 1 : -1; setAt((i) => (i + step + options.length + 1) % (options.length + 1) === options.length ? -1 : i === -1 && step === -1 ? options.length - 1 : i + step); }
        }} />
      <button className={cx(ui.btn, ui.primary)} aria-label="Search"><Icon name="search" /></button>
      <ul id={list} role="listbox" aria-label="Suggestions" className={s.suggest} hidden={!shown}>
        {options.map((o, i) => <li key={o.key} id={`${list}-${i}`} role="option" aria-selected={i === at} onPointerDown={(e) => e.preventDefault()} onClick={() => leave(o.to)}>{o.node}</li>)}
      </ul>
    </form>
  );
}

export function Shell({ children }: { children: ReactNode }) {
  const info = useShop(), cart = useCart(), { pathname } = useLocation();
  const count = cart.data?.lines.length ?? 0, top = childrenOf(info.categories, null);
  // Checkout keeps only what helps to finish it.
  const plain = pathname.startsWith("/checkout") || pathname.startsWith("/pay/");
  return (
    <>
      <a className={s.skip} href="#main" onClick={(e) => { e.preventDefault(); const m = document.querySelector<HTMLElement>("main"); if (m) { m.tabIndex = -1; m.focus(); } }}>Skip to content</a>
      <header className={s.top} data-noprint>
        <div className={cx(s.wrap, s.bar)}>
          <Link className={s.brand} to="/">{info.logo ? <img src={info.logo.url} alt={info.name} width={info.logo.width} height={info.logo.height} /> : info.name}</Link>
          {!plain && <Search />}
          <div className={s.tools}>
            {!plain && <Link className={cx(ui.btn, ui.quiet, s.tool)} to="/account"><Icon name="person" /><span>Account</span></Link>}
            <Link className={cx(ui.btn, s.cartlink)} to="/cart"><Icon name="cart" /><span>Cart</span>{count > 0 && <b className="num">{count}<span className="sr"> {count === 1 ? "product" : "products"}</span></b>}</Link>
          </div>
        </div>
        {!plain && <nav className={cx(s.wrap, s.cats)} aria-label="Categories">{top.map((c) => <NavLink key={c.id} to={`/c/${c.slug}`}>{c.name}</NavLink>)}<NavLink to="/track" className={s.track}>Track an order</NavLink></nav>}
      </header>
      <div className={s.body} id="main">{children}</div>
      <footer className={s.foot} data-noprint>
        <div className={cx(s.wrap, s.footgrid)}>
          <div><p className={s.brand}>{info.name}</p>{info.tagline && <p className="soft">{info.tagline}</p>}</div>
          <div><h2>Help</h2><ul><li><Link to="/track">Track an order</Link></li><li><Link to="/legal/returns">Cancel or return</Link></li><li><a href={`mailto:${info.legal.support_email}`}>{info.legal.support_email}</a></li><li><a href={`tel:${info.legal.support_phone.replace(/\s/g, "")}`}>{info.legal.support_phone}</a></li></ul></div>
          <div><h2>The shop</h2><ul><li><Link to="/legal/seller">Who sells here</Link></li><li><Link to="/legal/delivery">Delivery</Link></li><li><Link to="/legal/privacy">Your data</Link></li><li><Link to="/legal/complaints">Complaints</Link></li><li><a href="/trade-desk">Buy wholesale</a></li></ul></div>
        </div>
        <div className={cx(s.wrap, s.footend)}><span className="small soft">{info.legal.business_name}{info.legal.gstin && `, GSTIN ${info.legal.gstin}`}</span><ModeButton /></div>
      </footer>
    </>
  );
}
