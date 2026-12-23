// SPDX-License-Identifier: AGPL-3.0-only
// The first screen is work that needs action, not a wall of numbers.
import type { Today } from "@lynerrum/client";
import * as staff from "@lynerrum/client/staff";
import { Link } from "react-router";
import { useGet, useList } from "../lib/api";
import { date, moment, shortDate } from "../lib/dates";
import { legalMissing } from "../lib/legal";
import { Bars } from "../ui/chart";
import { Icon } from "../ui/icons";
import { Amount, Empty, ListTable, Load } from "../ui/kit";
import { Card, Page } from "../ui/work";
import { useStaff } from "./session";
import s from "./desk.module.css";

const JOBS: [keyof Today, one: string, many: string, to: string, need: string][] = [
  ["to_dispatch", "order to pack and send", "orders to pack and send", "/orders?state=paid", "orders:read"],
  ["returns_waiting", "return to answer", "returns to answer", "/returns?state=requested", "orders:read"],
  ["approvals_waiting", "trade account to approve", "trade accounts to approve", "/trade", "trade:read"],
  ["low_stock", "product almost sold out", "products almost sold out", "/stock?low=true", "stock:read"],
  ["reviews_waiting", "review to read", "reviews to read", "/reviews", "orders:read"],
];
export function TodayPage() {
  const today = useGet(staff.today(), { stale: 30_000 }), { can, staff: me } = useStaff(), shop = useGet(can("settings:read") ? staff.shopSettings() : null, { stale: 300_000 }).data;
  const refused = useGet(can("orders:read") ? staff.orders({ refused_refunds: true, limit: 20 }) : null, { stale: 30_000 }).data, unreturned = refused?.items.length ?? 0;
  return (
    <Page title="Today" lead={date(new Date().toISOString())}>
      <Load of={today}>{(t) => {
        const jobs = JOBS.filter(([key, , , , need]) => can(need) && Number(t[key]) > 0);
        return (
          <>
            {shop && legalMissing(shop.legal) && <p className={s.nudge}><Icon name="alert" /><span>Your shop has no legal details yet, so its settings cannot be saved. <Link to="/settings/shop#legal">Fill in the legal details</Link> first.</span></p>}
            {!me.two_factor && <p className={s.nudge}><Icon name="lock" /><span>Your sign-in has only a password. <Link to="/security">Add an authenticator app</Link> to protect the shop.</span></p>}
            {jobs.length || unreturned ? <ul className={s.jobs}>{unreturned > 0 && <li><Link to="/orders?refused=true"><b className="num">{unreturned}{refused?.next && "+"}</b><span>{unreturned === 1 ? "refused refund to send again" : "refused refunds to send again"}</span><Icon name="right" size={18} /></Link></li>}{jobs.map(([key, one, many, to]) => <li key={key}><Link to={to}><b className="num">{Number(t[key])}{key === "low_stock" && t.low_stock >= 1000 && "+"}</b><span>{Number(t[key]) === 1 ? one : many}</span><Icon name="right" size={18} /></Link></li>)}</ul> : <Card><Empty title="Nothing is waiting">New orders and returns appear here by themselves.</Empty></Card>}
            <div className={s.split}>
              {can("orders:read") && <NextOrders />}
              <Card title="Sales, last 7 days"><p><b className={s.figure}><Amount of={t.sales_today} /></b> <span className="soft">today, from {t.orders_today} {t.orders_today === 1 ? "order" : "orders"}</span></p>
                <Bars label="Sales on each of the last 7 days" height={200} data={t.sales_7_days.map((d) => ({ label: shortDate(d.date), long: date(d.date), value: d.total, note: `${d.orders} orders` }))} /></Card>
            </div>
          </>
        );
      }}</Load>
    </Page>
  );
}
function NextOrders() {
  const list = useList(staff.orders({ state: "paid", limit: 6 }));
  return <Card title="Send these first" actions={<Link to="/orders?state=paid">See all</Link>}><ListTable list={{ ...list, items: [...list.items].sort((a, b) => a.placed_at.localeCompare(b.placed_at)).slice(0, 6), more: null }} label="Oldest orders to send" id={(o) => o.id} empty={<Empty title="Every paid order is sent" />}
    columns={[{ head: "Order", cell: (o) => <Link to={`/orders/${o.id}`}>{o.number}</Link> }, { head: "Customer", cell: (o) => o.organisation?.name ?? o.shipping.name }, { head: "Placed", cell: (o) => moment(o.placed_at) }, { head: "Ships to", cell: (o) => o.shipping.city }, { head: "Total", right: true, cell: (o) => <Amount of={o.total} /> }]} /></Card>;
}
