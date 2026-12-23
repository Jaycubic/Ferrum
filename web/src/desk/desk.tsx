// SPDX-License-Identifier: AGPL-3.0-only
import * as staff from "@lynerrum/client/staff";
import { lazy, Suspense, useEffect, useState, type ComponentType } from "react";
import { Route, Routes, useNavigate } from "react-router";
import { useGet } from "../lib/api";
import { useSessionEnd, useSignOut } from "../lib/session";
import { isStatus } from "../lib/problem";
import type { IconName } from "../ui/icons";
import { Bones, ButtonLink, Empty, Failure, useDebounced, useToast } from "../ui/kit";
import { Page, Palette, Workspace, type Hit, type Place } from "../ui/work";
import { GoogleSignInReturn, Invite, Session, SignIn, useStaff } from "./session";
import { TodayPage } from "./today";

type Module = Record<string, ComponentType>;
const from = (load: () => Promise<unknown>, name: string) => lazy(() => load().then((m) => { const part = (m as Module)[name]; if (!part) throw new Error(name); return { default: part }; }));
const orders = () => import("./orders"), products = () => import("./products"), stock = () => import("./stock"), prices = () => import("./prices"), people = () => import("./people"), trade = () => import("./trade"), reports = () => import("./reports"), settings = () => import("./settings"), shop = () => import("./shop"), delivery = () => import("./delivery"), payments = () => import("./payments"), data = () => import("./data"), google = () => import("./google");

/** One table for the routes, the side list, the palette and what a person may open. */
interface Screen { path: string; need?: string; page: ComponentType; nav?: [label: string, icon: IconName, group?: string] }
const SCREENS: Screen[] = [
  { path: "/orders", need: "orders:read", page: from(orders, "Orders"), nav: ["Orders", "orders"] },
  { path: "/orders/:id", need: "orders:read", page: from(orders, "OrderDetail") },
  { path: "/orders/:id/invoice", need: "orders:read", page: from(orders, "OrderInvoice") },
  { path: "/orders/:id/credit-notes", need: "orders:read", page: from(orders, "OrderCreditNotes") },
  { path: "/returns", need: "orders:read", page: from(orders, "Returns"), nav: ["Returns", "returns"] },
  { path: "/reviews", need: "orders:read", page: from(people, "Reviews"), nav: ["Reviews", "star"] },
  { path: "/products", need: "catalog:read", page: from(products, "Products"), nav: ["Products", "box", "Shop"] },
  { path: "/products/import", need: "catalog:write", page: from(products, "ImportProducts") },
  { path: "/products/:id", need: "catalog:read", page: from(products, "ProductEditor") },
  { path: "/categories", need: "catalog:read", page: from(products, "Categories"), nav: ["Categories", "shelf", "Shop"] },
  { path: "/stock", need: "stock:read", page: from(stock, "Stock"), nav: ["Stock", "server", "Shop"] },
  { path: "/places", need: "stock:read", page: from(stock, "Places") },
  { path: "/prices", need: "prices:read", page: from(prices, "PriceLists"), nav: ["Prices", "tag", "Shop"] },
  { path: "/prices/:id", need: "prices:read", page: from(prices, "PriceListPage") },
  { path: "/offers", need: "prices:read", page: from(prices, "Offers"), nav: ["Offers", "bell", "Shop"] },
  { path: "/customers", need: "customers:read", page: from(people, "Customers"), nav: ["Customers", "people", "People"] },
  { path: "/customers/:id", need: "customers:read", page: from(people, "CustomerPage") },
  { path: "/trade", need: "trade:read", page: from(trade, "Organisations"), nav: ["Trade accounts", "trade", "People"] },
  { path: "/trade/:id", need: "trade:read", page: from(trade, "OrganisationPage") },
  { path: "/reports/sales", need: "reports:read", page: from(reports, "Sales"), nav: ["Sales", "chart", "Reports"] },
  { path: "/reports/gst", need: "reports:read", page: from(reports, "Gst"), nav: ["GST", "orders", "Reports"] },
  { path: "/compliance", need: "reports:read", page: from(reports, "Compliance"), nav: ["Compliance", "shield", "Reports"] },
  { path: "/journal", need: "reports:read", page: from(reports, "Journal"), nav: ["Journal", "journal", "Reports"] },
  { path: "/settings/shop", need: "settings:read", page: from(shop, "ShopSettingsPage"), nav: ["Shop and theme", "gear", "Settings"] },
  { path: "/settings/delivery", need: "settings:read", page: from(delivery, "Delivery"), nav: ["Delivery", "truck", "Settings"] },
  { path: "/settings/payments", need: "settings:read", page: from(payments, "Payments"), nav: ["Payments", "card", "Settings"] },
  { path: "/settings/staff", need: "staff:manage", page: from(settings, "Team"), nav: ["Staff", "person", "Settings"] },
  { path: "/settings/google", need: "settings:read", page: from(google, "GoogleSettings"), nav: ["Google sign-in", "key", "Settings"] },
  { path: "/settings/keys", need: "settings:read", page: from(settings, "Keys"), nav: ["API keys", "bolt", "Settings"] },
  { path: "/settings/webhooks", need: "webhooks:manage", page: from(settings, "Webhooks"), nav: ["Webhooks", "link", "Settings"] },
  { path: "/settings/extensions", need: "extensions:manage", page: from(settings, "Extensions"), nav: ["Extensions", "plug", "Settings"] },
  { path: "/settings/embedding", need: "settings:read", page: from(settings, "Embedding"), nav: ["Embedding", "external", "Settings"] },
  { path: "/settings/data", need: "staff:manage", page: from(data, "ShopData"), nav: ["Take your data", "download", "Settings"] },
  { path: "/security", page: from(settings, "Security"), nav: ["Your sign-in", "lock", "Settings"] },
];

