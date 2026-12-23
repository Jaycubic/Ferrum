# How fast search is with 5,000 products

Measured on 22 December 2026 on a shared build server, with PostgreSQL 18 limited to two processors, by the test `search_uses_its_indexes_in_a_large_shop` in `crates/lynerrum-catalog/tests/catalog.rs`. The table held two shops with 5,000 products each. Times are for the call from Rust to the database and back, 20 calls each, in a build without optimisation.

| Search | Median, ms | Worst, ms |
|---|---:|---:|
| All products, with facets | 129 | 1,020 |
| A word that is on every product, with facets | 121 | 144 |
| A word on one product | 1.1 | 1.3 |
| A mistyped word | 4.4 | 11.4 |

Why one call took a second is not known; other programs were running on the same server.

**What this says.** Finding is fast; counting is not. With thousands of hits most of the time goes into the facets and the order of the hits, not into reading the table. A shop with many more products than this needs its facets counted ahead or only for the first hits.

**Not measured yet:** whole requests, for the product page and for search. `measure_product_page_and_search` in `crates/lynerrum-http/tests/catalog.rs` does that:

```sh
scripts/test-db.sh cargo test --release -p lynerrum-http --test catalog -- --ignored --nocapture
```

An import of 1,000 products with two variants each took longer than the 20 seconds a request may last, so a file may have 500 lines. Whether 500 lines always fit is not measured yet either.
