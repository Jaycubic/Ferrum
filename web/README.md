# Lynerrum web

One Vite project with four pages. Each is a small React application with its own address.

| Address | Page | For |
|---|---|---|
| `/` | `index.html` | Store: shoppers |
| `/desk` | `desk.html` | Desk: the people who run the shop |
| `/trade-desk` | `trade-desk.html` | Trade: wholesale buyers and suppliers |
| `/panel/desk`, `/panel/trade` | `desk.html`, `trade-desk.html` | The same two inside a frame of another site. See [docs/embedding.md](../docs/embedding.md) |
| `/operator` | `operator.html` | Console: the people who run the platform |

```sh
npm ci --ignore-scripts
npm run dev                                     # with the mock server and invented data
LYNERRUM_API=http://127.0.0.1:8080 npm run dev    # with a real server
npm run check                                   # types, lint, unit tests, build, size limits
npm run e2e                                     # journeys and accessibility, on a phone and a desktop
E2E_BASE_URL=http://127.0.0.1:8080 npm run e2e  # the same against a server with the same demo data
```

Logins for the mock are in [mock/README.md](mock/README.md).

## Serving `dist`

1. `/assets/*` never changes under the same name: send `Cache-Control: public, max-age=31536000, immutable`. A missing file there must answer 404, never a page.
2. `/desk*` and `/panel/desk*` answer `desk.html`, `/trade-desk*` and `/panel/trade*` answer `trade-desk.html`, `/operator*` answers `operator.html`. Every other path that is not an API route or a file answers `index.html`. Send these with `Cache-Control: no-cache`.
3. Send one of these content policies with every page. `'sha256-…'` is the hash of the one theme style in the head.

   ```
   default-src 'none'; script-src 'self'; style-src 'self' 'sha256-…'; img-src 'self' data:; font-src 'self'; connect-src 'self'; frame-src 'none'; manifest-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'
   ```

   | Pages | Change |
   |---|---|
   | `/checkout*`, `/trade-desk*` | `https://checkout.razorpay.com` in `script-src`, `https://api.razorpay.com` in `connect-src`, both in `frame-src`. Razorpay's logging host stays blocked |
   | `/desk*`, `/operator*` | `blob:` in `img-src`, to show a picture before it is uploaded |
   | `/panel/*` | `blob:` in `img-src`, and the shop's listed origins in `frame-ancestors` |

   A policy comes only with a document, so `src/store/elsewhere.tsx` turns every client-side move to such an address into a page load.

`index.html` has three marks for the server. Leaving them alone also works.

| Mark | Put here |
|---|---|
| `<!--lynerrum:head-->` to `<!--/lynerrum:head-->` | `<title>`, description, canonical, Open Graph and JSON-LD |
| `<!--lynerrum:body-->` inside `#root` | HTML for search engines. React replaces it |
| `<!--lynerrum:data-->` | `<script type="application/json" id="lynerrum-data">{"/shop/info": …}</script>` with every `<` written as `\u003c`. The keys are API paths; the page does not ask for them again. In a panel, `"panel": {"origins": […]}` too |

`mock/serve.ts` does all of this with the server's exact policies, so the tests meet them too.

## Rules

- No inline script, style tag or event handler. Themes use a constructed style sheet.
- Money is whole minor units. Nothing divides it as a fraction.
- One press is one action: the client keeps an `Idempotency-Key` until the server has answered.
- Text from people is blocks, never HTML. The linter refuses `innerHTML`.
- The Store's first load stays under 130 KB of compressed JavaScript.
- The font is Anek, served from here under the SIL Open Font Licence (`public/licences/anek-OFL.txt`).