export function Desk() {
  const session = useGet(staff.session(), { stale: 60_000 });
  // Any read that says "signed out" brings back the sign-in form, at the same address.
  useSessionEnd(staff.session);
  return (
    <Routes>
      <Route path="/invite/:token" element={<Invite />} />
      <Route path="/sign-in/google" element={<GoogleSignInReturn />} />
      <Route path="*" element={session.data ? <Session value={session.data}><Inside /></Session> : session.isPending ? <Bones rows={8} /> : isStatus(session.error, 401) ? <SignIn /> : <Failure error={session.error} retry={() => void session.refetch()} />} />
    </Routes>
  );
}
function Inside() {
  const me = useStaff(), go = useNavigate(), say = useToast(), [finding, setFinding] = useState(false);
  const today = useGet(me.can("reports:read") ? staff.today() : null, { stale: 30_000, every: 60_000 }).data;
  const out = useSignOut(staff.signOut, staff.session, () => { void go("/"); say("You are signed out."); });
  useEffect(() => {
    const keys = (e: KeyboardEvent) => { if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") { e.preventDefault(); setFinding((f) => !f); } };
    window.addEventListener("keydown", keys); return () => window.removeEventListener("keydown", keys);
  }, []);
  const counts: Record<string, number | undefined> = { "/orders": today?.to_dispatch, "/returns": today?.returns_waiting, "/reviews": today?.reviews_waiting, "/trade": today?.approvals_waiting, "/stock": today?.low_stock };
  const allowed = SCREENS.filter((x) => me.can(x.need));
  const places: Place[] = [...(me.can("reports:read") ? [{ to: "/", label: "Today", icon: "today" as const }] : []), ...allowed.flatMap((x) => x.nav ? [{ to: x.path, label: x.nav[0], icon: x.nav[1], ...(x.nav[2] ? { group: x.nav[2] } : {}), count: counts[x.path] }] : [])];
  return (
    <Workspace name={me.shop.name} kind="Desk" places={places} who={{ name: me.staff.name || me.staff.email, email: me.staff.email, security: "/security" }} out={out} find={{ open: () => setFinding(true), label: "Find a screen, an order or a product" }} help={<Help />}>
      <Suspense fallback={<Bones rows={8} />}>
        <Routes>
          <Route index element={me.can("reports:read") ? <TodayPage /> : <Start places={places} />} />
          {SCREENS.map((x) => <Route key={x.path} path={x.path} element={me.can(x.need) ? <x.page /> : <Page title="Closed"><Empty title="This screen is closed to you" action={<ButtonLink to="/">Go to the start</ButtonLink>}>It needs the permission “{x.need}”. The shop owner can give it to you under Staff.</Empty></Page>} />)}
          <Route path="*" element={<Empty title="There is no screen here" action={<ButtonLink to="/">Go to the start</ButtonLink>}>Press Ctrl+K to find what you need.</Empty>} />
        </Routes>
      </Suspense>
      <Finder open={finding} onClose={() => setFinding(false)} places={places} />
    </Workspace>
  );
}
const Help = () => <><h2>How things work here</h2><p>A line with a solid edge on its left is a proof. Open it to see how a price, a total or a count came to be.</p><ul><li><span>Find anything</span><kbd>Ctrl K</kbd></li><li><span>Close what is open</span><kbd>Esc</kbd></li></ul><p className="small soft">Need a screen that is missing? The person who manages staff in your shop can open it to you.</p></>;
const Start = ({ places }: { places: Place[] }) => <Page title="Welcome"><Empty title="Choose where to start" action={places[0] && <ButtonLink look="primary" to={places[0].to}>Go to {places[0].label.toLowerCase()}</ButtonLink>}>Your screens are in the menu.</Empty></Page>;

function Finder({ open, onClose, places }: { open: boolean; onClose: () => void; places: Place[] }) {
  const go = useNavigate(), { can } = useStaff();
  const useSearch = (text: string): { hits: Hit[]; busy: boolean } => {
    const slow = useDebounced(text, 160), ask = slow.length > 1;
    const o = useGet(ask && can("orders:read") ? staff.orders({ q: slow, limit: 5 }) : null), p = useGet(ask && can("catalog:read") ? staff.products({ q: slow, limit: 5 }) : null);
    const open = (to: string) => () => void go(to), lower = text.toLowerCase();
    const extra: Hit[] = can("catalog:write") ? [{ key: "new", label: "Add a product", note: "Action", icon: "plus", go: open("/products/new") }, { key: "import", label: "Import products from a file", note: "Action", icon: "upload", go: open("/products/import") }] : [];
    const screens: Hit[] = places.map((x) => ({ key: x.to, label: x.label, note: "Screen", icon: x.icon, go: open(x.to) }));
    return { busy: o.isFetching || p.isFetching, hits: [...[...screens, ...extra].filter((h) => h.label.toLowerCase().includes(lower)), ...(ask ? o.data?.items ?? [] : []).map((x): Hit => ({ key: x.id, label: `${x.number}, ${x.organisation?.name ?? x.shipping.name}`, note: "Order", icon: "orders", go: open(`/orders/${x.id}`) })), ...(ask ? p.data?.items ?? [] : []).map((x): Hit => ({ key: x.id, label: x.title, note: "Product", icon: "box", go: open(`/products/${x.id}`) }))] };
  };
  return <Palette open={open} onClose={onClose} search={useSearch} />;
}
