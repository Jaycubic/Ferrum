// SPDX-License-Identifier: AGPL-3.0-only
import type { Money, ProductCard } from "@lynerrum/client";
import { Link } from "react-router";
import { Amount, cx, Picture, Stars } from "../ui/kit";
import s from "./store.module.css";

/** Shown only when it is true: the price now is below the lowest of the 30 days before. */
export function Lowest({ price, lowest }: { price: Money; lowest: Money | null }) {
  if (!lowest) return null;
  return lowest.amount > price.amount
    ? <p className={s.lowest}>Lowest in the 30 days before: <s className="num"><span className="sr">was </span><Amount of={lowest} /></s></p>
    : <p className={s.lowest}>Lowest in the past 30 days: <Amount of={lowest} /></p>;
}
export function Tile({ of: p, lead, eager }: { of: ProductCard; lead?: boolean; eager?: boolean }) {
  return (
    <li className={cx(s.tile, lead && s.lead)}>
      <div className={s.shot}><Picture media={p.image} eager={eager ?? false} /></div>
      <div className={s.tiletext}>
        <h3><Link to={`/p/${p.slug}`}>{p.title}</Link></h3>
        <p className={s.tileprice}><Amount of={p.from} /></p>
        <Lowest price={p.from} lowest={p.lowest_30_days} />
        {p.rating && p.rating.count > 0 && <Stars rating={p.rating} />}
        {!p.in_stock && <p className={s.gone}>Out of stock</p>}
      </div>
    </li>
  );
}
export const TileBones = ({ count = 8, front = false }: { count?: number; front?: boolean }) => <ul className={cx(s.tiles, front && s.shelf)} aria-busy="true">{Array.from({ length: count }, (_, i) => <li key={i} className={s.tile}><div className={cx(s.shot, s.wait)} /><div className={cx(s.line, s.wait)} /><div className={cx(s.line, s.short, s.wait)} /></li>)}</ul>;
