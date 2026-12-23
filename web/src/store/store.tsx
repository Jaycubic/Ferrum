// SPDX-License-Identifier: AGPL-3.0-only
import * as shop from "@lynerrum/client/shop";
import { lazy, Suspense, useEffect } from "react";
import { Route, Routes } from "react-router";
import { useGet } from "../lib/api";
import { applyTheme } from "../lib/theme";
import { Bones, Load } from "../ui/kit";
import { ShopContext } from "./context";
import { FullLoad } from "./elsewhere";
import { Home } from "./home";
import { Listing } from "./listing";
import { Lost } from "./lost";
// Not lazy: most shoppers land on a product, and it must not wait for a second script.
import ProductPage from "./product";
import { Shell } from "./shell";
import s from "./store.module.css";

const CartPage = lazy(() => import("./cart"));
const Checkout = lazy(() => import("./checkout"));
const TestPayment = lazy(() => import("./orders").then((m) => ({ default: m.TestPayment })));
const OrderPage = lazy(() => import("./orders").then((m) => ({ default: m.OrderPage })));
const Track = lazy(() => import("./orders").then((m) => ({ default: m.Track })));
const CreditNotesPage = lazy(() => import("./orders").then((m) => ({ default: m.CreditNotesPage })));
const InvoicePage = lazy(() => import("./orders").then((m) => ({ default: m.InvoicePage })));
const SignIn = lazy(() => import("./account").then((m) => ({ default: m.SignIn })));
const GoogleSignInReturn = lazy(() => import("./account").then((m) => ({ default: m.GoogleSignInReturn })));
const Account = lazy(() => import("./account"));
const Legal = lazy(() => import("./legal"));

export function Store() {
  const info = useGet(shop.info(), { stale: 300_000 });
  useEffect(() => { if (info.data) applyTheme(info.data); }, [info.data]);
  return (
    <Load of={info} bones={<div className={s.wrap}><Bones rows={10} /></div>}>{(data) => (
      <ShopContext value={data}>
        <Shell>
          <Suspense fallback={<div className={s.wrap}><Bones rows={8} /></div>}>
            <FullLoad><Routes>
              <Route index element={<Home />} />
              <Route path="search" element={<Listing />} />
              <Route path="c/:slug" element={<Listing />} />
              <Route path="p/:slug" element={<ProductPage />} />
              <Route path="cart" element={<CartPage />} />
              <Route path="checkout" element={<Checkout />} />
              <Route path="pay/test/:id" element={<TestPayment />} />
              <Route path="track" element={<Track />} />
              <Route path="orders/:number" element={<OrderPage />} />
              <Route path="orders/:number/invoice" element={<InvoicePage />} />
              <Route path="orders/:number/credit-notes" element={<CreditNotesPage />} />
              <Route path="sign-in" element={<SignIn />} />
              <Route path="sign-in/google" element={<GoogleSignInReturn />} />
              <Route path="account/:section?" element={<Account />} />
              <Route path="legal/:page" element={<Legal />} />
              <Route path="*" element={<Lost />} />
            </Routes></FullLoad>
          </Suspense>
        </Shell>
      </ShopContext>
    )}</Load>
  );
}
