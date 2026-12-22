// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, QueryRejection};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse as _, Response};
use lynerrum_catalog::{CatalogError, Category, ImportRow, LineError};
use lynerrum_db::{Db, TenantTx};
use lynerrum_kernel::VariantId;
use lynerrum_pricing::{PriceList, PricingError, Tier};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::with_path;
use crate::auth::{Auth, CATALOG_WRITE, PRICES_WRITE};
use crate::body::{idempotency_key, once, query, read};
use crate::problem::Problem;

/// More would not help anybody to repair the file.
const MAX_ERRORS: usize = 100;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportOptions {
    #[serde(default)]
    dry_run: bool,
}

/// How many products the file makes and changes. With an error on any line, nothing
/// is written.
#[derive(Debug, Default, Serialize, ToSchema)]
pub struct ImportResult {
    created: u32,
    updated: u32,
    errors: Vec<LineError>,
}

/// Creates and changes products from a CSV file: one line for each variant, lines
/// with the same `product_slug` are one product. See `lynerrum_catalog::read_csv` for
/// the columns. All or nothing.
#[utoipa::path(post, path = "/v1/imports/products", tag = "catalogue",
    request_body(content = String, content_type = "text/csv"),
    params(("dry_run" = Option<bool>, Query, description = "Checks the file and changes nothing. Needs no `Idempotency-Key`"), ("Idempotency-Key" = Option<String>, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "What was done, or with `dry_run` what would be", body = ImportResult),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["catalog:write"])))]
pub async fn products(
    State(db): State<Db>,
    auth: Auth,
    options: Result<Query<ImportOptions>, QueryRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "catalog.import";
    let scope = auth.require(CATALOG_WRITE)?;
    let ImportOptions { dry_run } = query(options)?;
    let key = idempotency_key(&headers);
    let key = if dry_run { None } else { Some(key?) };
    let body = read(body)?;
    let products = lynerrum_catalog::read_csv(&body)?;
    let prices = products
        .iter()
        .flatten()
        .any(|row| !matches!(row.price(2), Ok(None)));
    if prices {
        auth.require(PRICES_WRITE)?;
    }

    let mut tx = db.tenant_tx(scope, OP).await?;
    let Some(key) = key else {
        // Does everything, and leaves the transaction without keeping it.
        return Ok(Json(run(&mut tx, products).await?).into_response());
    };
    let mut errors = None;
    let answer = once(tx, OP, &key, &with_path(&OP, &body), async |tx| {
        let result = run(tx, products).await?;
        if result.errors.is_empty() {
            return Ok(result);
        }
        errors = Some(result);
        // Undoes the import and frees the key for the repaired file.
        Err(Problem::refused("import_errors", "Some lines have errors."))
    })
    .await;
    match errors {
        Some(result) => Ok(Json(ImportResult {
            created: 0,
            updated: 0,
            ..result
        })
        .into_response()),
        None => super::changed(answer),
    }
}

async fn run(
    tx: &mut TenantTx,
    mut products: Vec<Vec<ImportRow>>,
) -> Result<ImportResult, Problem> {
    let categories = lynerrum_catalog::categories(tx).await?;
    let base = lynerrum_pricing::base_list(tx).await?;
    let classes: Vec<String> = lynerrum_pricing::tax_classes(tx)
        .await?
        .into_iter()
        .map(|class| class.code)
        .collect();
    // Everybody who changes many products goes in one order, so that two imports at
    // once cannot wait for each other. New products lock nothing that exists.
    let mut known: BTreeMap<String, Uuid> = BTreeMap::new();
    for rows in &products {
        if let Some(first) = rows.first()
            && let Some(product) = lynerrum_catalog::product_by_slug(tx, first.slug()).await?
        {
            known.insert(first.slug().to_owned(), product.id);
        }
    }
    products.sort_by_key(|rows| rows.first().and_then(|row| known.get(row.slug()).copied()));

    let mut result = ImportResult::default();
    for rows in products {
        let Some(line) = rows.first().map(|row| row.line) else {
            continue;
        };
        let known = known.get(rows[0].slug()).copied();
        match one(tx, &rows, known, &categories, &classes, &base).await? {
            Ok(()) if known.is_some() => result.updated += 1,
            Ok(()) => result.created += 1,
            Err(error) => result.errors.push(LineError {
                line: if error.line == 0 { line } else { error.line },
                ..error
            }),
        }
        if result.errors.len() >= MAX_ERRORS {
            break;
        }
    }
    result.errors.sort_by_key(|error| error.line);
    Ok(result)
}

/// Writes one product and its prices. The outer error ends the import; the inner one
/// belongs to a line.
async fn one(
    tx: &mut TenantTx,
    rows: &[ImportRow],
    known: Option<Uuid>,
    categories: &[Category],
    classes: &[String],
    base: &PriceList,
) -> Result<Result<(), LineError>, Problem> {
    let exponent = base.currency()?.exponent();
    let mut prices = Vec::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        match row.price(exponent) {
            Ok(price) => prices.push(price),
            Err(error) => return Ok(Err(error)),
        }
        let twice = rows[..i]
            .iter()
            .any(|other| other.sku().eq_ignore_ascii_case(row.sku()));
        if twice {
            return Ok(Err(row.error("this SKU is there twice")));
        }
    }
    let stored = match known {
        Some(id) => Some(lynerrum_catalog::product(tx, id).await?),
        None => None,
    };
    let input = match ImportRow::product(rows, stored, categories) {
        Ok(input) => input,
        Err(error) => return Ok(Err(error)),
    };
    if !classes.contains(&input.tax_class) {
        return Ok(Err(rows[0].error(format!(
            "`tax_class` must be one of {}",
            classes.join(", ")
        ))));
    }
    let saved = match known {
        Some(id) => lynerrum_catalog::update_product(tx, id, &input).await,
        None => {
            crate::console::room(tx, lynerrum_tenancy::limits::Resource::Products, 1).await?;
            lynerrum_catalog::create_product(tx, &input).await
        }
    };
    let product = match saved {
        Ok(product) => product,
        // These are found before anything is written, so the import can go on and
        // find the other errors too.
        Err(
            error @ (CatalogError::Invalid(_)
            | CatalogError::SlugTaken(_)
            | CatalogError::SkuTaken(_)
            | CatalogError::UnknownCategory(_)
            | CatalogError::UnknownMedia(_)),
        ) => return Ok(Err(rows[0].error(error.to_string()))),
        Err(error) => return Err(error.into()),
    };
    for (row, price) in rows.iter().zip(prices) {
        let (Some(unit), Some(variant)) = (
            price,
            product
                .variants
                .iter()
                .find(|v| v.sku.eq_ignore_ascii_case(row.sku())),
        ) else {
            continue;
        };
        let tiers = [Tier {
            min_quantity: 1,
            unit,
        }];
        let set = lynerrum_pricing::set_tiers(tx, base.id, VariantId(variant.id), &tiers).await;
        match set {
            Ok(_) => {}
            Err(PricingError::Invalid(reason)) => return Ok(Err(row.error(reason))),
            Err(error) => return Err(error.into()),
        }
    }
    lynerrum_pricing::refresh_product(tx, product.id).await?;
    Ok(Ok(()))
}
