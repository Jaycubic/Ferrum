# Ferrum architecture

Status: proposed, 2026-12-21. Evidence: [landscape research](../research/2026-12-21-landscape.md). Security: [threat model](../security/threat-model.md). Interface: [design system](../design/design-system.md).

## 1. What Ferrum is

A commerce engine that runs as a complete shop, serves many tenants from one installation, and lends its modules to other applications.

| Workspace | Who | Main job |
|---|---|---|
| **Store** | Shoppers | Find, trust, buy, track, return |
| **Desk** | Merchant staff | Catalogue, stock, orders, prices, customers, reports |
| **Trade** | Wholesale buyers and suppliers | Contract prices, bulk and repeat orders, approvals, credit |
| **Console** | Platform operator | Tenants, plans, cells, health |

"Like Amazon" means matching its abilities: search, reviews, delivery promises, fast repeat purchase, many sellers. Ferrum does not copy Amazon's look, which is protected.

### Goals

1. Stands alone: one binary and PostgreSQL run a real shop.
2. Embeds: any module works inside another application without that application giving up its data or its look.
3. Tenants cannot see each other, even when a developer makes a mistake.
4. Never oversells, never double-charges, always explains a price.
5. Meets Indian consumer, privacy and GST rules by construction.

### Not goals for version 1

Native mobile apps, warehouse robotics, point of sale, an advertising network, AI recommendations, and Ferrum holding or moving customer money itself.

## 2. The idea: verifiable commerce

Research shows buyers leave or phone because they doubt the price, the total and the stock. Platforms answer with badges. Ferrum answers with evidence: **every promise a shop makes carries a proof that can be checked.**

| Promise | Proof |
|---|---|
| "This is your price" | A **signed quote** listing each step that led to the figure |
| "It was ₹1,200" | The lowest price of the past 30 days, read from an append-only price history. Staff cannot type a "was" price |
| "3 left" / "arrives Tuesday" | A stock hold or a carrier estimate with a time. Without one the claim cannot be rendered |
| "Nothing was altered" | A sealed journal of orders and money, checkable outside Ferrum |

Consequences: wholesale buyers need not phone to confirm a price; a host application can verify a quote without trusting the network; and the 2027 Indian rules on discounts and dark patterns become properties of the software, not a yearly clean-up.

The parts are known: signatures, price history, hash chains. The proposal is to make them the core contract of a commerce platform. This research found no platform doing so, but it was not an exhaustive prior-art search, so public material should say "built around", not "first".

## 3. Shape: a modular monolith, in cells

```mermaid
flowchart LR
  subgraph Clients
    S[Store] & D[Desk] & T[Trade] & H[Host apps: SDK, elements, panels]
  end
  Clients --> E[HTTP edge: tenant, auth, limits]
  subgraph Cell
    E --> M[Modules in one process]
    M --> P[(PostgreSQL 18)]
    W[Worker: outbox, seals, expiry] --> P
  end
  W --> X[Payments, carriers, webhooks]
```

**Decision A1: one process, strict modules.** Checkout must take stock, record the order and write the ledger together or not at all. Shopify's split stores oversold for exactly this reason, and the Online Marketplace benchmark found distributed transactions costly. Modules are separate crates with separate database schemas. They call each other only through published Rust traits, and a CI check for a module that names another module's schema is planned for phase 2.

**Decision A2: cells.** A cell is a complete copy of the stack with its own database. Each tenant belongs to one cell and no request crosses cells. Version 1 runs one cell, but the tenant directory stores the cell from the first migration.

### Modules

| Crate | Owns |
|---|---|
| `ferrum-kernel` | Money, quantities, ids. No I/O and no clock |
| `ferrum-db` | Pools, credential lookup, `TenantTx`, idempotency, migrations |
| `ferrum-tenancy` | Tenants, domains, plans, cells, API keys, embed tokens |
| `ferrum-identity` | Staff, customers, sessions, permissions, single sign-on |
| `ferrum-catalog` | Products, variants, attributes, categories, media |
| `ferrum-pricing` | Price lists, tiers, promotions, history, signed quotes |
| `ferrum-stock` | Locations, unit rows and pools, holds |
| `ferrum-orders` | Carts, checkout, orders, returns |
| `ferrum-payments` | Gateway adapters, refunds, double-entry ledger |
| `ferrum-trade` | Trade accounts, contracts, approvals, credit terms |
| `ferrum-journal` | Outbox, sealed journal, webhooks |
| `ferrum-http` | Routes, OpenAPI, limits. No business rules |
| `ferrum` | The binary: `serve`, `worker`, `migrate`, `verify` |

