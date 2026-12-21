# Threat model

Status: proposed, 2026-12-21. Reviewed at the start of every phase. Nothing here is implemented yet; each control names the phase that must prove it.

## Assets

1. Separation between tenants.
2. Money: prices, orders, refunds, credit limits, supplier balances.
3. Personal data: names, addresses, phone numbers, order history.
4. Secrets: gateway keys, webhook secrets, signing keys, API keys.
5. Stock truth: goods must not be sold twice or held hostage.

## Trust boundaries

Shopper browser, host page around an element, staff browser, API client, gateway webhook, uploaded file or CSV, tenant theme and content, tenant extension, outgoing webhook address, and the platform operator.

## Threats and controls

| # | Attack | Control | Proven in |
|---|---|---|---|
| T1 | Read another tenant by changing an id | Tenant from credentials only; `TenantTx`; forced row security; tenant in every key | Phase 1: every table is tested with two tenants. A new table without a policy fails CI |
| T2 | Tenant setting leaks through a pooled connection | Transaction-local setting; no rows without a tenant | Phase 1: a reused connection returns zero rows |
| T3 | Concurrent requests spend a coupon twice or oversell (ACIDRain) | Conditional updates, unique keys, stock escrow | Phases 1 and 3: parallel attack tests |
| T4 | Retry charges twice | Idempotency keys stored with the result | Phases 1 and 3 |
| T5 | Change the price in the request | Server recomputes; the client can send only variant and quantity | Phase 3 |
| T6 | Forged or replayed payment webhook | Signature on raw bytes, time window, event id used once, amount and currency compared with the order | Phase 3 |
| T7 | Nested input builds unexpected objects (SessionReaper) | Closed request types, unknown fields refused, depth and size limits, no polymorphic decoding | Phase 1 |
| T8 | Script theft on the payment page | Hosted fields, strict content policy, no tenant scripts on checkout, separate origin | Phase 4 |
| T9 | Stored script in product text, theme or SVG | Structured content instead of HTML, typed theme values, images re-encoded on a separate origin | Phases 2 and 4 |
| T10 | Hostile host page around an element | Token limited to origin and scopes; no private data in elements | Phase 4 |
| T11 | Panel framed by another site | `frame-ancestors` from the tenant's allowlist; origin checked on every message | Phase 4 |
| T12 | Webhook URL aimed at internal systems | HTTPS only, all resolved addresses checked and pinned, no redirects, separate network egress | Phase 3 |
| T13 | Extension steals data or loops forever | WebAssembly without network or files; instruction, memory and time limits; output checked | Phase 8 |
| T14 | Bot holds all stock | Short holds, limits per buyer and address, holds only once payment starts | Phase 3 |
| T15 | Account takeover | Passkeys or authenticator for staff; one-time codes for customers; limits by account and address; no user enumeration | Phase 2 |
| T16 | Staff abuse or stolen session: refunds, exports | Narrow permissions, fresh sign-in for refunds and exports, second approver above a limit, journal | Phase 5 |
| T17 | Operator reads tenant data | Console has no route to tenant records; support access needs tenant consent, expires and is journalled | Phase 7 |
| T18 | Spreadsheet formula in an export | Cells beginning with `=`, `+`, `-`, `@` are escaped | Phase 5 |
| T19 | Malicious dependency | Lockfile, `cargo deny`, `cargo audit`, pinned actions, install scripts blocked, signed releases with an SBOM | Phase 1 onwards |
| T20 | Fake discount or dark pattern by the shop itself | "Was" price computed from history; urgency and scarcity need evidence; sponsored label cannot be hidden | Phases 2 and 4 |

## Privacy (DPDP)

- Every personal field is listed in a data register with purpose and retention before its table is merged.
- Contact fields are encrypted with a key per tenant. Lookups use a keyed hash.
- Export and erasure cover the database, search index, files and queued messages. Tax records that must be kept stay with contact details removed where the law permits.
- Personal data never enters logs, metrics or the journal.

## Rules for contributors

- `unsafe` is forbidden. `unwrap` and `panic!` are denied outside tests.
- Every new endpoint ships with a test that the wrong tenant, the wrong role and no login are each refused.
- Secrets come from files or the environment, and never appear in `Debug` output.

## Remaining risks

- One process holds all modules, so remote code execution would reach the whole cell. Mitigations: no `unsafe`, few dependencies, sandboxed extensions, one low-privilege system user. Large tenants can use their own cell.
- A malicious PostgreSQL superuser can bypass every database control. Journal seals exported off the server make tampering visible, not impossible.
- An independent penetration test is required before the first real payment.
