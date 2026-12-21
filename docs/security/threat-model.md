# Threat model

Status: proposed, 2026-12-21. Reviewed at the start of every phase. Each control names the phase that must prove it. Phase 1 is built, and its tests are listed [below](#tests-that-prove-phase-1).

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
| T1 | Read another tenant by changing an id | Tenant from credentials only; `TenantTx`; forced row security; tenant in every key | Phase 1: each module is tested with two tenants. A new table with a `tenant_id` but no policy fails CI |
| T2 | Tenant setting leaks through a pooled connection | Transaction-local setting; no rows without a tenant | Phase 1: a reused connection returns zero rows |
| T3 | Concurrent requests spend a coupon twice or oversell (ACIDRain) | Conditional updates, unique keys, one row per unit of stock | Phases 1 and 3: parallel attack tests |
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

## Tests that prove phase 1

| # | Tests |
|---|---|
| T1 | [`isolation.rs`](../../crates/ferrum-db/tests/isolation.rs): `a_tenant_sees_only_its_rows`, `a_tenant_cannot_change_another_tenants_rows`, `writing_for_another_tenant_is_refused`, `the_app_cannot_read_the_directory`, `server_refuses_owner_and_superuser`, `scope_cannot_be_forged`, `shipped_schema_passes_the_audit`, `audit_catches_a_bad_table`. [`escrow.rs`](../../crates/ferrum-stock/tests/escrow.rs): `another_tenants_hold_is_unknown`. [`api.rs`](../../crates/ferrum-http/tests/api.rs): `other_tenants_hold_gets_404`, `missing_and_bad_keys_get_401`, `missing_permission_gets_403` |
| T2 | `isolation.rs`: `no_tenant_means_no_rows`, `a_reused_connection_forgets_the_tenant` |
| T3, stock only | [`races.rs`](../../crates/ferrum-stock/tests/races.rs): `two_hundred_buyers_hundred_units`, `mixed_quantities_do_not_deadlock`, `opposite_carts_do_not_deadlock`, `a_unit_freed_while_waiting_is_found`, `claim_and_expiry_have_one_winner`, `busy_last_unit_is_not_empty`, `any_sequence_agrees_with_a_simple_model` |
| T4, stock only | [`idempotency.rs`](../../crates/ferrum-db/tests/idempotency.rs): `second_call_replays_the_first_answer`, `same_key_other_body_is_a_mismatch`, `rollback_forgets_the_key`, `simultaneous_duplicates_run_once`. `api.rs`: `replay_returns_the_same_hold`, `same_key_other_body_gets_409` |
| T7 | `api.rs`: `unknown_field_gets_422`, `oversized_body_gets_413`, `deeply_nested_json_gets_4xx`, `impossible_quantities_and_carts_get_422` |
| T19 | [CI](../../.github/workflows/ci.yml): `cargo deny check` for advisories, licences and sources; `--locked` builds; actions pinned by commit. Signed releases and an SBOM come with the first release |

The schema audit checks that a policy exists, not what it says, and row security on its own is tested on one table. Phase 2 must close both gaps before it adds tables.

Not covered yet: request rate limits, limits on slow connections, and TLS. The server listens only on the local machine unless told otherwise.

## Privacy (DPDP)

- Every personal field is listed in a data register with purpose and retention before its table is merged.
- Contact fields are encrypted with a key per tenant. Lookups use a keyed hash.
- Export and erasure cover the database, search index, files and queued messages. Tax records that must be kept stay with contact details removed where the law permits.
- Personal data never enters logs, metrics or the journal.

## Rules for contributors

- `unsafe` is forbidden. `unwrap` and `panic!` are denied outside tests.
- Every new endpoint ships with a test that the wrong tenant, the wrong role and no login are each refused. Phase 1 tests a missing login and the wrong tenant on one route each.
- Secrets come from files or the environment, and never appear in `Debug` output.

## Remaining risks

- One process holds all modules, so remote code execution would reach the whole cell. Mitigations: no `unsafe`, few dependencies, sandboxed extensions, one low-privilege system user. Large tenants can use their own cell.
- A malicious PostgreSQL superuser can bypass every database control. Journal seals exported off the server make tampering visible, not impossible.
- An independent penetration test is required before the first real payment.
