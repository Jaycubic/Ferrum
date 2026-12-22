// SPDX-License-Identifier: Apache-2.0
// <lynerrum-product>, <lynerrum-price> and <lynerrum-cart>. Each takes `shop` and `token`.
import * as shop from "../../clients/ts/src/shop.ts";
import type { Cart, CartLine, ShopProduct, ShopVariant } from "../../clients/ts/src/contract.ts";
import { LynerrumElement, h, money, say, tell, web } from "./base.ts";

const priceLines = (v: ShopVariant): Node[] => [
  h("p", { class: "price" }, money(v.price)),
  ...(v.lowest_30_days && v.lowest_30_days.amount > v.price.amount ? [h("p", { class: "soft" }, `Lowest price of the 30 days before: ${money(v.lowest_30_days)}`)] : []),
];
const chosen = (p: ShopProduct, id: string | null) => p.variants.find((v) => v.id === id || v.sku === id) ?? p.variants.find((v) => v.active && v.stock.available > 0) ?? p.variants[0];

abstract class OfProduct extends LynerrumElement { protected override get ready(): boolean { return this.hasAttribute("slug"); } }

class LynerrumPrice extends OfProduct {
  protected async view(signal: AbortSignal): Promise<Node[]> {
    const p = await this.api.send(shop.product(this.getAttribute("slug") ?? ""), { signal }), v = chosen(p, this.getAttribute("variant"));
    return v ? priceLines(v) : [h("p", { class: "soft" }, "Not for sale now")];
  }
}

class LynerrumProduct extends OfProduct {
  protected async view(signal: AbortSignal): Promise<Node[]> {
    const p = await this.api.send(shop.product(this.getAttribute("slug") ?? ""), { signal });
    let now = chosen(p, this.getAttribute("variant"));
    const side = h("div", { class: "in" }), said = h("p", { class: "soft", role: "status" });
    const draw = () => {
      if (!now) { side.replaceChildren(h("h2", {}, p.title), h("p", { class: "soft" }, "Not for sale now")); return; }
      const v = now, pack = Math.max(1, v.pack_size), left = Math.floor(v.stock.available / pack) * pack;
      const pick = p.variants.length > 1 && h("label", {}, "Choose", h("select", { onchange: (e: Event) => { now = p.variants.find((x) => x.id === (e.target as HTMLSelectElement).value); said.textContent = ""; draw(); side.querySelector("select")?.focus(); } }, ...p.variants.filter((x) => x.active).map((x) => h("option", { value: x.id, selected: x.id === v.id }, x.title))));
      const count = h("input", { type: "number", inputmode: "numeric", min: pack, step: pack, max: left, value: Math.min(pack, left), disabled: left < 1 });
      const add = h("button", { type: "submit", disabled: left < 1 }, left < 1 ? "Sold out" : "Add to cart");
      const form = h("form", { class: "buy", novalidate: true, onsubmit: (e: Event) => { e.preventDefault(); void put(); } }, h("label", {}, "Quantity", count), add);
      const put = async () => {
        const wanted = Math.min(left, Math.max(pack, Math.ceil((Number(count.value) || pack) / pack) * pack));
        count.value = String(wanted); add.disabled = true; said.className = "soft";
        try {
          // The route sets a quantity, so the one already in the cart is added first.
          const cart = await this.api.send(shop.cart()), had = cart.lines.find((l) => l.variant_id === v.id)?.quantity ?? 0;
          await this.api.send(shop.setLine(v.id, Math.min(left, had + wanted)));
          said.textContent = had + wanted > left ? `All ${left} are in your cart.` : `${wanted} added to your cart.`;
          tell();
          this.dispatchEvent(new CustomEvent("lynerrum-added", { detail: { variant_id: v.id, sku: v.sku, quantity: wanted }, bubbles: true, composed: true }));
        } catch (error) { said.className = "bad"; said.textContent = say(error); }
        add.disabled = false;
      };
      const link = web(`/p/${encodeURIComponent(p.slug)}`, this.shop || location.href);
      side.replaceChildren(...[h("h2", {}, p.title), ...priceLines(v), pick, h("p", { class: "soft" }, left < 1 ? "Sold out" : left < 8 ? `Only ${left} in stock` : "In stock", pack > 1 ? `, sold in packs of ${pack}` : ""), form, said, link && h("a", { href: link, target: "_blank", rel: "noopener" }, "See all details", h("span", { class: "sr" }, " in a new tab"))].filter((x): x is HTMLElement => Boolean(x)));
    };
    draw();
    return [h("article", { class: "box" }, h("div", { class: "product" }, this.image(p.media[0]), side))];
  }
}

class LynerrumCart extends LynerrumElement {
  protected override readonly hears = true;
  protected async view(signal: AbortSignal): Promise<Node[]> { return this.#draw(await this.api.send(shop.cart(), { signal })); }
  #draw(cart: Cart): Node[] {
    if (!cart.lines.length) return [h("section", { class: "box in", "aria-label": "Cart" }, h("h2", {}, "Your cart is empty"), h("p", { class: "soft" }, "Add a product and it appears here."))];
    const said = h("p", { class: "bad", role: "alert" });
    const set = async (line: CartLine, quantity: number) => {
      try { this.root.replaceChildren(...this.#draw(await this.api.send(shop.setLine(line.variant_id, quantity)))); this.root.querySelector<HTMLElement>("input,h2")?.focus(); }
      catch (error) { said.textContent = say(error); }
    };
    const link = web("/cart", this.shop || location.href);
    return [h("section", { class: "box in", "aria-label": "Cart" }, h("h2", {}, `Cart, ${cart.lines.length} ${cart.lines.length === 1 ? "product" : "products"}`),
      h("ul", {}, ...cart.lines.map((line) => {
        const priced = cart.quote?.lines.find((q) => q.variant_id === line.variant_id), pack = Math.max(1, line.pack_size);
        const count = h("input", { type: "number", min: 0, step: pack, max: line.available, value: line.quantity, "aria-label": `Quantity of ${line.title}`, onchange: () => { const n = Number(count.value); void set(line, n > 0 ? Math.min(line.available, Math.ceil(n / pack) * pack) : 0); } });
        return h("li", {}, this.image(line.image), h("div", {}, h("p", {}, line.title), h("p", { class: "soft" }, line.variant_title), h("button", { type: "button", class: "quiet", "aria-label": `Remove ${line.title}`, onclick: () => void set(line, 0) }, "Remove")), h("div", {}, count, priced && h("p", {}, money(priced.total))));
      })),
      ...cart.problems.map((p) => h("p", { class: "bad" }, p.detail)), said,
      h("div", { class: "row" }, cart.quote && h("p", { class: "total" }, money(cart.quote.total)), cart.quote && !cart.pincode && h("p", { class: "soft" }, "before delivery"), link && h("a", { class: "go", href: link }, "Check out")))];
  }
}

const parts: [string, CustomElementConstructor][] = [["lynerrum-price", LynerrumPrice], ["lynerrum-product", LynerrumProduct], ["lynerrum-cart", LynerrumCart]];
// Two copies of this file on one page must not stop the page.
for (const [name, part] of parts) if (!customElements.get(name)) customElements.define(name, part);
