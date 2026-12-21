# Ferrum

An open-source commerce engine in Rust. Run it as a complete shop, host many shops from one installation, or load its modules into an app you already have.

> **Status: design stage.** This repository holds research, architecture, a design system and a build plan. **There is no working shop yet.** Do not use it for real orders.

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
