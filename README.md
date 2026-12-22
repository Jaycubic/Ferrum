# Lynerrum

Lynerrum is a self-hosted e-commerce platform written in Rust. One installation can run a single shop or many separate ones. It has a storefront, a shop admin, a workspace for business buyers and suppliers, and a console for the person who runs the platform, and it can be embedded in another site through an API and web elements.

It is built first for shops in India: GST invoices, delivery by pincode, and prices in rupees. The interface is in English and a shop's day follows Indian time.

**Status: not yet run in production, and no version has been released.** Read [Status](#status) before you decide to use it.

## What it does today

| Workspace | Address | For | What is there |
|---|---|---|---|
| Store | `/` | Shoppers | Categories and search, cart and checkout, coupons, delivery dates by pincode, order tracking, returns, reviews from buyers whose order arrived |
| Desk | `/desk` | Shop staff | Products with CSV import, stock by location, price lists and promotions, orders, shipments, returns and refunds, customers, reports, CSV exports, shop settings |
| Trade | `/trade-desk` | Business buyers and suppliers | Contract prices, order by typing or pasting a list, approvals, credit and statements; suppliers see the orders they must send |
| Console | `/operator` | Platform operator | Open and close shops, plans and limits, web addresses, health, export of a shop's data |

- **Payment:** Razorpay, cash on delivery, credit account for business buyers, and a test method. The Razorpay code has been tried only against a stand-in in the tests, not with live keys.
- **Prices that can be checked:** every quote lists the steps to its total and is signed. A "lowest price of the past 30 days" comes from a history that staff cannot edit.
- **Stock:** buyers cannot be sold the same unit twice, including when many pay at once.
- **Records:** order and payment events are sealed in a signed chain that `lynerrum verify` checks.
- **Extensions:** a shop can add its own discount, delivery or order rules as a sandboxed WebAssembly module ([how](docs/extensions.md)).
- **Integration:** an HTTP API described at `/openapi.json`, webhooks, and a [TypeScript client](clients/ts/README.md).

## Quick start

This runs two invented shops on your own machine, from source. It is for trying Lynerrum, not for selling. To set up a server, follow [Install](docs/operations/install.md).

You need Linux, Git, Rust (the version in `rust-toolchain.toml` is fetched by `rustup`), Node 24, Podman and `openssl`. With Docker, write `docker` for `podman`.

```sh
git clone https://github.com/Jaycubic/lynerrum && cd lynerrum
cargo build --release --locked -p lynerrum
(cd web && npm ci --ignore-scripts && npm run build)
(cd elements && npm ci --ignore-scripts && npm run build)
mkdir -p web/dist/elements && cp elements/dist/lynerrum-elements.js web/dist/elements/
```

Start a throwaway database with a random password:

```sh
export DB_PASSWORD=$(openssl rand -hex 16)
podman run -d --rm --name lynerrum-try -e POSTGRES_PASSWORD="$DB_PASSWORD" \
    -p 127.0.0.1:5433:5432 docker.io/library/postgres:18
until podman exec lynerrum-try pg_isready -q -h 127.0.0.1 -U postgres; do sleep 1; done
podman exec -i lynerrum-try psql -qU postgres < crates/lynerrum-db/roles.sql
podman exec -i lynerrum-try psql -qU postgres <<SQL
ALTER ROLE lynerrum_owner PASSWORD '$DB_PASSWORD';
ALTER ROLE lynerrum_app PASSWORD '$DB_PASSWORD';
ALTER ROLE lynerrum_worker PASSWORD '$DB_PASSWORD';
ALTER ROLE lynerrum_console PASSWORD '$DB_PASSWORD';
CREATE DATABASE lynerrum OWNER lynerrum_owner;
SQL
```

Create the tables and the demo shops, then start the server and the worker:

```sh
db() { echo "postgres://lynerrum_$1:$DB_PASSWORD@127.0.0.1:5433/lynerrum"; }
export LYNERRUM_OWNER_URL=$(db owner) LYNERRUM_APP_URL=$(db app)
export LYNERRUM_WORKER_URL=$(db worker) LYNERRUM_CONSOLE_URL=$(db console)
export LYNERRUM_CONSOLE_HOSTS=console.localhost
export LYNERRUM_MASTER_KEY=$(openssl rand -hex 32)
target/release/lynerrum migrate
target/release/lynerrum demo --yes-this-is-not-production > demo.json
LYNERRUM_MAIL=log-dev-only target/release/lynerrum worker 2> worker.log &
target/release/lynerrum serve --insecure-cookies --web web/dist
```

Open <http://north.localhost:7400> for the shop, `/desk` and `/trade-desk` on the same address, and <http://console.localhost:7400/operator> for the console. `demo.json` holds the invented accounts and passwords ([format](docs/operations/demo-data.md)). Shoppers and business buyers sign in with a code, which appears in `worker.log`.

To stop, press Ctrl+C, then run `kill %1; podman stop lynerrum-try` and delete `demo.json` and `worker.log`. The database is deleted with its container.

## Embed it in another site

| Way | What the other site does |
|---|---|
| API | Its server calls `/v1` with an API key, which never reaches a browser |
| Elements | Its pages use `<lynerrum-product>`, `<lynerrum-price>` and `<lynerrum-cart>` with a short-lived token ([elements](elements/README.md)) |
| Panels | It shows Desk or Trade in a frame, and can sign its own users in |

Only origins that the shop lists are accepted. See [Embedding](docs/embedding.md).

## Security

- A tenant is taken from the key, session or host name, and the database's row security keeps tenants apart even if the code makes a mistake.
- Personal data and secrets are encrypted with keys for each tenant, derived from a master key kept outside the database.
- The server computes prices, and only the payment gateway can say that an online payment happened.
- The tests include a suite of attacks against a running server.

None of this has been checked by anyone independent. The [threat model](docs/security/threat-model.md) lists the threats, the tests and the known limits, and [SECURITY.md](SECURITY.md) says how to report a vulnerability in private.

## Status

Lynerrum has not been run in production. There is no released version and no published image yet. Before real orders, whoever operates it has to arrange at least:

- live payment keys and a contract with the payment provider,
- a review of tax (GST) and legal duties,
- an independent penetration test.

The full list is in [Before the first real order](docs/operations/go-live.md). Also see [backup and restore](docs/operations/backup-and-restore.md), [upgrade](docs/operations/upgrade.md), [monitoring](docs/operations/monitoring.md), [incidents](docs/operations/incident-response.md) and the [operator's console](docs/operations/console.md).

## Contribute

Start with [CONTRIBUTING.md](CONTRIBUTING.md) and the [architecture](docs/architecture.md). Open tasks:

- [good first issue](https://github.com/Jaycubic/lynerrum/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22): small and contained
- [help wanted](https://github.com/Jaycubic/lynerrum/issues?q=is%3Aissue+is%3Aopen+label%3A%22help+wanted%22): larger

There is no agreement to sign. You keep the copyright in your work, and it is published under the licence of the part you change.

## Licence

The engine and its web pages are [AGPL-3.0-only](LICENSE). The client library, the web elements, the design files and the examples are [Apache-2.0](LICENSES/Apache-2.0.txt). See [LICENSING.md](LICENSING.md).
