# A shop behind another website

Some shops have no pages of their own: another website shows the products and talks to Lynerrum's API. Tell the shop where that website is, or mails and Google lead buyers to pages they have never seen.

| What | Setting | Example |
|---|---|---|
| Links in mails about orders | `PUT /v1/settings/public-address` with `{ "address": "..." }` | `https://www.example.com/shop` |
| Where Google returns customers to | `shop_redirect_uri` in `PUT /v1/settings/google-sign-in` ([more](google-sign-in.md)) | `https://www.example.com/shop/sign-in/google` |

Both need the permission `settings:write`, and staff must have shown their password in the last ten minutes. Both changes are in the journal. The first also needs an `Idempotency-Key`, like the other shop settings.

**The public address** must begin with `https://`. It may have a path of plain names, and has no user name, `?`, `#` or `/` at the end. Mails then link to `<address>/orders/<number>?token=<token>`, so the website must show the order there, with `GET /shop/orders/<number>?token=<token>`. Whoever has the token can see the order: do not log it, and do not pass it on to other sites.

The address counts from the next mail on, also for orders that exist already. Mails that were sent keep their links. `{ "address": null }` goes back to the shop's own host.

Invitations for staff always lead to the Desk at the shop's own host.
