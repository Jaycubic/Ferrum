// SPDX-License-Identifier: Apache-2.0
// A real page writes the token on the server. The mock shop accepts any token.
const slug = new URLSearchParams(location.search).get("slug");
const found = slug ? { items: [{ slug }] } : await (await fetch("/shop/products?q=tawa")).json();
for (const el of document.querySelectorAll("lynerrum-product, lynerrum-price, lynerrum-cart")) {
  el.setAttribute("shop", location.origin);
  el.setAttribute("token", "demo");
  if (found.items[0]) el.setAttribute("slug", found.items[0].slug);
}
