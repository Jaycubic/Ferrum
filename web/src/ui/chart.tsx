// SPDX-License-Identifier: AGPL-3.0-only
// Plain charts: one series, direct labels, and the numbers in a table for everyone.
import type { Money } from "@lynerrum/client";
import { useEffect, useRef, useState } from "react";
import { format } from "../lib/money";
import s from "./ui.module.css";

export interface Bar { label: string; long?: string; value: Money; note?: string }
/** A round top value, so the guide lines are easy to read. */
export function niceTop(max: number): number {
  if (max <= 0) return 1;
  const power = 10 ** Math.floor(Math.log10(max));
  return ([1, 2, 3, 4, 5, 6, 8, 10].find((m) => m * power >= max) ?? 10) * power;
}
/** ₹1.2 L and ₹3.4 Cr, as shop owners say it. */
export function compact(money: Money): string {
  const rupees = Math.round(Math.abs(money.amount) / 100);
  if (rupees < 100_000) return format({ ...money, amount: rupees * 100 });
  const [unit, name] = rupees >= 10_000_000 ? [1_000_000, "Cr"] as const : [10_000, "L"] as const;
  const tenths = Math.round(rupees / unit);
  return `₹${Math.floor(tenths / 10)}${tenths % 10 ? `.${tenths % 10}` : ""} ${name}`;
}
export function Bars({ data, label, height = 220 }: { data: Bar[]; label: string; height?: number }) {
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(640);
  useEffect(() => {
    const el = box.current; if (!el) return;
    const seen = new ResizeObserver(([e]) => { if (e) setWidth(Math.max(240, Math.round(e.contentRect.width))); });
    seen.observe(el); return () => seen.disconnect();
  }, []);
  const [at, setAt] = useState<number | null>(null);
  const currency = data[0]?.value.currency ?? "INR";
  const top = niceTop(Math.max(...data.map((d) => d.value.amount), 0));
  const left = 58, bottom = 24, head = 22, plot = height - bottom - head;
  const slot = (width - left) / Math.max(1, data.length), bar = Math.min(48, Math.max(2, slot * 0.66));
  const every = Math.ceil(data.length / Math.max(1, Math.floor((width - left) / 56)));
  const shown = at === null ? null : data[at];
  return (
    <figure className={s.chart}>
      <div ref={box}>
        <svg className={s.bars} width={width} height={height} viewBox={`0 0 ${width} ${height}`} role="group" aria-label={label}>
          {[0, 0.5, 1].map((f) => { const y = head + plot * (1 - f); return <g key={f} aria-hidden="true"><line x1={left} x2={width} y1={y} y2={y} /><text x={left - 8} y={y + 4} textAnchor="end">{compact({ amount: top * f, currency })}</text></g>; })}
          {data.map((d, i) => {
            const h = Math.max(d.value.amount > 0 ? 2 : 0, plot * (d.value.amount / top)), x = left + slot * i + (slot - bar) / 2, y = head + plot - h;
            return (
              <g key={i} tabIndex={0} role="img" aria-label={`${d.long ?? d.label}: ${format(d.value)}${d.note ? `, ${d.note}` : ""}`} onPointerEnter={() => setAt(i)} onPointerLeave={() => setAt(null)} onFocus={() => setAt(i)} onBlur={() => setAt(null)}>
                <rect x={left + slot * i} y={head} width={slot} height={plot} style={{ fill: "transparent", stroke: "none" }} />
                <rect x={x} y={y} width={bar} height={h} rx={Math.min(3, bar / 2)} />
                {i % every === 0 && <text x={left + slot * (i + 0.5)} y={height - 6} textAnchor="middle" aria-hidden="true">{d.label}</text>}
                {at === i && <text className={s.val} x={Math.min(width - 34, Math.max(left + 30, x + bar / 2))} y={y - 6} textAnchor="middle" aria-hidden="true">{compact(d.value)}</text>}
              </g>
            );
          })}
        </svg>
      </div>
      <figcaption className="small soft" aria-hidden="true">{shown ? `${shown.long ?? shown.label}: ${format(shown.value)}${shown.note ? `, ${shown.note}` : ""}` : label}</figcaption>
    </figure>
  );
}
export function Lanes({ data }: { data: Bar[] }) {
  const max = Math.max(1, ...data.map((d) => d.value.amount));
  return <ul className={s.stack}>{data.map((d, i) => <li key={i} className={s.lane}><span>{d.label}</span><i style={{ width: `${(Math.max(0, d.value.amount) / max) * 100}%` }} aria-hidden="true" /><b className="num">{format(d.value)}</b></li>)}</ul>;
}
