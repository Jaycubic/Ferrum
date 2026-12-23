# Running an installation for many shops

This page is for the operator: the person who runs the servers. Operators are not staff of any shop. They see shops, plans, sizes and health. They cannot read a shop's orders, customers or products, because the console uses a database role that has no right to.

## Switch the console on

The console is off until it has hosts of its own. Set these for `lynerrum serve`:

| Variable | Meaning |
|---|---|
| `LYNERRUM_CONSOLE_HOSTS` | Names where the console answers, separated by commas. Nowhere else does it exist |
| `LYNERRUM_CONSOLE_URL` | Connection string of the role `lynerrum_console`. Add `_FILE` for a file that holds it |
| `LYNERRUM_SHOP_DOMAIN` | New shops answer at `<short name>.<this domain>`. Point a wildcard DNS record and certificate at the server |
| `LYNERRUM_SIGN_UP` | `on` lets anybody open a shop on the plan `trial`. Off unless you set it. Needs `LYNERRUM_SHOP_DOMAIN` |
| `LYNERRUM_CLOSING_DAYS` | Days between closing a shop and deleting it, 7 to 365. Usually 30 |

`crates/lynerrum-db/roles.sql` makes the role `lynerrum_console`. Run it again when you upgrade from an older version, before `lynerrum migrate`, and give the role a password. The server refuses to start the console with any role that could read a shop's tables.

At `/` and `/welcome` these hosts show the landing page about Lynerrum, if the web build has one (`welcome.html`). Search engines may list it. The console itself is at `/operator`, which `robots.txt` asks them to leave out. A shop's host never shows either.

## Operators

```
lynerrum operator create asha@example.test
```

This prints a link that works once, for 24 hours. The operator chooses a password and sets up an authenticator; an account without one cannot sign in. `lynerrum operator reset` is for a lost password or authenticator, and `lynerrum operator remove` locks somebody out at once. There is no other way to make an operator.

A session ends after 30 minutes without a request, and after 4 hours in any case. Changing a shop or a plan needs a sign-in of the last 10 minutes.

Everything operators do is in the trail (`GET /console/trail`). Triggers refuse to change or delete a line of it, for every role.

## Shops

A new shop gets an owner by a link that works once. After that the console has no way into the shop. If the owner loses the link, somebody else with the permission `staff:manage` can invite them again; if there is nobody, only the command line can help.

A shop's own host needs a TXT record that proves who owns the name. The console says what to write: `_lynerrum.shop.example.test` with the text `lynerrum-verify=...`. Then ask again. `lynerrum domain add` skips the proof.

| State | Shoppers | API keys | Staff | Jobs |
|---|---|---|---|---|
| `active` | yes | yes | yes | yes |
| `suspended` | no | no | no | only payments, refunds and unpaid orders |
| `closing` | no | no | yes, to take their data | yes |

A suspended shop still hears the payment gateway, so that its buyers' payments and refunds are finished. Mail, webhooks and exports wait until it is open again.

## Plans

A plan limits products, staff, orders in 30 days, bytes of files, and requests with an API key in a day. A missing limit means no limit. Shops made with `lynerrum tenant create` are on the plan `own`, which has none.

Products and staff are counted exactly. Orders, files and requests are counted by the worker or every ten seconds, so a shop can go a little over. Above a limit the API answers 403 with the code `plan_limit`. A lower limit deletes nothing.

A plan also names modules. Only `extensions` is enforced: without it a shop cannot add, try or switch on [extensions](../extensions.md), and gets 403 `not_in_plan`. What was on stays on. `own` includes every module and `trial` none. **Plans you made yourself** need `extensions` in `modules` if their shops may add code of their own. `reviews` and `trade` are not enforced yet.

**Lynerrum does not charge shops.** The price of a plan is shown and nothing more: there are no cards, invoices or reminders for operators' customers. Send your own bills, and suspend a shop that does not pay.

## Taking the data out

An owner asks for a takeout in the shop itself (`POST /v1/takeouts`). It needs the permissions `reports:export` and `staff:manage`, a person rather than a key, and a password shown in the last ten minutes. The worker writes every table of the shop to one file of JSON lines, sealed with the shop's key. It can be fetched once, within two days. Password hashes, tokens and other secrets are left out.

Tables are read one after another. A row that changes meanwhile is in the file as it was at the moment of reading.

## Deleting a shop

Set the state `closing`. After the days you set, and never less than seven, the worker deletes the shop, except what the law wants (below). Any other state before that moment stops it. Once deletion has begun it cannot be stopped.

The database finds the tables by itself, so no module can be forgotten, and it refuses to delete a shop that is not closed or whose time has not come. One line in the trail stays: the id of the shop and when it went. **Backups still hold the shop** until they expire; say so in your contract, and keep backups no longer than you must.

**Invoices and account books are kept.** Tax law wants them for years after a sale, so invoices, credit notes and the ledger move to a table of their own for eight more years, and are deleted after that. Buyers' names and addresses in them stay sealed. No operator, and neither the server nor the worker, can read them; `lynerrum tenant records <id>` prints them, and leaves a line in the trail. Ask an accountant whether eight years is right for you: the table `tenancy.guarded` holds the number. The journal and the price history are deleted with the shop, so its owner should take a takeout first.

A module whose tables refuse deletion must be named in `tenancy.guarded`, with a decision to delete or to keep. `lynerrum migrate` complains if one is missing, and no shop is deleted until it is there.

While rows of the journal or the ledger are deleted, those tables are locked for other shops for a moment at a time.

## Health

`GET /console/health` shows when the worker last finished a round and how long it took, how much waits to be sealed, delivered or mailed, and which shops had errors today and yesterday. It holds counts only. The log has the reasons, by request id.
