# Design system

Tokens: [`design/tokens.css`](../../design/tokens.css). Working preview: [`design/preview/index.html`](../../design/preview/index.html). Contrast test: `node design/check-contrast.mjs`.

## Principle: the brand changes, the behaviour does not

A tenant should look like itself. A person who has used one Ferrum shop should still know how the next one works.

| A tenant may change | Ferrum keeps |
|---|---|
| Accent colour, font, corner radius, logo, light or dark mode, density | Layout order of price, total, delivery date and stock |
| Page sections, images and copy | The **proof line** and what it must contain |
| Which modules appear | Meaning of danger, notice and success colours |
| | Focus outline, target sizes, contrast floor |
| | Labels for sponsored items and "was" prices |

## Identity

- **Colour.** Names come from iron pigments: Prussian blue accent, iron-gall ink text, red oxide for danger, yellow ochre for notice. Neutrals lean cool. Tenants replace only the accent.
- **Type.** [Anek](https://github.com/EkType/Anek), by the Indian foundry Ek Type, under the Open Font License. One family covers Latin, Devanagari and eight more Indian scripts, so regional languages are not a fallback. Its width axis gives wide brand names and narrow prices without a second font. Amounts use tabular figures. The product will host the font files itself; only the preview loads them from Google Fonts.
- **Signature: the proof line.** A solid rule on the left, a plain question as its title ("Why this price"), and the evidence inside. It appears only where a claim can be proven, never as decoration.

## Tokens

Three layers. Components may use only the second.

1. **Source values**: hex values, set in one file.
2. **Roles**: `--fe-bg`, `--fe-surface`, `--fe-ink`, `--fe-accent`, `--fe-danger` and so on.
3. **Tenant theme**: a small typed record that sets some roles.

```json
{ "accent": "#7a3414", "font": "anek", "radius": 14, "mode": "auto", "density": "comfortable" }
```

The server validates the theme, derives the hover, soft and dark accents, and **rejects or adjusts any colour that fails contrast**. Tenants never supply raw CSS: it can hide a price, fake a label or leak data. Stripe's Appearance API takes the same allowlist approach.

Contrast floor: 4.5:1 for text, 3:1 for control borders and focus. The test covers three themes in two modes, 204 pairs.

## Workspaces

| | Store | Desk and Trade |
|---|---|---|
| Density | Roomy, 44 px controls | Compact, 36 px controls |
| First screen | The product and its full cost | Work that needs action |
| Navigation | Search first, then categories | Fixed side list with counts |
| Main pattern | Buy panel | Table with inline editing |
| Page width | 1440 px maximum | Full width |

## Core components

Every component ships with these states: default, hover, focus, disabled, loading, empty, error. It works by keyboard and at 200% zoom.

| Component | Rule |
|---|---|
| **Proof line** | `<details>`. Title is a question or a sealed fact. Rows are label and amount. No proof, no component |
| **Price** | Amount first. "Lowest price in the past 30 days" comes from the server and is never typed by staff |
| **Stock** | "In stock" plus time and place counted. A low number appears only when backed by a live count |
| **Delivery** | A date and its source. Never "fast" |
| **Quantity** | Buttons and typing. Snaps to pack size and says so |
| **Button** | One primary per region. Label says what happens: "Send order", not "Submit" |
| **State tag** | Word plus colour, never colour alone |
| **Table** | Numbers right-aligned, headings stay visible, scrolls inside its own frame on phones |
| **Error** | What happened, then what to do. Keeps what the person typed |
| **Sponsored label** | Fixed text and position. Not themeable |

## Banned patterns

No countdown without a real deadline, invented scarcity, pre-ticked extras, guilt wording on decline, hidden charges, or harder cancelling than joining. India's 2023 dark-pattern guidelines cover these, and the 2026 rules add a yearly audit. Where possible the component refuses to render rather than relying on review.

## Embedding

- Elements use shadow DOM. They read `--fe-*` variables from the host page and expose named parts for small adjustments. The price and proof line expose none.
- Elements inherit nothing by accident: each sets its own font, size and line height.
- Panels receive the theme as a checked message, not as CSS.
- An element adapts to its container, not to the window.

## Language

Short, plain, active. Say "Order", "Stock", "Price", not "SKU entity" or "inventory object". Currency and dates follow the shopper's locale: ₹1,00,000 in India.

## Open questions

- Does the proof line help or distract on small phones? Test in round 2.
- Preview illustrations are placeholders. Real shops bring photographs.