## 4. Multi-tenancy

Four independent layers. One mistake must not expose data.

1. **Resolve.** The tenant comes from a verified domain, API key, session or embed token, never from a request body or a header the caller controls.
2. **Type.** Repository functions accept only `TenantTx`. It can be made only from a `TenantScope`, whose fields are private and which only the credential lookup returns, so business code cannot invent a tenant.
3. **Database.** Every tenant table has `FORCE ROW LEVEL SECURITY` and a policy on `tenant_id`. The application role is not the owner, not a superuser and has no `BYPASSRLS`.
4. **Keys.** `tenant_id` leads every primary, unique and foreign key, so a cross-tenant reference is impossible and duplicate checks reveal nothing.

The tenant is set with `set_config('ferrum.tenant_id', $1, true)`, which ends with the transaction. Policies compare with `(SELECT NULLIF(current_setting('ferrum.tenant_id', true), '')::uuid)`. `NULLIF` matters: after a transaction ends PostgreSQL leaves the setting as an empty string, not null. With no tenant set, no rows return.

Text search needs care, because operators that are not `LEAKPROOF` cannot use an index under row security. `FORCE` applies to the owner too, so an ordinary `SECURITY DEFINER` function does not help. Search goes through one reviewed function owned by `ferrum_search`: a role that cannot log in, may bypass row security, and may read only the search table. The function filters by the transaction's tenant itself, and tests assert both its isolation and its query plan.

Credentials must be read before the tenant is known. Those tables sit in a `directory` schema that the application role cannot read; it may only call a lookup function that takes a key hash.

Large tenants can move to their own cell. Small tenants share. The code is the same.

## 5. Stock: unit rows over a pool

**Problem.** One counter row per product becomes a queue in a flash sale: every buyer waits for the same lock.

**Design.** As at Shopify, units about to be sold are rows, one each, made 1,000 at a time. Buyers lock different rows, so they rarely wait. The rest of the quantity is a number in the product's pool row.

```
stock.pool(tenant_id, variant_id, location_id, received, waiting, bulk_held, next_unit)
stock.unit(tenant_id, variant_id, location_id, unit_no, hold_id)
stock.hold(tenant_id, hold_id, state, expires_at)
stock.hold_line(tenant_id, hold_id, variant_id, location_id, quantity, bulk)
```

To reserve `q` units:

1. **Fast path**, for up to 100 units. Lock `q` free units with `FOR UPDATE SKIP LOCKED` and give them to the hold: all or none.
2. **Slow path.** Lock the pool row. Add a batch of unit rows if any quantity is waiting, and try again. Otherwise wait for locked units, and look again if that was in vain, because others may have been freed meanwhile. Only this path may answer "out of stock". Skipped rows are busy, not empty; without this step the last units would be refused wrongly.
3. **Wholesale quantities**, above 100, are taken from the pool as a number, so ten thousand units do not mean ten thousand rows.

A failed attempt lets go of its locks before waiting for anything. A cart first merges repeated products, then reserves in `(variant_id, location_id)` order. Every operation locks the hold first, then the pool row, then units in order. Together these prevent deadlocks. Claiming a hold happens in the same transaction that records the paid order; it deletes the unit rows, so the table stays small and no counter of sold units becomes a new queue. Expired holds are returned by the worker.

A unit is one row, so it cannot be held twice. The pool has a `CHECK` that no count is negative. `sold` is what was received and is neither available nor held.

**Measured, not assumed.** The first design split the quantity over eight rows. It was built, measured against a single counter and against unit rows, and lost to both. See [the benchmark](../research/stock-benchmark.md).

Because Shopify's limit was connections held too long, no transaction may wait on the network. The transaction helper records hold time per business operation.

## 6. Price: a pure, signed calculation

`quote(inputs) -> Quote` has no I/O and no clock, so the same inputs always give the same answer. Steps run in fixed order: base price, price list or contract, quantity tier, promotion, coupon, shipping, tax. Each appends a line: rule, reason, amount.

- Money is an `i64` count of minor units plus a currency. Percentages are basis points. Overflow is an error. Floating point is banned in money crates by lint.
- A quote is signed with Ed25519 and lasts 15 minutes. Host applications verify it with the tenant's published key.
- Checkout recomputes the quote. If the total rose, the buyer must confirm the new total. If it fell, the lower one applies.
- Tax rates and legal thresholds are rows with `valid_from` and `valid_to`, because they change.

## 7. Checkout and payment

`Cart → Quoted → Held → PaymentPending → Paid → Fulfilling → Completed`, with `Expired`, `Cancelled` and `Refunded`. States are a Rust enum; only listed transitions exist, and each is one conditional update.

