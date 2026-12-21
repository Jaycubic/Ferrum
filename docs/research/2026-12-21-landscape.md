# Research: what exists, what breaks, what is worth building

Date: 2026-12-21. Method: desk research (engineering posts, official docs, papers, repositories). No interviews have been done yet; section 7 lists what still needs real people.

Each claim is marked **[P]** when the primary source was read, or **[S]** when it rests on a search summary or secondary source and should be re-checked before anyone relies on it.

## 1. Is there already a Rust commerce platform?

Yes, several, so "the first" is not a claim Ferrum can make. All are young and none has wide adoption (GitHub API, 2026-12-21) **[P]**.

| Project | Created | Stars | Licence | What it is |
|---|---|---|---|---|
| [rcommerce-core](https://github.com/PDG-Global/rcommerce-core) | Jul 2026 | 24 | AGPL-3.0 | Headless API and CLI |
| [ecommerce-platform](https://github.com/MatCer/ecommerce-platform) | – | – | not checked | Multi-tenant SaaS for Czech and Slovak shops; the closest in design |
| [ferroshop](https://github.com/Sh1su/ferroshop) | Oct 2026 | 0 | MIT | Port of Shopware 6 |
| [RustCraft](https://github.com/MrJSA/RustCraft) | Oct 2026 | 3 | not detected | Single self-hosted shop |
| [kaimoru](https://github.com/BasnetStafan/kaimoru) | Nov 2026 | 1 | Apache-2.0 | Shop for the Japanese market |
| [hyperswitch](https://github.com/juspay/hyperswitch) | Oct 2022 | – | Apache-2.0 | Payments switch, not a shop. Mature, and usable by Ferrum |

**The open gap:** a multi-tenant, embeddable commerce engine with retail and wholesale in one model, built for Indian law. That is the claim to earn.

## 2. Open-source platforms

| Platform | Strength to learn from | Weakness to avoid |
|---|---|---|
| **Medusa** (TypeScript, 37.8k stars) | Independent commerce modules; workflows with compensation steps | Its own blog says it [does not provide multi-tenancy natively](https://medusajs.com/blog/multi-tenant-rigby/) **[S]**. Enterprise parts now sit under a separate licence **[P]** |
| **Saleor** (Python, 23.7k) | Strict API-first design; [channels](https://docs.saleor.io/developer/channels/overview) for region and currency | Channels are not tenants; needs several services to run **[S]** |
| **Vendure** (TypeScript, 8.7k) | [Channel per tenant](https://docs.vendure.io/current/core/core-concepts/channels); clean plugin model | Isolation is an application-level filter. GPLv3 or commercial **[P]** |
| **Spree** (Ruby, 15.9k) | Covers B2B, marketplace and retail | Long inheritance from a single-store design |
| **Magento** (PHP, 12.3k) | Deepest catalogue and B2B feature set | [SessionReaper](https://sansec.io/research/sessionreaper) (CVE-2025-54236): nested API input was deserialised into arbitrary types, giving account takeover and code execution **[S]** |
| **WooCommerce** (PHP, 10.6k) | Reach and ecosystem | Orders were stored as generic key-value rows; moving to [real tables](https://developer.woocommerce.com/2023/03/17/performance-benchmarking-for-woocommerce-hpos/) made inserts about 5x faster **[S]**. Plugins run with full trust: about [91% of WordPress vulnerabilities in 2025 were in plugins](https://patchstack.com/whitepaper/state-of-wordpress-security-in-2026/) **[S]** |
| **Bagisto** (PHP, 28.6k), **EverShop** (TypeScript, 10.6k) | Fast to start | Not studied in depth |

## 3. Closed platforms

**Shopify.** A modular monolith, chosen over microservices so that boundaries are enforced in code ([Packwerk](https://shopify.engineering/enforcing-modularity-rails-apps-packwerk)) **[S]**. Shops live in pods, each with its own database, so one failure stays small **[S]**. Third-party logic runs as sandboxed WebAssembly ([Functions](https://shopify.dev/docs/apps/build/functions/programming-languages)); the older script system was switched off on 30 June 2026 **[S]**.

The most useful source is Shopify's 2026 post on [stock reservations](https://shopify.engineering/scaling-inventory-reservations) **[P]**:

- Redis held reservations and MySQL held the stock ledger. The claim step could not be atomic, so stock was oversold and undersold.
- A single row with a quantity could not take the contention. They use one row per unit, capped at 1,000 per item and location, taken with `SKIP LOCKED`.
- The final limit was **database connections held too long by other checkout code**, not CPU and not the reservation query.
- Peak on Black Friday 2025 was $5.1M in sales per minute, with writer CPU under 50% in high-volume flash sales.

**Stripe.** [Idempotency keys](https://stripe.com/blog/idempotency) on every mutating call and an [immutable double-entry ledger](https://stripe.dev/blog/ledger-stripe-system-for-tracking-and-validating-money-movement) **[S]**. Its [Appearance API](https://docs.stripe.com/elements/appearance-api) lets a host restyle a sensitive widget through named variables and an allowlist, never raw CSS **[P]**. This is the model for Ferrum themes.

**Amazon / AWS.** [Cells](https://docs.aws.amazon.com/wellarchitected/latest/reliability-pillar/rel_fault_isolation_use_bulkhead.html) and [shuffle sharding](https://aws.amazon.com/builders-library/workload-isolation-using-shuffle-sharding) limit how many customers one fault can reach **[S]**. Amazon's retail source is not public; only its public behaviour and AWS writing can be studied.

## 4. Research papers

| Paper | Finding | What Ferrum does |
|---|---|---|
| O'Neil, [The Escrow Transactional Method](https://www.cs.umb.edu/~poneil/EscrowTM.pdf), TODS 1986 **[S]** | A hot counter can be split into reserved portions, so nobody holds one lock to commit | Striped stock, our first design; [measured and replaced](stock-benchmark.md) |
| Warszawski and Bailis, [ACIDRain](https://blog.acolyer.org/2017/08/07/acidrain-concurrency-related-attacks-on-database-backed-web-applications/), SIGMOD 2017 **[S]** | 22 vulnerabilities in 12 popular self-hosted shops: concurrent requests overspent gift cards and corrupted stock | Concurrency attacks are part of the test suite |
| Tang et al., [Ad Hoc Transactions](https://ipads.se.sjtu.edu.cn/_media/publications/concerto-sigmod22.pdf), SIGMOD 2022 **[S]** | 91 hand-made locks in 8 applications; 53 had concurrency bugs, 28 of them severe | No hand-made locks in business code. Database constraints and one transaction helper |
| Laigner et al., [Online Marketplace](https://arxiv.org/abs/2403.12605), SIGMOD 2025 **[S]** | Splitting a marketplace into microservices: eventual consistency was fastest but broke all-or-nothing orders; distributed transactions cost a lot; no platform met every need | Checkout stays in one process and one transaction |

## 5. PostgreSQL facts that shape the design

From the PostgreSQL documentation on [row security](https://www.postgresql.org/docs/current/ddl-rowsecurity.html) and [privileges](https://www.postgresql.org/docs/current/rules-privileges.html) **[P]**:

1. Superusers, `BYPASSRLS` roles and normally table owners skip row security. The application must connect as none of them, and tables need `FORCE ROW LEVEL SECURITY`.
2. Unique and foreign-key checks always bypass row security. Keys that omit the tenant can reveal that another tenant's row exists.
3. An index cannot be used under row security if the operator's function is not marked `LEAKPROOF`. This can quietly turn a search into a full scan, so it must be tested.
4. `TRUNCATE` ignores row security.

## 6. What users need (published studies)

**Shoppers** ([Baymard](https://baymard.com/blog/cart-abandonment-rate), 50 studies) **[P]**. Average cart abandonment is 70.22%. Excluding people who were only browsing, the reasons were:

| Reason | Share |
|---|---|
| Extra costs too high | 40% |
| Delivery too slow | 20% |
| Did not trust the site with card details | 19% |
| Forced to create an account | 18% |
| Checkout too long | 17% |
| Site errors | 17% |
| Could not see the total up front | 12% |

[Product lists](https://baymard.com/research-articles/current-state-product-list-and-filtering) rate "poor" to "mediocre" on 78% of mobile sites; 67% do not show price per unit when pack sizes vary **[P]**. [Checkouts](https://baymard.com/blog/current-state-of-checkout-ux): 32% of test participants missed a required field when only optional fields were marked, and 48% of sites show delivery speed instead of a date **[P]**.

**Wholesale buyers** ([Baymard, December 2026](https://baymard.com/research-articles/b2b-quantitative-ux-insights-2026), 1,061 US buyers) **[P]**. 94% have used a manual workaround: 53% call or email to confirm price or stock, 43% keep their own spreadsheets, 36% retype an old order. 58% prefer to serve themselves.

**The common thread is doubt.** Shoppers doubt the total and the site. Wholesale buyers doubt the price and the stock so much that they phone. That is the problem Ferrum is built around.

## 7. Limits of this research

- The shopper and wholesale data is from the US. Indian buyers (UPI, cash on delivery, low-end phones, regional languages) may differ. Plan: 5 to 8 interviews each with shoppers, shop owners and wholesale buyers before Phase 4 screens are final, then usability tests with 5 people per round.
- Items marked **[S]** were not read in full.
- No competitor was benchmarked. This document makes no speed comparison.

## 8. Indian law with a date attached

- **Consumer Protection (E-Commerce) Amendment Rules 2026**, in force **1 January 2027** ([Argus Partners](https://www.argus-p.com/updates/updates/overview-of-the-consumer-protection-e-commerce-amendment-rules-2026/)) **[S]**: a discount must show the lowest price of the past 30 days; a yearly dark-pattern self-audit with a displayed certificate; ranking parameters disclosed; sponsored listings labelled; importer and country of origin shown; seller name on invoices as large as the platform's. The summary mentions no small-business exemption.
- **DPDP Rules 2025**: full compliance reported as due 13 May 2027; one year of logs; three-year inactivity erasure for e-commerce entities above 2 crore users, with 48 hours' notice **[S]**.
- **GST**: B2B e-invoicing applies above ₹5 crore turnover according to several 2026 guides **[S]**. One result said ₹2 crore; nothing else supported it. The section 52 TCS rate was not confirmed. Rates and thresholds must therefore be dated data, never constants.
- **PCI DSS 4.0.1**: a shop using hosted payment fields must still confirm its site is not open to script attacks ([PCI SSC FAQ 1588](https://www.pcisecuritystandards.org/faqs/1588/)) **[S]**.

A lawyer and a chartered accountant must confirm these before launch.
