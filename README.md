# Ferrum

An open-source commerce engine in Rust. Run it as a complete shop, host many shops from one installation, or load its modules into an app you already have.

> **Status: phase 1 of 8.** The foundation works: tenants kept apart, API keys, and stock that cannot be oversold, served over HTTP. **There is no working shop yet:** no products, prices, orders, payments or screens. Do not use it for real orders.

## Try it

You need Rust, `curl`, and Podman. With Docker, write `docker` for `podman`.

Start a throwaway database, with random passwords, and build Ferrum:

```sh
export FERRUM_ADMIN_PASSWORD=$(openssl rand -hex 16) FERRUM_PASSWORD=$(openssl rand -hex 16)
podman run -d --rm --name ferrum-try -e POSTGRES_PASSWORD="$FERRUM_ADMIN_PASSWORD" \
    -p 127.0.0.1:5433:5432 docker.io/library/postgres:18
until podman exec ferrum-try pg_isready -q -h 127.0.0.1 -U postgres; do sleep 1; done
podman exec -i ferrum-try psql -qU postgres < crates/ferrum-db/roles.sql
podman exec -i ferrum-try psql -qU postgres <<SQL
ALTER ROLE ferrum_owner PASSWORD '$FERRUM_PASSWORD';
ALTER ROLE ferrum_app PASSWORD '$FERRUM_PASSWORD';
ALTER ROLE ferrum_worker PASSWORD '$FERRUM_PASSWORD';
CREATE DATABASE ferrum OWNER ferrum_owner;
SQL
cargo build --release -p ferrum
```

Create the tables, two shops, and a key for each:

```sh
export FERRUM_OWNER_URL="postgres://ferrum_owner:$FERRUM_PASSWORD@127.0.0.1:5433/ferrum"
export FERRUM_APP_URL="postgres://ferrum_app:$FERRUM_PASSWORD@127.0.0.1:5433/ferrum"
export FERRUM_WORKER_URL="postgres://ferrum_worker:$FERRUM_PASSWORD@127.0.0.1:5433/ferrum"
target/release/ferrum migrate
target/release/ferrum tenant create north
target/release/ferrum tenant create south
NORTH=$(target/release/ferrum key create north --allow stock:read,stock:write)
SOUTH=$(target/release/ferrum key create south --allow stock:read)
```

Start the server, and the worker that returns expired holds:

```sh
target/release/ferrum serve 2> ferrum-serve.log &
target/release/ferrum worker 2> ferrum-worker.log &
sleep 2
```

Receive 5 units, set 2 aside for a buyer, and read the level with each key:

```sh
API=http://127.0.0.1:7400/v1/stock
VARIANT=0197a000-0000-7000-8000-000000000001
PLACE=0197a000-0000-7000-8000-000000000002
curl -sw '\n' "$API/receipts" -H "Authorization: Bearer $NORTH" -H 'Idempotency-Key: receipt-0001' \
    -d "{\"variant_id\":\"$VARIANT\",\"location_id\":\"$PLACE\",\"quantity\":5}"
curl -sw '\n' "$API/holds" -H "Authorization: Bearer $NORTH" -H 'Idempotency-Key: hold-0001' \
    -d "{\"lines\":[{\"variant_id\":\"$VARIANT\",\"location_id\":\"$PLACE\",\"quantity\":2}]}"
curl -sw '\n' "$API/levels/$VARIANT/$PLACE" -H "Authorization: Bearer $NORTH"
curl -sw '\n' "$API/levels/$VARIANT/$PLACE" -H "Authorization: Bearer $SOUTH"
```

The first shop has 3 available and 2 held. The second sees only zeros, because the stock is not its own. Repeat a `POST` with the same `Idempotency-Key`: the answer is the same and nothing happens twice.

The API describes itself at <http://127.0.0.1:7400/openapi.json>. When you are done, stop both programs and the database, which is then deleted:

```sh
kill %1 %2
podman stop ferrum-try
```

Ferrum has no TLS and no rate limits yet. Keep it on your own machine or behind a proxy that has both.

## The idea

People abandon carts and phone suppliers because they doubt the price, the total or the stock. In Ferrum, each of those promises carries a proof:

- **Price:** a signed quote listing every step behind the figure.
- **Discount:** compared with the lowest price of the past 30 days, from a history staff cannot edit.
- **Stock and delivery:** a live count and a dated estimate, or no claim at all.
- **Records:** orders and payments sealed in sequence, checkable without Ferrum.

## Workspaces

| Name | For |
|---|---|
| **Store** | Shoppers |
| **Desk** | Shop staff |
| **Trade** | Wholesale buyers and suppliers |
| **Console** | The platform operator |

## Design at a glance

- One Rust process with strict internal modules, and PostgreSQL. Few parts to run.
- Tenants separated four times: by credential, by type, by row security and by key.
- Four ways to embed: API, SDK, web elements and secure panels.
- Themes change the brand, never the honesty of a price.
- Built for Indian GST, consumer and privacy law first. Rates and rules are data, so other countries can follow.

## Read

| Document | Contents |
|---|---|
| [Research](docs/research/2026-12-21-landscape.md) | Other platforms, papers, laws, with sources |
| [Architecture](docs/specs/2026-12-21-ferrum-architecture.md) | Modules, tenancy, stock, price, payment, embedding |
| [Threat model](docs/security/threat-model.md) | Twenty threats and how each will be tested |
| [User research](docs/design/user-research.md) | Roles, evidence, interview plan |
| [Design system](docs/design/design-system.md) | Identity, tokens, components |
| [Roadmap](docs/plans/2026-12-21-roadmap.md) | Eight phases |
| [Phase 1 plan](docs/plans/2026-12-21-phase-1-foundation.md) | Foundation and stock |

To see the interface preview, clone the repository and open `design/preview/index.html` in a browser.

## Licence

The engine is [AGPL-3.0](LICENSE). Client libraries, embeddable elements and design files are [Apache-2.0](LICENSES/Apache-2.0.txt). A commercial licence is planned for those who cannot use the AGPL. [Details](LICENSING.md).
