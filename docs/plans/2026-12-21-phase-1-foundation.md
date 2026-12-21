# Phase 1: Foundation and Stock Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A running Ferrum server where two tenants are fully separated and concurrent buyers can never oversell a product.

**Architecture:** One Rust binary over PostgreSQL. Business crates receive a `TenantTx`, which can come only from a verified credential, and row security enforces the same rule in the database. Stock is split into stripes so buyers rarely wait for each other.

**Tech Stack:** Rust 1.94 (edition 2024), axum 0.8, tokio 1, sqlx 0.9, tower-http 0.7, utoipa 6, thiserror 2, uuid 1, PostgreSQL 18.

**Spec:** [`docs/specs/2026-12-21-ferrum-architecture.md`](../specs/2026-12-21-ferrum-architecture.md), sections 3 to 7 and 13. Security: [`docs/security/threat-model.md`](../security/threat-model.md), T1, T2, T3, T4, T7, T19.

## Global Constraints

- `rust-version = "1.94"`, `edition = "2024"`. `Cargo.lock` is committed.
- Workspace lints: `unsafe_code = "forbid"`; clippy `unwrap_used`, `expect_used`, `panic`, `dbg_macro`, `todo` = `deny` outside tests. `float_arithmetic = "deny"` in `ferrum-kernel` and `ferrum-stock`.
- Licence header on every source file: `// SPDX-License-Identifier: AGPL-3.0-only`.
- Money is `i64` minor units plus currency. Percentages are basis points. Overflow is an error.
- Every tenant table has `tenant_id` first in every primary, unique and foreign key, with `ENABLE` and `FORCE ROW LEVEL SECURITY`.
- Tenant setting: `ferrum.tenant_id`, transaction-local. Policy expression: `tenant_id = (SELECT NULLIF(current_setting('ferrum.tenant_id', true), '')::uuid)`.
- No transaction waits on the network. `lock_timeout` 2 s, `statement_timeout` 5 s, `idle_in_transaction_session_timeout` 5 s.
- Isolation level is `READ COMMITTED`. Correctness comes from row locks, conditional updates and constraints.
- Write from the spec. Do not copy code from any other project.
- Build and test on the build server, not on the owner's laptop. Test databases run in a throwaway container named `ferrum-test-pg`, on `127.0.0.1` only, limited to 2 CPUs and 1 GB. Touch no other service there.
- Work on a branch named `phase-1-foundation`.

## Review Focus

1. **One busy stripe holds the last units.** A second buyer must wait and then get the true answer, not "out of stock". Test in Task 4.
2. **The same product appears twice in one cart.** The lines are added together; no deadlock and no double hold. Test in Task 4.
3. **The server connects with a role that skips row security.** It must refuse to start. Test in Task 2.
4. **Two identical requests arrive at the same moment.** One runs; the other gets the same answer or a clear "in progress", never a second effect. Test in Task 3.
5. **A hold expires while it is being claimed.** Exactly one wins and stock adds up. Test in Task 4.

## Files

```
Cargo.toml  rust-toolchain.toml  deny.toml  scripts/check.sh  scripts/test-db.sh
.github/workflows/ci.yml
crates/ferrum-kernel/src/{lib,money,id,qty}.rs
crates/ferrum-db/src/{lib,db,directory,tenant_tx,idempotency,audit}.rs
crates/ferrum-db/migrations/{0001_directory,0002_platform,0003_stock}.sql
crates/ferrum-db/roles.sql
crates/ferrum-stock/src/{lib,escrow,hold}.rs
crates/ferrum-bench/src/main.rs
crates/ferrum-http/src/{lib,auth,error,stock}.rs
crates/ferrum/src/main.rs
```

Migrations sit in one crate so their order is global. Each schema still belongs to one module.

---

### Task 1: Workspace, money and identifiers

**Files:** Create the root files above, `scripts/*`, the CI workflow, and `crates/ferrum-kernel/**`. Tests sit beside the code.

