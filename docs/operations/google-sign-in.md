# Sign-in with Google

Customers can sign in with a Google account instead of a mailed code, and staff instead of their password. It is off until the shop has a client of its own at Google. Each shop needs its own.

## Before you begin

- The shop has its final web address. Google sends people back to exactly that address, so changing it later means changing it at Google too.
- `lynerrum serve` may make outgoing HTTPS calls to `oauth2.googleapis.com` and `www.googleapis.com`.
- You have the permission `settings:write` and signed in with your password in the last ten minutes.

## At Google

Google moves its pages now and then, so names may differ a little.

1. Open <https://console.cloud.google.com/> with an account that belongs to the business, not to one person. Make a project for the shop.
2. Open **Google Auth Platform** (older: **APIs & Services, OAuth consent screen**). Give the name of the shop, a support address, and the links to the shop's privacy notice and terms. Choose **External** as the audience.
3. Under **Data access**, choose only `openid`, `email` and `profile`. Lynerrum asks for nothing else and keeps no access to anybody's Google account.
4. Under **Audience**, publish the app. While it is in testing, only the test users you list can sign in.
5. Under **Clients**, create a client of the type **Web application**. Leave the JavaScript origins empty. Under **Authorized redirect URIs**, enter both addresses:

   | For | Address |
   |---|---|
   | Customers | `https://<your shop>/sign-in/google` |
   | Staff | `https://<your shop>/desk/sign-in/google` |

   `GET /v1/settings/google-sign-in` and the settings page of the Desk show both, ready to copy. They must be the same to the letter.
6. Copy the client ID and the client secret. Google shows the secret only once.

## In the shop

Enter both in the Desk, under Settings, and switch it on. Or by the API:

```
PUT /v1/settings/google-sign-in
{ "enabled": true, "client_id": "....apps.googleusercontent.com", "client_secret": "..." }
```

The secret is sealed and never shown again. Leave it out to change something else; another client ID needs its own secret. Then try it once as a customer and once as staff, in a private window.

**A website in front of the shop.** If customers use the shop through another website, set `shop_redirect_uri` to the full `https://` address of the page there that Google should return to, and register that address at Google as well. That page sends the `code` and `state` it was given to `POST /shop/session/google`, with the cookie that the start of the sign-in set. People who begin on the shop's own pages still come back to those.

## Who gets in

| Who | What happens |
|---|---|
| Customer with a gmail.com address, or one of a Google Workspace | Signed in. The account is made if there is none |
| Customer with any other address, the first time | A code is mailed to the address too, because Google does not know who holds it today |
| Customer who came before | Signed in, also when the address at Google has changed |
| Staff | Only somebody who was invited, chose a password and is active, with an address at gmail.com or Google Workspace. The authenticator is still asked for |

Refunds, exports and changes to staff and settings still ask staff for the password.

A new invitation ends a colleague's link with Google. If somebody leaves, deactivate them in the Desk: closing their Google account is not enough.

## When it does not work

| What you see | Reason |
|---|---|
| Google says `redirect_uri_mismatch` | The address is not registered to the letter |
| Google says that access is blocked | The app is still in testing, or restricted to one organisation |
| `google_sign_in` | More than ten minutes passed, the page was loaded twice, cookies are blocked, or the client secret is wrong. The log names the reason |
| `google_not_accepted` | This Google account belongs to nobody at the Desk |
| `google_unavailable` | The server cannot reach Google |

To replace a secret that leaked, add a second one at Google, enter it here, try it, and delete the old one at Google.
