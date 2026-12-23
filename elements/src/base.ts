// SPDX-License-Identifier: Apache-2.0
import { Lynerrum, ProblemError } from "../../clients/ts/src/client.ts";
import type { Media, Money } from "../../clients/ts/src/contract.ts";
import { sheet } from "./style.ts";

type Child = Node | string | null | false | undefined;
/** Builds elements by hand: text stays text, so a product name can never become markup. */
export function h<K extends keyof HTMLElementTagNameMap>(tag: K, props: Partial<Record<string, unknown>> = {}, ...children: Child[]): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  for (const [name, value] of Object.entries(props)) {
    if (value === undefined || value === null || value === false) continue;
    if (name.startsWith("on") && typeof value === "function") el.addEventListener(name.slice(2), value as EventListener);
    else el.setAttribute(name, value === true ? "" : String(value));
  }
  el.append(...children.filter((c): c is Node | string => c !== null && c !== undefined && c !== false));
  return el;
}

const grouped = new Intl.NumberFormat("en-IN", { maximumFractionDigits: 0 });
export function money({ amount, currency }: Money): string {
  const parts = new Intl.NumberFormat("en-IN", { style: "currency", currency, currencyDisplay: "narrowSymbol" });
  const places = parts.resolvedOptions().maximumFractionDigits ?? 2, unit = 10 ** places, size = Math.abs(amount), rest = size % unit;
  const symbol = parts.formatToParts(0).find((p) => p.type === "currency")?.value ?? currency;
  return `${amount < 0 ? "\u2212" : ""}${symbol}${grouped.format((size - rest) / unit)}${rest ? `.${String(rest).padStart(places, "0")}` : ""}`;
}

const CHANGED = "lynerrum-cart-changed";
/** The parts of a page tell each other that the cart changed. */
export const tell = (): void => { window.dispatchEvent(new CustomEvent(CHANGED)); };

/** Only http and https reach a link or a picture. */
export function web(url: string, base: string): string | null {
  try { const to = new URL(url, base); return to.protocol === "https:" || to.protocol === "http:" ? to.href : null; } catch { return null; }
}

export abstract class LynerrumElement extends HTMLElement {
  static observedAttributes = ["shop", "token", "slug", "variant"];
  protected readonly root = this.attachShadow({ mode: "open" });
  protected readonly hears: boolean = false;
  #run: AbortController | null = null;
  #queued = false;
  readonly #again = () => { if (this.hears) this.refresh(); };

  constructor() { super(); this.root.adoptedStyleSheets = [sheet()]; }
  connectedCallback(): void { window.addEventListener(CHANGED, this.#again); this.refresh(); }
  disconnectedCallback(): void { window.removeEventListener(CHANGED, this.#again); this.#run?.abort(); }
  attributeChangedCallback(_name: string, before: string | null, after: string | null): void { if (this.isConnected && before !== after) this.refresh(); }

  protected get shop(): string { return (this.getAttribute("shop") ?? "").replace(/\/+$/, ""); }
  protected get ready(): boolean { return true; }
  protected get api(): Lynerrum { return new Lynerrum({ baseUrl: this.shop, embedToken: this.getAttribute("token") ?? undefined }); }
  protected image(media: Media | null | undefined): HTMLElement {
    const src = media && web(media.url, this.shop || location.href);
    return src ? h("img", { class: "pic", src, alt: media.alt, width: media.width, height: media.height, loading: "lazy" }) : h("span", { class: "pic" });
  }
  /** Several attributes often change together; they cause one read. */
  refresh(): void {
    if (this.#queued) return;
    this.#queued = true;
    queueMicrotask(() => { this.#queued = false; if (this.isConnected) void this.#load(); });
  }
  async #load(): Promise<void> {
    this.#run?.abort();
    const run = this.#run = new AbortController();
    if (!this.root.childElementCount) this.root.replaceChildren(h("div", { class: "box wait", role: "status" }, h("span", { class: "sr" }, "Loading")));
    // A page may set the attributes a moment later.
    if (!this.ready) return;
    try {
      const view = await this.view(run.signal);
      if (!run.signal.aborted) this.root.replaceChildren(...view);
    } catch (error) {
      if (run.signal.aborted) return;
      this.root.replaceChildren(h("div", { class: "box in" }, h("p", { role: "alert" }, say(error)), h("button", { type: "button", onclick: () => this.refresh() }, "Try again")));
      this.dispatchEvent(new CustomEvent("lynerrum-error", { detail: error, bubbles: true, composed: true }));
    }
  }
  protected abstract view(signal: AbortSignal): Promise<Node[]>;
}
export function say(error: unknown): string {
  if (error instanceof ProblemError) {
    if (error.status === 401 || error.status === 403) return "This page may not show the shop. Its access has ended.";
    if (error.status === 404) return "This product is no longer sold.";
    return error.problem.detail;
  }
  return "The shop does not answer. Check your connection.";
}
