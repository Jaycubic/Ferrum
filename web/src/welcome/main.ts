// SPDX-License-Identifier: AGPL-3.0-only
// The page is complete without this. It adds the sample order, the sample journal, copying,
// the colour mode, and closing of the two menus.
import { chooseMode, chosenMode, watchMode, type Mode } from "../lib/theme";
import { fingerprint } from "./fingerprint";

const all = <T extends Element>(what: string) => [...document.querySelectorAll<T>(what)];
const one = <T extends Element>(what: string) => document.querySelector<T>(what);
const put = (name: string, text: string) => { for (const e of all(`[data-out="${name}"]`)) e.textContent = text; };

// Colour mode: the same three steps as in the workspaces.
const NEXT: Record<Mode, [Mode, string, string]> = {
  auto: ["light", "screen", "Colours follow your device. Switch to light"],
  light: ["dark", "sun", "Light colours. Switch to dark"],
  dark: ["auto", "moon", "Dark colours. Follow your device"],
};
const button = one<HTMLButtonElement>("[data-mode-button]");
const tellMode = () => {
  const [, icon, label] = NEXT[chosenMode() ?? "auto"], name = button?.querySelector(".sr");
  button?.querySelector("use")?.setAttribute("href", `#i-${icon}`);
  if (name) name.textContent = label;
};
watchMode(); tellMode();
button?.addEventListener("click", () => { chooseMode(NEXT[chosenMode() ?? "auto"][0]); tellMode(); });

// Menus close on Escape, on a click elsewhere and after a choice.
const drops = all<HTMLDetailsElement>("[data-drop]");
document.addEventListener("click", (e) => {
  for (const d of drops) if (d.open && (!d.contains(e.target as Node) || (e.target as Element).closest("a"))) d.open = false;
});
document.addEventListener("keydown", (e) => {
  if (e.key !== "Escape") return;
  for (const d of drops) if (d.open) { const inside = d.contains(document.activeElement); d.open = false; if (inside) d.querySelector("summary")?.focus(); }
});
for (const d of drops) d.addEventListener("focusout", (e) => { if (e.relatedTarget && !d.contains(e.relatedTarget as Node)) d.open = false; });

// The sample order. Whole paise, as in Lynerrum itself.
const rupees = (paise: number) => (paise < 0 ? "−" : "") + new Intl.NumberFormat("en-IN", { style: "currency", currency: "INR" }).format(Math.abs(paise) / 100);
const form = one<HTMLFormElement>("form[data-controls]");
let count = 1;
function reckon(say: boolean): void {
  if (!form) return;
  const ticked = new FormData(form), offer = ticked.has("offer") ? count * -150_00 : 0, delivery = ticked.has("delivery") ? 60_00 : 0;
  const goods = count * 1499_00, total = goods + offer + delivery;
  put("count", String(count)); put("goods", rupees(goods)); put("offer", rupees(offer)); put("delivery", rupees(delivery));
  put("total", rupees(total)); put("gst", rupees(Math.round((total * 18) / 118)));
  for (const e of all<HTMLElement>("[data-row]")) e.hidden = !ticked.has(e.dataset["row"] ?? "");
  const shown = one("[data-qty]"), said = one("[data-said]");
  if (shown) shown.textContent = String(count);
  for (const b of all<HTMLButtonElement>("[data-step]")) b.disabled = b.dataset["step"] === "1" ? count >= 9 : count <= 1;
  if (say && said) said.textContent = `You pay ${rupees(total)}`;
}
for (const b of all<HTMLButtonElement>("[data-step]")) b.addEventListener("click", () => {
  count = Math.min(9, Math.max(1, count + Number(b.dataset["step"]))); reckon(true);
  // A disabled button drops the focus, so the other one takes it.
  if (b.disabled) all<HTMLButtonElement>("[data-step]").find((x) => x !== b)?.focus();
});
form?.addEventListener("change", () => reckon(true));
form?.addEventListener("submit", (e) => e.preventDefault());
form?.reset(); reckon(false);

// The sample journal. Its fingerprints are worked out here, so the break is a real one.
const rows = all<HTMLLIElement>("[data-seals] li"), verdict = one("[data-verdict]"), tamper = one<HTMLButtonElement>("[data-tamper]");
const first = "LK-20418 placed, ₹1,409", altered = "LK-20418 placed, ₹409";
function check(): void {
  let last = "0".repeat(64), broken = 0;
  for (const row of rows) {
    const seal = row.querySelector("code")?.textContent ?? "";
    last = fingerprint(`${last}|${row.querySelector(".entry")?.textContent ?? ""}`);
    const ok = last.startsWith(seal);
    row.classList.toggle("off", !ok);
    if (!ok) broken += 1;
  }
  verdict?.classList.toggle("bad", broken > 0);
  verdict?.querySelector("use")?.setAttribute("href", broken ? "#i-close" : "#i-check");
  const words = verdict?.querySelector("span");
  if (words) words.textContent = broken ? `The entry was altered: ${broken} of ${rows.length} seals no longer match.` : `All ${rows.length} sample entries match.`;
}
tamper?.addEventListener("click", () => {
  const on = tamper.getAttribute("aria-pressed") !== "true", entry = rows[0]?.querySelector(".entry");
  tamper.setAttribute("aria-pressed", String(on));
  tamper.textContent = on ? "Put the first entry back" : "Alter the first entry";
  if (entry) entry.textContent = on ? altered : first;
  check();
});

// Copying needs a secure address, so the button goes where the browser refuses it.
const copy = one<HTMLButtonElement>("[data-copy]"), sample = one("[data-code]"), word = copy?.querySelector("span");
if (copy && !("clipboard" in navigator)) copy.hidden = true;
copy?.addEventListener("click", () => {
  void navigator.clipboard.writeText(sample?.textContent ?? "").then(() => "Copied", () => "Select the text to copy it").then((said) => {
    if (!word) return;
    word.textContent = said; window.setTimeout(() => { word.textContent = "Copy"; }, 2500);
  });
});
