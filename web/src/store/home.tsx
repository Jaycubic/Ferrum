// SPDX-License-Identifier: AGPL-3.0-only
import type { HomeSection } from "@lynerrum/client";
import * as shop from "@lynerrum/client/shop";
import { Link } from "react-router";
import { useGet } from "../lib/api";
import { Icon } from "../ui/icons";
import { Blocks, ButtonLink, cx, Failure, Picture, useTitle } from "../ui/kit";
import { childrenOf, useShop } from "./context";
import { Tile, TileBones } from "./tile";
import s from "./store.module.css";

function Hero({ of: h }: { of: Extract<HomeSection, { type: "hero" }> }) {
  const outside = /^https:\/\//.test(h.link);
  return (
    <section className={cx(s.hero, !h.media && s.heroplain)}>
      <div className={s.herotext}><h1>{h.title}</h1><p>{h.text}</p>{outside ? <a href={h.link}>{h.link_label}</a> : <ButtonLink look="primary" to={h.link}>{h.link_label}<Icon name="right" size={16} /></ButtonLink>}</div>
      {h.media && <div className={s.heropic}><Picture media={h.media} eager /></div>}
    </section>
  );
}
function Products({ title, category_id, limit }: { title: string; category_id: string | null; limit: number }) {
  const { categories } = useShop(), cat = categories.find((c) => c.id === category_id);
  const q = useGet(shop.products({ ...(cat ? { category: cat.slug } : {}), limit: Math.min(24, Math.max(1, limit)) }));
  if (q.data && !q.data.items.length) return null;
  // One large picture and whole rows after it: 5, 9, 13 and so on.
  const all = q.data?.items ?? [], lead = all.length >= 5, items = lead ? all.slice(0, 5 + Math.floor((all.length - 5) / 4) * 4) : all;
  return (
    <section className={cx(s.wrap, s.band)}>
      <div className={s.bandhead}><h2>{title}</h2><Link to={cat ? `/c/${cat.slug}` : "/search"}>See all{cat ? ` ${cat.name.toLowerCase()}` : ""}</Link></div>
      {q.isPending ? <TileBones count={4} /> : q.error && !q.data ? <Failure error={q.error} retry={() => void q.refetch()} />
        : <ul className={cx(s.tiles, lead ? s.withlead : s.four)}>{items.map((p, i) => <Tile key={p.id} of={p} lead={lead && i === 0} />)}</ul>}
    </section>
  );
}
/** The shop as a printed index: names set wide, what is inside set small. */
function Index({ title }: { title: string }) {
  const { categories } = useShop();
  return (
    <section className={s.index}><div className={s.wrap}><h2>{title}</h2>
      <ul>{childrenOf(categories, null).map((c) => { const inside = childrenOf(categories, c.id); return (
        <li key={c.id}><h3><Link to={`/c/${c.slug}`}>{c.name}</Link></h3>{inside.length > 0 && <p>{inside.map((x) => <Link key={x.id} to={`/c/${x.slug}`}>{x.name}</Link>)}</p>}</li>
      ); })}</ul></div></section>
  );
}
export function Home() {
  const info = useShop();
  useTitle(info.tagline ? `${info.name}: ${info.tagline}` : info.name);
  const hero = info.home.some((h) => h.type === "hero");
  return (
    <main>
      {!hero && <h1 className="sr">{info.name}</h1>}
      {info.home.length === 0 && <Products title="All products" category_id={null} limit={24} />}
      {info.home.map((h, i) => h.type === "hero" ? <Hero key={i} of={h} /> : h.type === "products" ? <Products key={i} {...h} /> : h.type === "categories" ? <Index key={i} title={h.title} /> : <section key={i} className={cx(s.wrap, s.band)}><Blocks blocks={h.blocks} /></section>)}
    </main>
  );
}