**Interfaces — Produces:**

```rust
pub struct Currency(/* private */);           // INR, USD, EUR, GBP, AED, JPY, KWD
impl Currency { pub const INR: Self; pub fn parse(code: &str) -> Result<Self, MoneyError>; pub fn exponent(self) -> u8; }
pub struct Money { /* private: minor i64, currency */ }
impl Money {
    pub fn new(minor: i64, currency: Currency) -> Self;
    pub fn minor(self) -> i64;
    pub fn currency(self) -> Currency;
    pub fn checked_add(self, other: Self) -> Result<Self, MoneyError>;
    pub fn checked_sub(self, other: Self) -> Result<Self, MoneyError>;
    pub fn times(self, qty: Qty) -> Result<Self, MoneyError>;
    pub fn basis_points(self, bp: u32) -> Result<Self, MoneyError>; // half away from zero
    pub fn split(self, parts: std::num::NonZeroU32) -> Vec<Self>;   // larger shares first
}
pub enum MoneyError { UnknownCurrency, CurrencyMismatch, Overflow }
pub struct Qty(/* private NonZeroU32 */);      // 1..=1_000_000
impl Qty { pub fn new(n: u32) -> Option<Self>; pub fn get(self) -> u32; }
pub struct TenantId(pub Uuid);  // also VariantId, LocationId, HoldId; HoldId::generate() uses UUID v7
```

- [ ] **Step 1: Create the workspace** with the constraints above. `scripts/check.sh` runs `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo deny check` and `node design/check-contrast.mjs`. CI runs that script and the tests as two parallel jobs, with every action pinned to a commit SHA and `permissions: contents: read`. `deny.toml` allows only MIT, Apache-2.0, BSD-2/3-Clause, ISC, Unicode-3.0, Zlib and AGPL-3.0-only.
- [ ] **Step 2: Write the failing tests**

```rust
fn inr(m: i64) -> Money { Money::new(m, Currency::INR) }

#[test] fn gst_is_exact() { assert_eq!(inr(149_900).basis_points(1_800).unwrap(), inr(26_982)); }
#[test] fn half_rounds_away_from_zero() {
    assert_eq!(inr(5).basis_points(5_000).unwrap(), inr(3));
    assert_eq!(inr(-5).basis_points(5_000).unwrap(), inr(-3));
}
#[test] fn overflow_is_an_error() { assert_eq!(inr(i64::MAX).checked_add(inr(1)), Err(MoneyError::Overflow)); }
#[test] fn currencies_never_mix() {
    let usd = Money::new(1, Currency::parse("USD").unwrap());
    assert_eq!(inr(1).checked_add(usd), Err(MoneyError::CurrencyMismatch));
}
#[test] fn exponents() {
    assert_eq!(Currency::parse("JPY").unwrap().exponent(), 0);
    assert_eq!(Currency::parse("KWD").unwrap().exponent(), 3);
    assert_eq!(Currency::parse("inr"), Err(MoneyError::UnknownCurrency));
}
#[test] fn split_keeps_every_paisa() {
    let parts = inr(100).split(NonZeroU32::new(3).unwrap());
    assert_eq!(parts, vec![inr(34), inr(33), inr(33)]);
}
#[test] fn qty_bounds() { assert!(Qty::new(0).is_none()); assert!(Qty::new(1_000_001).is_none()); }
// proptest: for any i64 amount and 1..=500 parts, the shares sum to the amount and differ by at most 1.
```

- [ ] **Step 3: Run** `cargo test -p ferrum-kernel`. Expected: FAIL, types not found.
- [ ] **Step 4: Implement** the interface. Do percentage arithmetic in `i128`.
- [ ] **Step 5: Run** `cargo test -p ferrum-kernel && scripts/check.sh`. Expected: PASS.
- [ ] **Step 6: Commit** `feat: add workspace, money and identifiers`

