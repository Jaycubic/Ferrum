# Lynerrum elements

Three custom elements put a Lynerrum shop inside any web page. They live in shadow DOM, so neither side changes the look of the other.

```html
<script type="module" src="https://shop.example.test/elements/lynerrum-elements.js"></script>

<lynerrum-product shop="https://shop.example.test" token="TOKEN" slug="cast-iron-tawa"></lynerrum-product>
<lynerrum-price shop="https://shop.example.test" token="TOKEN" slug="cast-iron-tawa"></lynerrum-price>
<lynerrum-cart shop="https://shop.example.test" token="TOKEN"></lynerrum-cart>
```

1. In Desk, open Embedding and add the address of your website.
2. Your server asks for a token with `POST /v1/embed-tokens` and an API key that has `settings:write`. Keep the key on the server.
3. Write the token into the page. When it is close to its end, set a new `token` attribute; the element reads again.

| Attribute | On | Meaning |
|---|---|---|
| `shop` | all | Origin of the shop |
| `token` | all | Embed token, sent as `X-Lynerrum-Embed` |
| `slug` | product, price | Web name of the product |
| `variant` | product, price | Optional variant id or SKU |
| `mode="dark"` | all | Dark colours |

Colours come from `--lynerrum-accent`, `--lynerrum-on-accent`, `--lynerrum-surface`, `--lynerrum-sunken`, `--lynerrum-ink`, `--lynerrum-ink-soft`, `--lynerrum-line`, `--lynerrum-danger`, `--lynerrum-radius` and `--lynerrum-font`. Check the contrast of the ones you set.

Events: `lynerrum-added` (`{ variant_id, sku, quantity }`) and `lynerrum-error`, both bubble. `lynerrum-cart-changed` runs on `window`.

If your page has a content policy, allow the shop's origin in `script-src`, `connect-src` and `img-src`. No inline style is used.

`npm run check` type-checks, builds `dist/lynerrum-elements.js` and fails above 45 KB compressed. To see the demo, build it here, run `npm run mock` in `web/` and open `/elements/demo/index.html`.
