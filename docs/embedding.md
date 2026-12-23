# Embedding a shop in another site

Three ways, from most to least freedom for the host. The host first lists its origin under `PUT /v1/settings/embedding` (staff need a fresh sign-in), for example `https://www.example.test`. Origins are exact: no wildcards, and plain HTTP only for `localhost`.

## API

The host's server holds an API key and calls `/v1`. The key never goes to a browser.

## Elements

1. The host's server calls `POST /v1/embed-tokens` with `{ "origin": "https://www.example.test", "scopes": ["catalog", "cart"] }`.
2. It gives the token to its page. The token is public by nature: anyone who opens the page can read it.
3. The page sends it as `X-Lynerrum-Embed`.

| Scope | Opens |
|---|---|
| `catalog` | Reading `/shop/info`, `/shop/products` and below, `/shop/delivery` |
| `cart` | `/shop/cart` and below |

A token is signed, not stored. It works for one shop, one origin and 15 minutes. Taking the origin off the list ends all its tokens at once. Lynerrum removes every cookie but the cart's from such requests and answers, so a host page cannot learn who is signed in.

Browsers keep the cart's cookie apart for each host site, and some block it. A cart begun in an element is therefore not yet the cart of the shop's own pages.

Lynerrum serves the script of the elements itself, at every address of a shop:

```html
<script type="module" src="https://shop.example.test/elements/lynerrum-elements.js"></script>
```

It comes from `elements/` in the web directory (`serve --web`). The image and the release archive hold it there. For a server from source, build `elements/` and copy `dist/lynerrum-elements.js` to `web/dist/elements/`.

The script files in that folder are sent with `Access-Control-Allow-Origin: *` and `Cross-Origin-Resource-Policy: cross-origin`, because browsers load a module from another site only then. They hold no data of a shop. Nothing else gets these two headers from the web directory, so other sites cannot read pages, `/assets` or any other file. Browsers keep the script for an hour and then ask whether it has changed, so an upgrade reaches host pages within that time.

What the attributes, colours and events are is in [`elements/README.md`](../elements/README.md).

## Panels

A panel is a whole screen in a frame:

```html
<iframe src="https://shop.example.test/panel/trade" title="Orders"></iframe>
```

`/panel/trade` and `/panel/desk` may stand in frames on listed origins only (`frame-ancestors`). All other pages refuse every frame.

Both sides talk with `postMessage`. Every message is an object with `lynerrum: 1` and a `type`.

| From | `type` | More | Meaning |
|---|---|---|---|
| Panel | `ready` | | It listens now |
| Panel | `resize` | `height` | Its content is this many pixels high |
| Panel | `navigate` | `path` | The person moved to this path of the panel |
| Panel | `signed_out` | | The session ended: send a new one |
| Host | `session` | `token` | From `POST /v1/host-sessions` |
| Host | `mode` | `mode` | `light` or `dark` |
| Host | `open` | `path` | Go to this path of the panel |

Rules for the panel:

- Take a message only if `event.source` is `window.parent` and `event.origin` is in `panel.origins` of the page's first data. Compare the whole string.
- Check the type of every field. Ignore what is unknown.
- A `path` must begin with `/panel/`, must not contain `//` or `\`, and is only ever used for routing.
- Send with a listed origin as the target, once for each. Never use `*`.
- Never put a token in an address or in storage.

Rules for the host: check that `event.origin` is the shop's origin and that `event.source` is the frame.

## Signing a host's user in

The host's server calls `POST /v1/host-sessions` with an API key that has `customers:write`, and its own stable id of the user, their email and name. The answer is a sealed token that works once, within 10 minutes. The panel exchanges it with `POST /shop/session/host` for a session of 12 hours. Only a key may ask: a signed-in member of staff gets 403 `key_required`, whatever their permissions.

The subject decides who the customer is. An email address alone opens no account that exists: the first time, the panel answers 409 `code_required`, and the person types a code mailed to that address. A shop whose host checks every address itself can switch this off with `PUT /v1/settings/host-sign-in` and `{ "trust_email": true }`. Whoever holds a key with `customers:write` can then act as any customer of that shop.

If the host's user was the first to name an address, and its owner later signs in with a code, the owner gets the account and the host's user is signed out and unlinked. The same happens when somebody adds the address to a business.

Until the address is proven, the account gets nothing because of it: no earlier orders placed with that address, and no application for a trade account (403 `address_not_proven`).

The session of a host's user is in a partitioned cookie, which browsers keep in a frame on another site. Staff cookies are never sent there. Staff can therefore use `/panel/desk` only where host and shop share a domain, such as `app.example.test` and `shop.example.test`.