---

### Task 2: Tenant isolation

**Files:** Create `crates/ferrum-db/**` except `idempotency.rs` and `0003_stock.sql`. Test: `crates/ferrum-db/tests/isolation.rs`, `tests/ui/forge_scope.rs`.

**Interfaces — Consumes:** `TenantId`. **Produces:**

```rust
pub struct Db;            // connects as ferrum_app
impl Db {
    pub async fn connect(url: &str, max: u32) -> Result<Self, DbError>;
    pub async fn resolve_key(&self, key: &str) -> Result<Option<Caller>, DbError>;
    pub async fn tenant_tx(&self, scope: &TenantScope, op: &'static str) -> Result<TenantTx, DbError>;
}
pub struct WorkerDb;      // connects as ferrum_worker
impl WorkerDb { pub async fn connect(url: &str) -> Result<Self, DbError>;
    pub async fn active_tenants(&self) -> Result<Vec<TenantScope>, DbError>;
    pub async fn tenant_tx(&self, scope: &TenantScope, op: &'static str) -> Result<TenantTx, DbError>; }
pub struct TenantScope { /* private */ }
impl TenantScope { pub fn tenant(&self) -> TenantId; }
pub struct Caller { pub scope: TenantScope, pub permissions: Vec<String> }
pub struct TenantTx { /* private */ }
impl TenantTx { pub fn tenant(&self) -> TenantId; pub fn conn(&mut self) -> &mut PgConnection; pub async fn commit(self) -> Result<(), DbError>; }
pub enum DbError { UnsafeRole(String), Busy, Sql(sqlx::Error) }   // Busy: lock_not_available (55P03)
pub struct Owner;         // connects as ferrum_owner
impl Owner { pub async fn connect(url: &str) -> Result<Self, DbError>; pub async fn migrate(&self) -> Result<(), DbError>;
    pub async fn create_tenant(&self, slug: &str) -> Result<TenantId, DbError>;
    pub async fn create_key(&self, tenant: TenantId, permissions: &[&str]) -> Result<String, DbError>; }
pub async fn audit(conn: &mut PgConnection) -> Result<Vec<String>, DbError>; // one line per rule broken
pub mod test_support { /* feature "test-support" only */
    pub struct TestDb { pub db: Db, pub worker: WorkerDb, pub owner: Owner }
    pub async fn fresh() -> TestDb;                       // a new, migrated database per test
    impl TestDb { pub async fn tenant(&self, slug: &str) -> TenantScope; } }
```

**Decisions**

- `roles.sql` creates `ferrum_owner`, `ferrum_app` and `ferrum_worker`: all login, none superuser, none `BYPASSRLS`. The owner owns every object; the other two get only the grants each migration lists.
- Schema `directory` holds `tenant(id, slug UNIQUE, cell DEFAULT 'c1', state)` and `api_key(id, tenant_id, key_hash bytea UNIQUE, permissions text[], revoked_at)`. The application role has no table access there. It may execute `directory.resolve_key(bytea)`; only the worker may execute `directory.active_tenants()`. Both are `SECURITY DEFINER` with `SET search_path = ''`, and `PUBLIC` loses execute.
- A key is `fe_` plus 32 random bytes in base64url. Only its SHA-256 is stored; the value is random, so a slow password hash adds nothing. A revoked key or a suspended tenant resolves to `None`.
- Schema `platform` holds the first tenant table, `setting(tenant_id, key, value jsonb)`.
- `connect` checks `rolsuper`, `rolbypassrls` and ownership of any Ferrum table, and returns `UnsafeRole` if any is true. `Owner` is used only by commands, never by the server.
- `tenant_tx` sets the tenant and the three time limits in one statement. On end it logs `op` and the time the connection was held.
- `audit` reads the catalog for every table with a `tenant_id` column outside `directory` and reports: row security not enabled or not forced, no policy, or a primary, unique or foreign key not led by `tenant_id`.

