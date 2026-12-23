// SPDX-License-Identifier: AGPL-3.0-only
// Every page in front of a workspace or an account: what the place is for on one side, the form on the other.
import type { ReactNode } from "react";
import { cx } from "./cx";
import g from "./gate.module.css";
import { useTitle } from "./kit";
import { Ledger, Mark, type Line } from "./mark";

type Kind = "Desk" | "Trade" | "Console";
/** The sums are right. They are examples, and say so. */
const ABOUT: Record<Kind, { says: string; title: string; lines: Line[]; sum: Line }> = {
  Desk: { says: "Run the shop from one desk. Every price, stock count and order can show how it came to be.", title: "An example order", lines: [{ label: "2 jars at ₹480", value: "₹960.00" }, { label: "Offer, 10% off", value: "−₹96.00" }, { label: "Delivery", value: "₹60.00" }], sum: { label: "The buyer pays", value: "₹924.00" } },
  Trade: { says: "Your contract prices, your orders and what you owe, in one account for your business.", title: "An example order", lines: [{ label: "12 cases at ₹1,150", value: "₹13,800.00" }, { label: "Contract, 8% off", value: "−₹1,104.00" }, { label: "GST 5%", value: "₹634.80" }], sum: { label: "Your business pays", value: "₹13,330.80" } },
  Console: { says: "Open and look after shops without seeing inside them. Each change leaves a line in the trail.", title: "An example trail", lines: [{ label: "Shop opened", value: "09:12" }, { label: "Domain proved", value: "09:15" }, { label: "Plan changed", value: "11:40" }], sum: { label: "On the trail", value: "3 lines" } },
};
/** `brand` is the name of the shop in Trade, where buyers know the shop and not Lynerrum. */
export function Gate({ kind, brand, title, children }: { kind: Kind; brand?: string; title: string; children: ReactNode }) {
  useTitle(title);
  const about = ABOUT[kind];
  return (
    <main className={g.gate}>
      <div className={g.about}>
        <p className={g.brand}>{!brand && <Mark size={30} />}<span>{brand ?? "Lynerrum"} <span className={g.kind}>{kind}</span></span></p>
        <div className={g.story}><p className={g.says}>{about.says}</p><Ledger title={about.title} lines={about.lines} sum={about.sum} /></div>
      </div>
      <div className={g.side}><div className={g.form}><h1>{title}</h1>{children}</div></div>
    </main>
  );
}
/** The same two parts inside a shop's own page, in the shop's own colours. */
export function ShopGate({ name, says, points, title, children }: { name: ReactNode; says: string; points: string[]; title: string; children: ReactNode }) {
  useTitle(title);
  return (
    <main className={cx(g.gate, g.shop)}>
      <div className={g.about}><p className={g.brand}>{name}</p><div className={g.story}><p className={g.says}>{says}</p><ul className={g.points}>{points.map((p) => <li key={p}>{p}</li>)}</ul></div></div>
      <div className={g.side}><div className={g.form}><h1>{title}</h1>{children}</div></div>
    </main>
  );
}
