// SPDX-License-Identifier: AGPL-3.0-only
// Pages Indian rules ask of every shop, written from what the shop filled in.
import { NavLink, useParams } from "react-router";
import type { ReactNode } from "react";
import { cx, KeyValues, ui, useTitle } from "../ui/kit";
import { useShop } from "./context";
import { Lost } from "./lost";
import s from "./store.module.css";

export default function Legal() {
  const { page = "" } = useParams(), { legal: l, name } = useShop();
  const mail = <a href={`mailto:${l.support_email}`}>{l.support_email}</a>, phone = <a href={`tel:${l.support_phone.replace(/\s/g, "")}`}>{l.support_phone}</a>;
  const pages: Record<string, [string, ReactNode]> = {
    seller: ["Who sells here", <><p>{name} is run by {l.business_name}. Every order here is a contract with that business.</p><KeyValues rows={[["Business", l.business_name], ["Address", l.address], ["GSTIN", l.gstin], ["Email", mail], ["Phone", phone], ["Complaints", l.grievance_officer]]} /></>],
    delivery: ["Delivery", <><p>The product page shows the cost and the arrival dates for your pincode before you order. The dates come from the courier.</p><p>You get an email with a tracking number when a parcel leaves. A large order may arrive in more than one parcel, at no extra cost.</p></>],
    returns: ["Cancel or return", <><h2>Cancel</h2><p>You can cancel from the order page until the parcel leaves. The full amount goes back to the way you paid.</p><h2>Return</h2><p>After delivery, open your order and choose “Return something”. Say what is wrong and how many you send back. We answer by email with the pickup day.</p><h2>Refund</h2><p>We refund after we receive the product. Banks take up to 7 days to show it. If the product was damaged or wrong, you pay nothing for the return.</p></>],
    privacy: ["Your data", <><p>We use your name, phone and address to deliver your order, and your email to send the receipt. Offers come only if you ask for them, and you can stop them in your account.</p><p>Payments run at the payment company. This shop never sees your card number or UPI PIN.</p><p>In your account you can download everything we hold about you, correct it, or erase it. Invoices are kept as long as tax law asks.</p><p>This shop sets one cookie to keep your cart and sign-in. It does not follow you to other sites.</p><p>Questions about your data go to {mail}.</p></>],
    complaints: ["Complaints", <><p>Write to us first: {mail} or {phone}. Give your order number and say what would put it right.</p><p>If the answer does not help, write to the grievance officer. The law asks them to confirm within 48 hours and to answer within one month.</p><KeyValues rows={[["Grievance officer", l.grievance_officer], ["Address", l.address]]} /><p>You can also call the National Consumer Helpline on <a href="tel:1915">1915</a>.</p></>],
  };
  const now = pages[page];
  useTitle(now?.[0] ?? "Page not found");
  if (!now) return <Lost />;
  return (
    <main className={cx(s.wrap, s.legal)}>
      <nav aria-label="About the shop"><ul>{Object.entries(pages).map(([path, [title]]) => <li key={path}><NavLink to={`/legal/${path}`}>{title}</NavLink></li>)}</ul></nav>
      <article className={ui.stack}><h1>{now[0]}</h1>{now[1]}</article>
    </main>
  );
}
