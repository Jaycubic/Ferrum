# Architecture

Lynerrum is one Rust program over PostgreSQL 18. This page describes the code as it is. The risks and the tests that cover them are in the [threat model](security/threat-model.md).

## Parts

One binary, `lynerrum`, with these jobs:

- `serve`: the HTTP API, and with `--web` the built web pages. It has no TLS; a proxy provides it.
- `worker`: runs every few seconds for each tenant. It returns expired stock holds, sends queued mail and webhooks, seals the journal, follows up payments and deletes old records.
- `migrate`, `tenant`, `domain`, `key`, `staff`, `operator`, `verify`, `demo`: administration.

The code is a modular monolith. Each module is a crate under `crates/`, and most own one database schema.

| Crate | Schema | Holds |
|---|---|---|
| `lynerrum` | | The program: commands, worker and jobs, mailer |
| `lynerrum-http` | | Routes, request limits, OpenAPI, pages, reports. No tables |
| `lynerrum-kernel` | | Money, quantities, ids |
| `lynerrum-db` | `directory`, `platform` | Connections, tenant transactions, idempotency, migrations, schema audit |
| `lynerrum-vault` | | Encryption, keyed hashes and signing keys for each tenant |
| `lynerrum-net` | | Outgoing requests: webhooks, the payment provider and Google. Addresses that others supplied are checked |
| `lynerrum-identity` | `identity` | Staff, customers, sessions, sign-in codes, mail queue, privacy data |
| `lynerrum-catalog` | `catalog` | Products, variants, categories, pictures, search |
| `lynerrum-stock` | `stock` | Locations, stock, holds |
| `lynerrum-pricing` | `pricing` | Price lists, promotions, price history, tax, signed quotes |
| `lynerrum-orders` | `orders` | Carts, checkout, orders, returns, invoices, supplier orders |
| `lynerrum-payments` | `payments` | Payment attempts, gateway, refunds, ledger |
| `lynerrum-trade` | `trade` | Business buyers, contracts, approvals, credit |
| `lynerrum-journal` | `journal` | Events, seals, webhooks |
| `lynerrum-tenancy` | `tenancy` | Shops, plans, limits, operators, export, deletion |
| `lynerrum-reviews` | `reviews` | Reviews and supplier assignment |
| `lynerrum-storefront` | `storefront` | Shop settings, theme, delivery rules, claims, embed tokens |
| `lynerrum-extensions` | `extensions` | A shop's own WebAssembly rules |
| `lynerrum-bench` | | Stock benchmark. Not shipped |

A module's tables are named only in its own crate; others call its Rust functions. `scripts/check-modules.sh` enforces this.

Outside the crates:

- `web/`: four React applications, served as static files: Store (`/`), Desk (`/desk`), Trade (`/trade-desk`) and the operator's Console (`/operator`). A build may also hold a landing page about Lynerrum (`welcome.html`), served only at `/` and `/welcome` of the console's host.
- `elements/`: web elements for product, price and cart on another site.
- `clients/ts/`: a typed client. `src/contract.ts` describes every route and shape.
- `design/`, `deploy/`, `examples/`, `perf/`, `scripts/`.

## How tenants are kept apart

1. **Credential.** The tenant comes from a key, a session or the host name of the request, never from a field the caller fills in.
2. **Type.** Database work needs a `TenantScope`, which only `lynerrum-db` can make; a test checks that other code cannot forge one. Modules take `&mut TenantTx`, which sets the tenant for one transaction.
3. **Database.** Every tenant table has `tenant_id` first in its keys, and forced row security. The server connects as a role that cannot bypass it. `lynerrum migrate` audits the schema and reports a table, view or function that breaks the rule.
4. **Keys.** `lynerrum-vault` derives keys for each tenant from one master key kept outside the database. Personal data and secrets are sealed with them.

The console connects as its own role, which can read no table of a shop.

Two places step outside row security and need care: product search, and a list of functions that run with their owner's rights. Both are named in `crates/lynerrum-db/src/audit.rs` and `crates/lynerrum-db/roles.sql`.

## How money and stock stay right

- Money is whole minor units in `lynerrum_kernel::Money`. Floating point is not used, overflow is an error, and release builds check overflow.
- The server computes every price. A client sends variants and quantities. A quote lists each step to its total and is signed, so anyone can check it (`lynerrum-pricing/src/sign.rs`).
- A database trigger records price history. The roles of the server cannot write or change it.
- A repeated request is safe: `POST` routes that change something take an idempotency key (`clients/ts/src/contract.ts` lists the exceptions), and the key and answer are stored in the same transaction as the change.
- State changes are conditional updates on the state that was read under a lock. Each module documents its lock order at the top of its `lib.rs`.
- Stock about to be sold is one row for each unit; the rest is a number. Buyers lock different rows and skip locked ones. A hold has an end time.
- Payment is confirmed by the gateway, through a signed message or by asking it. The browser never decides it. Money movements are entries in a double-entry ledger.
- The sale, the stock, the ledger entry and the invoice number are written in one transaction. No network call is made inside a transaction.
- Events of orders and money go to a journal that the worker seals in a signed chain. `lynerrum verify` checks it.

## Extensions

A shop may upload a WebAssembly module for discounts, delivery cost or order validation. It has no imports, has limits on work, time and memory, and only proposes: Lynerrum checks every answer. See [extensions](extensions.md).

## Where to add a feature

1. Find the crate that owns the data. A new module gets its own crate and schema, and an entry in `scripts/lib/check_modules.py`.
2. Add a migration in `crates/lynerrum-db/migrations`. Never edit one that is on `main`. Include `tenant_id`, forced row security and narrow grants; copy the pattern of `0003_stock.sql`.
3. Write the rules in the module's crate, as functions that take `&mut TenantTx`.
4. Add the shapes to `clients/ts/src/contract.ts`, then the route in `crates/lynerrum-http/src`, with its permission, closed request types and an OpenAPI entry.
5. Work that happens later goes in a job under `crates/lynerrum/src/jobs`.
6. Add the screen in `web/src`, and teach the mock server in `web/mock` to answer.
7. Test with two tenants, without a login and without the permission. Test races in parallel.