- [ ] **Step 1: Write the failing tests**

```rust
// a and b are two tenants; each has setting ('name', '"a"') or ('name', '"b"')
#[tokio::test] async fn a_tenant_sees_only_its_rows()            // count from a's TenantTx == 1 and the value is "a"
#[tokio::test] async fn writing_for_another_tenant_is_refused()  // INSERT with b's id inside a's tx: SQLSTATE 42501
#[tokio::test] async fn no_tenant_means_no_rows()                // raw ferrum_app connection: count == 0, no error
#[tokio::test] async fn a_reused_connection_forgets_the_tenant() // max = 1; commit a's tx; raw query on the pool: count == 0
#[tokio::test] async fn the_app_cannot_read_the_directory()      // SELECT from directory.api_key: 42501
#[tokio::test] async fn revoked_and_unknown_keys_resolve_to_none()
#[tokio::test] async fn server_refuses_owner_and_superuser()     // both give Err(DbError::UnsafeRole(_))
#[tokio::test] async fn shipped_schema_passes_the_audit()        // audit(..) == []
#[tokio::test] async fn audit_catches_a_bad_table()              // CREATE TABLE platform.bad(tenant_id uuid, code text UNIQUE)
                                                                 // -> reports missing RLS, missing policy and the unique key
#[test] fn scope_cannot_be_forged()                              // trybuild: `TenantScope { tenant }` does not compile
```

- [ ] **Step 2: Run** `scripts/test-db.sh cargo test -p ferrum-db`. The script starts the container, waits for `pg_isready`, exports the URLs, runs its arguments and removes the container on exit. Expected: FAIL, crate has no items.
- [ ] **Step 3: Write** `roles.sql` and migrations `0001` and `0002`, then implement the interface. sqlx 0.9 accepts only static SQL by default; keep it that way outside `test_support`.
- [ ] **Step 4: Run** the same command. Expected: PASS.
- [ ] **Step 5: Commit** `feat: isolate tenants in types and in the database`

---

### Task 3: Idempotent requests

**Files:** Create `crates/ferrum-db/src/idempotency.rs`; modify `0002_platform.sql` (not yet released). Test: `crates/ferrum-db/tests/idempotency.rs`.

**Interfaces — Consumes:** `TenantTx`, `DbError::Busy`. **Produces:**

```rust
pub struct IdempotencyKey(/* private */);
impl IdempotencyKey { pub fn parse(s: &str) -> Option<Self>; }     // 8..=128 visible ASCII characters
pub struct Stored { pub status: u16, pub body: serde_json::Value }
pub enum Begin { Fresh, Replay(Stored), Mismatch }
pub async fn begin(tx: &mut TenantTx, op: &'static str, key: &IdempotencyKey, request: &[u8]) -> Result<Begin, DbError>;
pub async fn finish(tx: &mut TenantTx, op: &'static str, key: &IdempotencyKey, stored: &Stored) -> Result<(), DbError>;
pub async fn purge(tx: &mut TenantTx, older_than: Duration) -> Result<u64, DbError>;
```