- Every mutating request takes an `Idempotency-Key`. Same key and body returns the first answer. Same key with a different body returns 409.
- The gateway is called between transactions, never inside one. Signed webhooks are the authority for payment; a reconciliation job covers lost ones.
- If payment arrives after a hold expired, Ferrum tries to reserve again, and refunds automatically if it cannot.
- Card data never touches Ferrum. Payment uses the gateway's hosted fields or redirect. First adapters: a test gateway and Razorpay (UPI, cards, net banking), plus cash on delivery. Hyperswitch can follow as one adapter for many gateways.

## 8. Journal

Business changes write an outbox row in the same transaction. A worker later seals each tenant's rows in batches: each seal holds the hash of its rows and of the previous seal. Sealing happens afterwards because a chain updated inside every order would become one lock for the whole tenant. `ferrum verify` checks a tenant's journal offline. Personal data is referenced by id, never copied into the journal, so erasure requests do not break the seals.

## 9. Embedding

| Level | Host gets | Trust boundary |
|---|---|---|
| **API** | REST and signed webhooks, OpenAPI 3.1 | Host server holds a scoped API key |
| **SDK** | Typed TypeScript and Rust clients | Same |
| **Elements** | `<ferrum-product>`, `<ferrum-price>`, `<ferrum-cart>` | Short-lived token bound to tenant, origin and scopes. Public catalogue and cart only |
| **Panels** | Desk or Trade screens inside the host | Iframe on Ferrum's origin, with a checked message protocol |

Shadow DOM is a styling boundary, not a security boundary: host scripts can read it. So staff screens, addresses and payment always use panels or a redirect, never elements.

Host users sign in through token exchange: the host signs a short assertion about its user, and Ferrum maps it to a customer or staff account within that tenant. Any language can do this. Each tenant chooses which modules are enabled.

A **Rust host** may also link the module crates directly. The AGPL applies to that use; see [LICENSING](../../LICENSING.md).

## 10. Wholesale

An **organisation** in a tenant can be a buyer, a supplier, or both, so wholesale is the same engine with more context.

- **Buying:** contract price lists, quantity tiers, minimum order and pack size, paste-a-list ordering by SKU, one-click reorder, approval limits, purchase order numbers, credit terms, GST invoices.
- **Supplying:** own products and stock, incoming orders, dispatch, statements. This is also the base for a multi-seller marketplace. Payouts are made by a licensed payment provider, never by Ferrum.

## 11. Extensions

Tenant logic for discounts, shipping and validation runs as WebAssembly in Wasmtime with no network, files or clock, and with limits on instructions, memory and time. An extension proposes a result and the engine still enforces its rules: no negative totals, no cross-tenant data, no unlabelled discount. Integrations needing a network use webhooks and run outside Ferrum.

## 12. Technology

| Area | Choice | Reason |
|---|---|---|
| Language | Rust 1.94 or later, edition 2024 | Memory safety, small footprint, states checked by the compiler |
| HTTP | axum 0.8, tokio | Widely used and maintained |
| Database | PostgreSQL 18, sqlx 0.9 | One transactional store. `uuidv7()` built in. PostgreSQL 19 is out but still at 19.0 |
| Search | PostgreSQL first, Tantivy behind a trait | One thing to run until scale demands more |
| Cache and limits | In-process on one node, Valkey when several run | Correctness never depends on the cache |
| API contract | OpenAPI 3.1 from utoipa | One source for documentation and clients |
| Web | React, React Router with server rendering for Store, Vite for workspaces | Fast first page and search indexing |
| Elements | The same components through Preact in shadow DOM | One implementation; target 45 KB compressed |
| Agent buying | [UCP](https://ucp.dev/) adapter, later | Open and Apache-2.0, but still settling |

## 13. Targets

Goals to measure, not results. Reference machine: 8 cores, 16 GB, PostgreSQL on the same host.

| Measure | Target |
|---|---|
| Cached product page, server p95 | 50 ms |
| Reserve one line, p99, 200 concurrent buyers on one product | 50 ms |
| Reservations per second on one product | 1,000 |
| Oversold units in any test | 0 |
| Store page on a mid-range phone, 4G | LCP under 2.5 s |
| Memory of an idle server | under 100 MB |

## 14. Assumptions to confirm

1. "Wholesaler" covers both businesses that buy in bulk and suppliers who sell through the shop. Buying comes first.
2. India is the first market. Currency, tax and language are data, so others can follow.
3. AGPL-3.0 core with a commercial option, Apache-2.0 for clients and elements.
4. No code is copied from any other project.
