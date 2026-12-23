# Contributing

Issues are welcome: a bug with the steps that show it, a mistake in the [architecture](docs/architecture.md) or the [threat model](docs/security/threat-model.md), or a need that Lynerrum does not meet. Never report a vulnerability in an issue: see [SECURITY.md](SECURITY.md).

Tasks that are ready to take are labelled [good first issue](https://github.com/Jaycubic/lynerrum/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22) or [help wanted](https://github.com/Jaycubic/lynerrum/issues?q=is%3Aissue+is%3Aopen+label%3A%22help+wanted%22). Comment on one before you start, so that two people do not do the same work.

**Your work and its licence.** There is no agreement to sign. You keep the copyright in what you write, and by opening a pull request you offer it under the licence of the part you change, as [LICENSING.md](LICENSING.md) lists. Submit only work that you have the right to share.

## Set up

On Linux you need:

- Rust through `rustup`; `rust-toolchain.toml` picks the version,
- Podman for the test database (for Docker, set `LYNERRUM_CONTAINER_ENGINE=docker`),
- Node 24 for the web pages, elements and design check,
- `cargo-deny` and Python 3 for the checks,
- `psql`, `jq`, `curl` and `openssl` to run the whole program in tests.

The [README](README.md#quick-start) shows how to run a shop with invented data. To work on the web pages alone, no database is needed: `cd web && npm ci --ignore-scripts && npm run dev` uses a mock server.

## Test

```sh
scripts/check.sh                                       # format, clippy, licences of dependencies, colour contrast
scripts/test-db.sh cargo test --workspace --locked     # all Rust tests, on a throwaway PostgreSQL 18
scripts/check-modules.sh                               # each module names only its own tables
scripts/check-licences.sh                              # each source file names its licence
scripts/check-migrations.sh                            # no migration on main was changed
```

While you work, test one crate: `scripts/test-db.sh cargo test -p lynerrum-orders`.

For the web pages and elements:

```sh
(cd elements && npm ci --ignore-scripts && npm run check)
cd web
npm ci --ignore-scripts
npm run check                       # types, lint, unit tests, build, size limits
npx playwright install --with-deps chromium
ELEMENTS_BUILT=1 npm run e2e        # journeys and accessibility, on a phone and a desktop
```

If you change `clients/ts`, run `npm install --ignore-scripts --no-package-lock && npm run check` there too: it has no lockfile yet.

If you change sign-in, permissions, payments or anything a stranger can reach, also run the attacks:

```sh
cargo build --release --locked -p lynerrum
scripts/with-lynerrum.sh python3 scripts/attack/run.py
```

Continuous integration runs these on every pull request, with security and performance checks ([what they cover](docs/security/ci.md)).

## Module rules

Read [the architecture](docs/architecture.md) first.

- A module's tables are named only in its own crate. Others call its Rust functions.
- Database functions take `&mut TenantTx`. SQL is static text with bound parameters.
- A tenant table has `tenant_id` first in every key, forced row security, and only the grants it needs.
- `lynerrum-http` holds routes and limits, not business rules. Each route has a permission check and an OpenAPI entry, refuses unknown fields and limits sizes.
- `clients/ts/src/contract.ts` describes every route. Change it with the server.
- State changes are conditional updates. Follow the lock order written at the top of the module's `lib.rs`.
- No network call inside a transaction.
- `unsafe` is forbidden; `unwrap`, `expect` and `panic!` are denied outside tests.
- Personal data is sealed, and never goes into logs, errors or the journal.

## Rules for all changes

1. Write the test first and see it fail.
2. Every new table and route is tested with two tenants, without a login and without the permission.
3. Money is whole minor units. No floating point.
4. Never edit a migration that is on `main`. Add a new one.
5. No secrets, real names or real orders in code, tests, screenshots or issues.
6. Performance claims come with the command, the machine and the raw result.
7. Do not paste code from other projects, whatever their licence, without asking first.
8. A new dependency must be maintained and MIT, Apache-2.0, BSD, ISC, Zlib or Unicode licensed.

## Open a pull request

1. Fork the repository and make a branch from `main`.
2. Keep the change to one subject. Commit messages start with what they are, such as `fix:`, `feat:`, `test:` or `docs:`.
3. Run the checks above that apply to your change.
4. Open the pull request and fill in its checklist. Say which issue it closes and how you tested it.

Be kind and specific. Criticise the work, not the person. Maintainers may remove comments that are abusive.