**Decisions:** Table `platform.idempotency` has primary key `(tenant_id, op, key)` and stores the SHA-256 of the request, never the request. `begin` uses `INSERT … ON CONFLICT DO NOTHING`, then reads the row if nothing was inserted. The effect, `begin` and `finish` share one transaction, so a failed request leaves no record and may be retried. A simultaneous duplicate waits for the first and returns `Busy` after 2 s.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test] async fn second_call_replays_the_first_answer()     // status 201 and an equal body
#[tokio::test] async fn same_key_other_body_is_a_mismatch()
#[tokio::test] async fn rollback_forgets_the_key()                 // begin, drop the tx, begin again -> Fresh
#[tokio::test] async fn tenants_and_operations_do_not_share_keys() // both -> Fresh
#[tokio::test] async fn simultaneous_duplicates_run_once()         // 20 tasks, one key; each Fresh inserts one marker row: exactly 1 row
#[tokio::test] async fn a_stuck_first_request_reports_busy()       // first tx held open: Err(DbError::Busy) after about 2 s
#[test] fn key_format()                                            // 7 characters, 129 characters and "a b c d e" are refused
```

- [ ] **Step 2: Run** `scripts/test-db.sh cargo test -p ferrum-db --test idempotency`. Expected: FAIL.
- [ ] **Step 3: Implement** the interface.
- [ ] **Step 4: Run** the same command. Expected: PASS.
- [ ] **Step 5: Commit** `feat: make repeated requests safe`

---

### Task 4: Striped stock escrow

> Replaced in Task 5, after the benchmark: see [the result](../research/stock-benchmark.md) and section 5 of the architecture.

**Files:** Create `crates/ferrum-stock/**` and `0003_stock.sql`. Test: `crates/ferrum-stock/tests/{escrow,races}.rs`.

**Interfaces — Consumes:** `TenantTx`, `Qty`, ids. **Produces:**

```rust
pub struct Line { pub variant: VariantId, pub location: LocationId, pub qty: Qty }
pub struct Level { pub received: i64, pub available: i64, pub held: i64, pub sold: i64 }
pub enum StockError { OutOfStock { variant: VariantId, location: LocationId }, EmptyCart, TooManyLines,
                      UnknownHold, HoldExpired, HoldClosed, Db(DbError) }
pub async fn receive(tx: &mut TenantTx, line: Line) -> Result<Level, StockError>;
pub async fn reserve(tx: &mut TenantTx, lines: &[Line], ttl: Duration) -> Result<HoldId, StockError>; // 1..=200 lines
pub async fn claim(tx: &mut TenantTx, hold: HoldId) -> Result<(), StockError>;    // called again: Ok
pub async fn release(tx: &mut TenantTx, hold: HoldId) -> Result<(), StockError>;  // called again: Ok
pub async fn expire_due(tx: &mut TenantTx, limit: i64) -> Result<u64, StockError>;
pub async fn level(tx: &mut TenantTx, variant: VariantId, location: LocationId) -> Result<Level, StockError>;
```

**Schema:** the three tables of spec section 5. `stripe` has `CHECK (available >= 0 AND held >= 0 AND sold >= 0 AND received = available + held + sold)`. `hold.state` is one of `held`, `claimed`, `released`, `expired`. Partial index on `hold(tenant_id, expires_at) WHERE state = 'held'`.

**Algorithm for `reserve`** (order matters; the tests cannot prove every interleaving):

1. Add together lines with the same variant and location. Sort by `(variant, location)`.
2. Insert the hold row.
3. For each line, fast path: `SELECT stripe_no … WHERE available >= $q LIMIT 1 FOR UPDATE SKIP LOCKED`. If a row returns, move `q` and insert one hold line.
4. Otherwise, slow path: `SELECT … ORDER BY stripe_no FOR UPDATE`, waiting for locks. If the sum is below `q`, return `OutOfStock`; the caller rolls back. Else take from the fullest stripes first, one hold line per stripe used.

An empty fast path never means "out of stock": stripes may be locked, or changed while being read. `claim`, `release` and `expire_due` lock hold rows first, then stripes in `(variant, location, stripe_no)` order across all holds in the batch. They change state only with `WHERE state = 'held'`; `claim` also needs `expires_at > clock_timestamp()`. `receive` creates 8 stripes on first use and spreads the quantity evenly, first stripes taking the remainder.

- [ ] **Step 1: Write the failing tests in `escrow.rs`**

```rust
#[tokio::test] async fn receive_reserve_claim_adds_up()   // receive 10, reserve 3, claim -> Level { received: 10, available: 7, held: 0, sold: 3 }
#[tokio::test] async fn release_and_expiry_return_stock()
#[tokio::test] async fn gathers_scattered_units()         // receive 8 (one per stripe), reserve 3 -> Ok, available 5
#[tokio::test] async fn repeated_product_is_merged()      // lines 2 + 3 of one variant, stock 5 -> Ok, held 5
#[tokio::test] async fn one_short_line_keeps_nothing()    // two lines, second short -> OutOfStock names it; after rollback the first is untouched
#[tokio::test] async fn claim_and_release_are_repeatable()// claim twice Ok; release after claim -> HoldClosed
#[tokio::test] async fn expired_hold_cannot_be_claimed()  // -> HoldExpired
#[tokio::test] async fn another_tenants_hold_is_unknown() // -> UnknownHold
#[tokio::test] async fn cart_limits()                     // 0 lines -> EmptyCart; 201 -> TooManyLines
```

- [ ] **Step 2: Write the failing tests in `races.rs`** (pool of 20 connections)

```rust
#[tokio::test] async fn two_hundred_buyers_hundred_units() // exactly 100 Ok and 100 OutOfStock; available 0, held 100
#[tokio::test] async fn busy_last_stripe_is_not_empty()    // stock 1, its stripe locked by an open tx; reserve waits; the tx rolls back -> Ok
#[tokio::test] async fn opposite_carts_do_not_deadlock()   // 200 tasks, half [A,B], half [B,A], ample stock: all Ok, no 40P01
#[tokio::test] async fn claim_and_expiry_have_one_winner() // 50 holds near expiry, claim and expire_due together: sold + available == received, held 0
// proptest, 64 cases of up to 40 random operations on 3 products:
//   after every step the Level equals a simple in-memory model
```

- [ ] **Step 3: Run** `scripts/test-db.sh cargo test -p ferrum-stock`. Expected: FAIL.
- [ ] **Step 4: Write** the migration and implement the interface.
- [ ] **Step 5: Run** the same command, then `races` ten times: `scripts/test-db.sh bash -c 'for i in $(seq 10); do cargo test -p ferrum-stock --test races || exit 1; done'`. Expected: PASS every time.
- [ ] **Step 6: Run** `scripts/test-db.sh cargo test -p ferrum-db shipped_schema_passes_the_audit`. Expected: PASS with the new tables.
- [ ] **Step 7: Commit** `feat: reserve stock without overselling`

---

### Task 5: Is striping actually better?

**Files:** Create `crates/ferrum-bench/**` and `docs/research/stock-benchmark.md`.

**Interfaces — Consumes:** `reserve`, `receive`. **Produces:** a command: `ferrum-bench --buyers 200 --seconds 5 --rounds 3`.

The program compares three ways to reserve one unit of one popular product: `counter` (one row, conditional update), `units` (one row per unit, `SKIP LOCKED`, a pool of 1,000 rows refilled in the same transaction when empty) and `stripes` (this design). All use the same pool of 20 connections, `TenantTx` and hold insert. It alternates strategies between rounds, runs about 45 seconds in total, and prints reservations per second, p50, p99, errors and units oversold.

**Decision rule, fixed before measuring:** keep `stripes` if its median throughput is at least that of `units` and its p99 is no worse. Otherwise implement the winner behind the same interface and update spec section 5.

- [ ] **Step 1: Write the failing test** `oversold_is_detected`: feed the report 101 reservations of 100 units; `oversold == 1` and the exit code is 1.
- [ ] **Step 2: Implement** the three strategies and the report. Alternative tables are created in the throwaway database only.
- [ ] **Step 3: Run** `scripts/test-db.sh cargo run --release -p ferrum-bench -- --buyers 200 --seconds 5 --rounds 3` when the server is quiet. Expected: three result lines, oversold 0 in each.
- [ ] **Step 4: Record** the hardware, limits, raw output and the decision. Say plainly whether the spec's 1,000 per second and 50 ms p99 were met; this server is smaller than the reference machine.
- [ ] **Step 5: Commit** `docs: record the stock benchmark and decision`

---

### Task 6: Server, worker and commands

**Files:** Create `crates/ferrum-http/**` and `crates/ferrum/**`. Test: `crates/ferrum-http/tests/api.rs`. Modify `README.md` (quick start).

**Interfaces — Consumes:** everything above. **Produces:** `pub fn router(db: Db) -> axum::Router` and the `ferrum` binary.

| Command | Role | Does |
|---|---|---|
| `ferrum migrate` | owner | Applies migrations, then runs `audit` and fails on any finding |
| `ferrum tenant create <slug>` | owner | Prints the tenant id |
| `ferrum key create <slug> --allow stock:read,stock:write` | owner | Prints the key once |
| `ferrum serve` | app | Listens on `127.0.0.1:7400` by default; finishes open requests on SIGTERM |
| `ferrum worker` | worker | Every 10 s, per tenant: expires holds, purges idempotency records older than 24 h |

Connection strings come from `FERRUM_OWNER_URL`, `FERRUM_APP_URL` and `FERRUM_WORKER_URL`, or from the same names ending in `_FILE`.

| Route | Permission | Success |
|---|---|---|
| `GET /health/live`, `GET /health/ready` | none | 200. Ready checks the database |
| `POST /v1/stock/receipts` | `stock:write` | 201, level |
| `POST /v1/stock/holds` | `stock:write` | 201, `{ hold_id, expires_at }`, 10 minutes |
| `DELETE /v1/stock/holds/{id}` | `stock:write` | 204 |
| `GET /v1/stock/levels/{variant}/{location}` | `stock:read` | 200, level |
| `GET /openapi.json` | none | 200 |

There is no public route to claim a hold; only the order module will do that. Errors are `application/problem+json` with a stable `code`, a sentence a developer can act on, and a request id, never SQL text. `DbError::Busy` becomes 409 with code `in_progress` and `Retry-After: 1`. Bodies are limited to 64 KB and unknown fields are refused.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test] async fn missing_and_bad_keys_get_401()       // identical bodies apart from the request id
#[tokio::test] async fn missing_permission_gets_403()
#[tokio::test] async fn other_tenants_hold_gets_404()        // same body as a hold that never existed
#[tokio::test] async fn post_without_idempotency_key_gets_400()
#[tokio::test] async fn replay_returns_the_same_hold()       // equal body; held went up once
#[tokio::test] async fn same_key_other_body_gets_409()       // code "idempotency_mismatch"
#[tokio::test] async fn unknown_field_gets_422()             // {"lines":[…],"price":1}
#[tokio::test] async fn oversized_body_gets_413()
#[tokio::test] async fn deeply_nested_json_gets_4xx()        // 10,000 "[" and the server still answers /health/live
#[tokio::test] async fn out_of_stock_gets_409_and_names_the_line()
#[tokio::test] async fn database_down_gives_ready_503_without_details()
```

- [ ] **Step 2: Run** `scripts/test-db.sh cargo test -p ferrum-http`. Expected: FAIL.
- [ ] **Step 3: Implement** the router, commands and worker loop. One tenant's failure in the worker is logged and does not stop the others.
- [ ] **Step 4: Run** `scripts/test-db.sh cargo test --workspace && scripts/check.sh`. Expected: PASS.
- [ ] **Step 5: Try it as a user would:** migrate, create two tenants and keys, receive 5 units, hold 2, read the level with each key. Expected: `available 3, held 2` for the first; zeros for the second. Put these exact commands in the README.
- [ ] **Step 6: Update** the threat model: beside T1, T2, T3, T4, T7 and T19 name the tests that prove them.
- [ ] **Step 7: Commit** `feat: serve the stock API`

---

## Left for later phases

Rate limits arrive with customer sign-in and checkout (Phases 2 and 3); until then the server listens only on localhost. The sealed journal arrives with orders, its first real content.
