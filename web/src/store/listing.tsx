// SPDX-License-Identifier: AGPL-3.0-only
// Search results and category pages. The address holds every filter, so a list can be shared.
import type { SearchResult } from "@lynerrum/client";
import * as shop from "@lynerrum/client/shop";
import { keepPreviousData, useInfiniteQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Link, useParams, useSearchParams } from "react-router";
import { api, keyOf } from "../lib/api";
import { format, parse, plain } from "../lib/money";
import { Icon } from "../ui/icons";
import { Button, Check, cx, Dialog, Empty, Failure, More, SelectField, TextField, ui, useTitle } from "../ui/kit";
import { childrenOf, useShop } from "./context";
import { Lost } from "./lost";
import { Tile, TileBones } from "./tile";
import s from "./store.module.css";

const SORTS = [["relevance", "Best match"], ["price", "Price, low to high"], ["-price", "Price, high to low"], ["new", "Newest first"]] as const;

export function Listing() {
  const { slug } = useParams(), { categories, currency } = useShop();
  const [params, setParams] = useSearchParams(), [sheet, setSheet] = useState(false);
  const cat = categories.find((c) => c.slug === slug), q = params.get("q") ?? "";
  const change = (edit: (p: URLSearchParams) => void) => { const next = new URLSearchParams(params); edit(next); setParams(next, { preventScrollReset: true, replace: true }); };
  const number = (name: string) => { const n = Number(params.get(name)); return params.has(name) && Number.isInteger(n) && n >= 0 ? n : undefined; };
  const sort = SORTS.find(([v]) => v === params.get("sort"))?.[0], attrs = params.getAll("attr"), min = number("min"), max = number("max"), inStock = params.get("in_stock") === "true", brand = params.get("brand");
  const call = shop.products({ ...(q ? { q } : {}), ...(slug ? { category: slug } : {}), ...(brand ? { brand } : {}), ...(min !== undefined ? { min } : {}), ...(max !== undefined ? { max } : {}), ...(inStock ? { in_stock: true } : {}), ...(attrs.length ? { attr: attrs } : {}), ...(sort ? { sort } : {}), limit: 24 });
  const list = useInfiniteQuery({
    queryKey: [...keyOf(call), "tiles"], initialPageParam: "", placeholderData: keepPreviousData,
    queryFn: ({ signal, pageParam }): Promise<SearchResult> => api.send({ ...call, query: { ...call.query, ...(pageParam ? { after: pageParam } : {}) } }, { signal }),
    getNextPageParam: (last: SearchResult) => last.next ?? undefined,
  });
  const title = cat?.name ?? (q ? `Results for “${q}”` : "All products");
  useTitle(title);
  if (slug && !cat) return <Lost />;
  const first = list.data?.pages[0], items = list.data?.pages.flatMap((p) => p.items) ?? [];
  const toggle = (value: string) => change((p) => { const rest = p.getAll("attr").filter((a) => a !== value); const had = rest.length !== p.getAll("attr").length; p.delete("attr"); for (const a of had ? rest : [...rest, value]) p.append("attr", a); });
  const money = (amount: number) => format({ amount, currency });
  const chips: [string, () => void][] = [
    ...attrs.map((a): [string, () => void] => [a.replace(":", ": "), () => toggle(a)]),
    ...(brand ? [[`Brand: ${brand}`, () => change((p) => p.delete("brand"))] as [string, () => void]] : []),
    ...(min !== undefined || max !== undefined ? [[min !== undefined && max !== undefined ? `${money(min)} to ${money(max)}` : min !== undefined ? `From ${money(min)}` : `Up to ${money(max ?? 0)}`, () => change((p) => { p.delete("min"); p.delete("max"); })] as [string, () => void]] : []),
    ...(inStock ? [["In stock", () => change((p) => p.delete("in_stock"))] as [string, () => void]] : []),
  ];
  const clear = () => change((p) => { for (const k of ["attr", "min", "max", "in_stock", "brand"]) p.delete(k); });
  const filters = (
    <div className={s.filters}>
      <Check label="In stock now" checked={inStock} onChange={() => change((p) => { if (inStock) p.delete("in_stock"); else p.set("in_stock", "true"); })} />
      <PriceRange key={`${min}-${max}`} min={min} max={max} currency={currency} onSet={(a, b) => change((p) => { p.delete("min"); p.delete("max"); if (a !== undefined) p.set("min", String(a)); if (b !== undefined) p.set("max", String(b)); })} />
      {first?.facets.map((f) => <fieldset key={f.name}><legend>{f.name}</legend>{f.values.map((v) => { const value = `${f.name}:${v.value}`; return <Check key={v.value} label={<>{v.value} <span className="soft small num">{v.count}</span></>} checked={attrs.includes(value)} onChange={() => toggle(value)} />; })}</fieldset>)}
    </div>
  );
  const parent = categories.find((c) => c.id === cat?.parent_id), siblings = cat ? childrenOf(categories, cat.id) : [];
  return (
    <main className={s.wrap}>
      <div className={s.listhead}>
        {parent && <p className="small"><Link to={`/c/${parent.slug}`}>{parent.name}</Link></p>}
        <h1>{title}</h1>
        {siblings.length > 0 && <ul className={s.inside}>{siblings.map((c) => <li key={c.id}><Link to={`/c/${c.slug}`}>{c.name}</Link></li>)}</ul>}
      </div>
      <div className={s.listing}>
        <aside className={s.aside} aria-label="Filters">{filters}</aside>
        <section aria-label="Products" className={cx(ui.stack, list.isPlaceholderData && s.stale)}>
          <div className={s.listbar}>
            <p role="status" className="num">{first ? `${first.total} ${first.total === 1 ? "product" : "products"}` : "Loading"}</p>
            <Button className={s.filterbtn} onClick={() => setSheet(true)}><Icon name="filter" size={16} />Filter{chips.length > 0 && ` (${chips.length})`}</Button>
            <SelectField label="Sort by" hideLabel value={sort ?? "relevance"} onChange={(e) => change((p) => p.set("sort", e.target.value))}>{SORTS.map(([v, l]) => <option key={v} value={v}>{l}</option>)}</SelectField>
          </div>
          {chips.length > 0 && <ul className={s.chips} aria-label="Filters in use">{chips.map(([label, drop]) => <li key={label}><button type="button" onClick={drop}>{label}<Icon name="close" size={14} label="Remove filter" /></button></li>)}<li><Button look="quiet" onClick={clear}>Clear all</Button></li></ul>}
          {list.isPending ? <TileBones /> : list.error && !list.data ? <Failure error={list.error} retry={() => void list.refetch()} /> : items.length ? <ul className={s.tiles}>{items.map((p, i) => <Tile key={p.id} of={p} eager={i < 4} />)}</ul>
            : chips.length ? <Empty title="Nothing matches every filter" action={<Button look="primary" onClick={clear}>Clear the filters</Button>}>Remove one filter at a time to see more.</Empty>
              : <Empty title={q ? `Nothing found for “${q}”` : "Nothing here yet"}>{q ? "Check the spelling, or use a shorter word such as “kadai”." : "New products appear here as soon as they are on sale."}</Empty>}
          <More list={{ more: list.hasNextPage ? () => void list.fetchNextPage() : null, loadingMore: list.isFetchingNextPage }} />
        </section>
      </div>
      <Dialog title="Filter" open={sheet} onClose={() => setSheet(false)}>{filters}<Button look="primary" onClick={() => setSheet(false)}>Show {first?.total ?? 0} products</Button></Dialog>
    </main>
  );
}
function PriceRange({ min, max, currency, onSet }: { min: number | undefined; max: number | undefined; currency: string; onSet: (min?: number, max?: number) => void }) {
  const [a, setA] = useState(min === undefined ? "" : plain({ amount: min, currency })), [b, setB] = useState(max === undefined ? "" : plain({ amount: max, currency }));
  return (
    <form onSubmit={(e) => { e.preventDefault(); let x = parse(a, currency)?.amount, y = parse(b, currency)?.amount; if (x !== undefined && y !== undefined && x > y) [x, y] = [y, x]; onSet(x, y); }}>
      <fieldset><legend>Price</legend><div className={s.range}><TextField label="From" optional hideLabel placeholder="From ₹" inputMode="numeric" value={a} onChange={(e) => setA(e.target.value)} /><TextField label="Up to" optional hideLabel placeholder="Up to ₹" inputMode="numeric" value={b} onChange={(e) => setB(e.target.value)} /><Button type="submit" aria-label="Apply the price range">Apply</Button></div></fieldset>
    </form>
  );
}
