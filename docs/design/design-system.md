# Design system

Tokens: [`design/tokens.css`](../../design/tokens.css). Working preview: [`design/preview/index.html`](../../design/preview/index.html). Contrast test: `node design/check-contrast.mjs`.

## Principle: the brand changes, the behaviour does not

A tenant should look like itself. A person who has used one Lynerrum shop should still know how the next one works.

| A tenant may change | Lynerrum keeps |
|---|---|
| Accent colour, font, corner radius, logo, light or dark mode, density | Layout order of price, total, delivery date and stock |
| Page sections, images and copy | The **proof line** and what it must contain |
| Which modules appear | Meaning of danger, notice and success colours |
| | Focus outline, target sizes, contrast floor |
| | Labels for sponsored items and "was" prices |

## Identity

The visual world is called **Proof of trade**: a well-kept ledger, in which every figure can show where it comes from.

- **Colour.** Prussian ink for the ground of the brand: the side navigation and one half of each sign-in page. Work happens on white over a cool near-white. **Marigold is the signal**, and it is rare: the mark, the place you are in the side navigation, and the sum in a ledger. It never means a warning; ochre does. A tenant's Store shows neither Prussian ink nor marigold, only the tenant's accent.
- **Mark.** An L whose foot is the rule under a sum. [`web/public/lynerrum.svg`](../../web/public/lynerrum.svg), and `Mark` in `web/src/ui/mark.tsx`.
- **Motif.** Fine ruled lines, and a double rule under a total. The double rule means "this is the sum" and is used for nothing else.
- **Type.** [Anek](https://github.com/EkType/Anek), by the Indian foundry Ek Type, under the Open Font License. One family covers Latin, Devanagari and eight more Indian scripts, so regional languages are not a fallback. Its width axis is the voice: wide and heavy for names and headings, narrow for prices, without a second font. Amounts use tabular figures. The web interface serves the font files itself; only the preview loads them from Google Fonts.
- **Signature: the proof line.** A solid rule on the left, a plain question as its title ("Why this price"), and the evidence inside. It appears only where a claim can be proven, never as decoration.

- **Shape.** 10 px on controls, 14 px on cards, a thin cool border and a soft shadow in two layers. A tenant may change the radius. A card never sits inside a card.
- **Motion.** 120 to 200 ms, only to show where something came from or that work goes on. With reduced motion, nothing moves.

## Tokens

Three layers. Components may use only the second.

1. **Source values**: hex values, set in one file.
2. **Roles**: `--ly-bg`, `--ly-surface`, `--ly-ink`, `--ly-accent`, `--ly-danger` and so on.
3. **Tenant theme**: a small typed record that sets some roles.

```json
{ "accent": "#7a3414", "font": "anek", "radius": 14, "mode": "auto", "density": "comfortable" }
```

The server validates the theme, derives the hover, soft and dark accents, and **rejects or adjusts any colour that fails contrast**. Tenants never supply raw CSS: it can hide a price, fake a label or leak data. Stripe's Appearance API takes the same allowlist approach.

Contrast floor: 4.5:1 for text, 3:1 for control borders and focus. The test covers three themes in two modes, and the brand and signal roles: 270 pairs.

## Workspaces

| | Store | Desk and Trade |
|---|---|---|
| Density | Roomy, 44 px controls | Compact, 40 px controls |
| First screen | Products, in tiles of one size. What the owner wrote around them follows | Work that needs action |
| Navigation | Search first, then categories | Side list in groups with counts; a drawer on a phone. Top bar with search, help and your account |
| Main pattern | Buy panel | Table with inline editing |
| Page width | 1440 px maximum | Full width |

## Core components

Every component ships with these states: default, hover, focus, disabled, loading, empty, error. It works by keyboard and at 200% zoom.

| Component | Rule |
|---|---|
| **Proof line** | `<details>`. Title is a question or a sealed fact. Rows are label and amount. No proof, no component |
| **Price** | Amount first. "Lowest price in the past 30 days" comes from the server and is never typed by staff |
| **Stock** | "52 available" plus the time it was counted. The number is always the live count of what can be bought now |
| **Delivery** | A date and its source. Never "fast" |
| **Quantity** | Buttons and typing. Snaps to pack size and says so |
| **Button** | One primary per region. Label says what happens: "Send order", not "Submit" |
| **State tag** | Word plus colour, never colour alone |
| **Table** | Numbers right-aligned, headings stay visible, scrolls inside its own frame on phones |
| **Account menu** | Name, email, colours, security, and "Sign out" in words. If signing out fails, the menu says so and stays open |
| **Sign-in page** | Two halves: who you are dealing with, and the form. On a phone the first half is a slim header. The Store shows the tenant's name, logo and accent |
| **Password** | Can be shown while typing. A new one says in words how good it is |
| **Code** | One field with large, spaced digits. Pasting works, and the phone offers the code from the message |
| **Google button** | Google's mark, words and colours, unchanged. Only there when the shop has set it up |
| **Switch** | For something that is on or off for the whole shop. A tick box is for a choice within a form |
| **Empty list** | A small drawing from the ledger, one sentence, and the next step |
| **Product pictures** | All of them, by thumbnails, arrows and a larger view. The count is said aloud |
| **Order card** | Facts on top, then what arrives when, the products, and what can be done next |
| **Chart** | One hue, thin bars from zero, three grid lines, exact amounts on hover and focus, and a table of the same numbers |
| **Error** | What happened, then what to do. Keeps what the person typed |
| **Sponsored label** | Fixed text and position. Not themeable |

## Signing out

`web/src/lib/session.ts` is the only place that ends a session on the screen. It empties what was loaded, draws the sign-in page, and tells other tabs. Nothing of the person who left is drawn again by the Back button or a reload. Every new area with a sign-in uses `useSignOut` and `useSessionEnd`.

## Banned patterns

No countdown without a real deadline, invented scarcity, pre-ticked extras, guilt wording on decline, hidden charges, or harder cancelling than joining. India's 2023 dark-pattern guidelines cover these, and the 2026 rules add a yearly audit. Where possible the component refuses to render rather than relying on review.

## Embedding

- Elements use shadow DOM. They read `--ly-*` variables from the host page and expose named parts for small adjustments. The price and proof line expose none.
- Elements inherit nothing by accident: each sets its own font, size and line height.
- Panels receive the theme as a checked message, not as CSS.
- An element adapts to its container, not to the window.

## Language

Short, plain, active. Say "Order", "Stock", "Price", not "SKU entity" or "inventory object". Currency and dates follow the shopper's locale: ₹1,00,000 in India.

## Open questions

- Does the proof line help or distract on small phones?
- Preview illustrations are placeholders. Real shops bring photographs.
