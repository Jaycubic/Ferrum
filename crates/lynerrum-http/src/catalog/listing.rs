// SPDX-License-Identifier: AGPL-3.0-only
//! What shoppers see. Each page takes a fixed number of queries, however many
//! products are on it.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, RawQuery, State};
use lynerrum_catalog::{Block, Facet, Media, ProductState, Query, Sort, VariantInfo};
use lynerrum_db::{Db, TenantTx};
use lynerrum_kernel::{Money, VariantId};
use lynerrum_pricing::BasePrice;
use serde::Serialize;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::body::{ids, limit};
use crate::problem::Problem;
use crate::shop::Shop;

const RELATED: usize = 8;

/// What buyers think of a product. Null until there are reviews.
#[derive(Clone, Copy, Debug, Serialize, ToSchema)]
pub struct Rating {
    /// 47 is 4.7 of 5.
    pub average_tenths: i64,
    pub count: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ProductCard {
    pub id: Uuid,
    pub slug: String,
    pub title: String,
    pub brand: Option<String>,
    image: Option<Media>,
    /// The price of the cheapest variant.
    from: Money,
    /// Of that variant.
    lowest_30_days: Option<Money>,
    in_stock: bool,
    pub rating: Option<Rating>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SearchResult {
    items: Vec<ProductCard>,
    next: Option<String>,
    /// On all pages together.
    total: i64,
    /// Counts beside a value ignore the filters on that same facet.
    facets: Vec<Facet>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PriceTier {
    pub min_quantity: u32,
    pub unit: Money,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Stock {
    pub available: i64,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    counted_at: OffsetDateTime,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ShopVariant {
    #[serde(flatten)]
    pub variant: lynerrum_catalog::Variant,
    pub price: Money,
    lowest_30_days: Option<Money>,
    tiers: Vec<PriceTier>,
    pub stock: Stock,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ShopProduct {
    pub id: Uuid,
    pub slug: String,
    pub title: String,
    pub brand: Option<String>,
    pub description: Vec<Block>,
    pub category_ids: Vec<Uuid>,
    #[schema(value_type = Vec<Vec<String>>)]
    attributes: Vec<(String, String)>,
    pub media: Vec<Media>,
    /// Those that can be bought, now or when they are back in stock.
    pub variants: Vec<ShopVariant>,
    hsn: Option<String>,
    tax_class: String,
    country_of_origin: Option<String>,
    maker: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    updated_at: OffsetDateTime,
    pub rating: Option<Rating>,
    related: Vec<ProductCard>,
}

/// Reads the part after `?` by hand, because `attr` can be there more than once.
async fn read_filter(tx: &mut TenantTx, raw: Option<&str>) -> Result<Option<Query>, Problem> {
    let bad = |name: &str| Problem::refused("invalid_query", format!("`{name}` does not fit."));
    let mut query = Query {
        states: vec![ProductState::Active],
        priced: true,
        sort: Sort::Relevance,
        limit: 50,
        facets: true,
        ..Query::default()
    };
    let mut seen = BTreeSet::new();
    let mut in_stock = false;
    for (name, value) in form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        if name != "attr" && !seen.insert(name.clone()) {
            return Err(bad(&name));
        }
        // A form sends its empty fields too.
        if value.is_empty() {
            continue;
        }
        let amount = || value.parse::<i64>().ok().filter(|amount| *amount >= 0);
        match name.as_ref() {
            "q" => query.words = Some(value.into_owned()),
            "category" => {
                let Some(category) = lynerrum_catalog::category_by_slug(tx, &value).await? else {
                    return Ok(None);
                };
                query.categories = Some(lynerrum_catalog::descendants(tx, &[category.id]).await?);
            }
            "brand" => query.brands.push(value.into_owned()),
            "min" => query.min = Some(amount().ok_or_else(|| bad("min"))?),
            "max" => query.max = Some(amount().ok_or_else(|| bad("max"))?),
            "in_stock" => in_stock = value.parse().map_err(|_| bad("in_stock"))?,
            "attr" => {
                let (name, value) = value.split_once(':').ok_or_else(|| bad("attr"))?;
                // Its facet is called `brand`, so a list of facets can be shown and
                // sent back without treating it apart.
                if name == "brand" {
                    query.brands.push(value.to_owned());
                } else {
                    query.attributes.push((name.to_owned(), value.to_owned()));
                }
            }
            "sort" => query.sort = Sort::parse(&value).ok_or_else(|| bad("sort"))?,
            "limit" => {
                let asked = value.parse().map_err(|_| bad("limit"))?;
                query.limit = usize::try_from(limit(Some(asked))?).unwrap_or(50);
            }
            "after" => query.after = Some(value.into_owned()),
            other => return Err(bad(other)),
        }
    }
    if in_stock {
        let stocked = lynerrum_stock::all_in_stock(tx).await?;
        query.with_variants = Some(stocked.into_iter().map(|v| v.0).collect());
    }
    Ok(Some(query))
}

/// Finds products. Prices in `min` and `max` are in minor units.
#[utoipa::path(get, path = "/shop/products", tag = "shop",
    params(
        ("q" = Option<String>, Query),
        ("category" = Option<String>, Query, description = "A slug. Includes the categories inside it"),
        ("brand" = Option<String>, Query),
        ("min" = Option<i64>, Query, description = "Lowest price, in minor units"),
        ("max" = Option<i64>, Query, description = "Highest price, in minor units"),
        ("in_stock" = Option<bool>, Query),
        ("attr" = Option<Vec<String>>, Query, description = "`Name:Value`. Two values of one name mean either; two names mean both"),
        ("sort" = Option<String>, Query, description = "`relevance`, `price`, `-price` or `new`"),
        ("limit" = Option<u32>, Query, description = "1 to 100, normally 50"),
        ("after" = Option<String>, Query, description = "`next` of the page before"),
    ),
    responses(
        (status = 200, description = "One page of results", body = SearchResult),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn products(
    State(db): State<Db>,
    shop: Shop,
    RawQuery(raw): RawQuery,
) -> Result<Json<SearchResult>, Problem> {
    let mut tx = db.tenant_tx(&shop.scope, "shop.search").await?;
    let query = read_filter(&mut tx, raw.as_deref()).await?;
    let query = query.ok_or_else(Problem::not_found)?;
    let found = lynerrum_catalog::search(&mut tx, &query).await?;
    let variants = sold(&mut tx, &found.ids).await?;
    let prices = lynerrum_pricing::base_prices(&mut tx, &variants).await?;
    let ids: Vec<VariantId> = variants.iter().map(|v| v.id).collect();
    let stocked = lynerrum_stock::in_stock(&mut tx, &ids).await?;
    let ratings = ratings(&mut tx, &found.ids).await?;
    Ok(Json(SearchResult {
        items: cards(&found.ids, &variants, &prices, &ratings, |id| {
            stocked.contains(&id)
        }),
        next: found.next,
        total: found.total,
        facets: found.facets,
    }))
}

/// The variants of these products that a shopper may see.
async fn sold(tx: &mut TenantTx, products: &[Uuid]) -> Result<Vec<VariantInfo>, Problem> {
    let mut variants = lynerrum_catalog::variants_of(tx, products).await?;
    variants.retain(|v| v.sold);
    Ok(variants)
}

async fn ratings(tx: &mut TenantTx, products: &[Uuid]) -> Result<BTreeMap<Uuid, Rating>, Problem> {
    let found = lynerrum_reviews::ratings(tx, products).await?;
    Ok(found
        .into_iter()
        .map(|(id, r)| {
            (
                id,
                Rating {
                    average_tenths: r.average_tenths,
                    count: r.count,
                },
            )
        })
        .collect())
}

/// Cards in the order of `ids`. A product that lost its last price a moment ago is
/// left out.
fn cards(
    ids: &[Uuid],
    variants: &[VariantInfo],
    prices: &BTreeMap<VariantId, BasePrice>,
    ratings: &BTreeMap<Uuid, Rating>,
    stocked: impl Fn(VariantId) -> bool,
) -> Vec<ProductCard> {
    ids.iter()
        .filter_map(|id| {
            let own = || variants.iter().filter(|v| v.product_id == *id);
            let (cheapest, price) = own()
                .filter_map(|v| Some((v, prices.get(&v.id)?)))
                .min_by_key(|(_, price)| price.unit.minor())?;
            Some(ProductCard {
                id: *id,
                slug: cheapest.product_slug.clone(),
                title: cheapest.product_title.clone(),
                brand: cheapest.brand.clone(),
                image: cheapest.image.clone(),
                from: price.unit,
                lowest_30_days: price.lowest_30_days,
                in_stock: own().any(|v| prices.contains_key(&v.id) && stocked(v.id)),
                rating: ratings.get(id).copied(),
            })
        })
        .collect()
}

/// One product with its prices, its stock at this moment, and others like it.
#[utoipa::path(get, path = "/shop/products/{slug}", tag = "shop",
    params(("slug" = String, Path)),
    responses(
        (status = 200, description = "The product", body = ShopProduct),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn product(
    State(db): State<Db>,
    shop: Shop,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<ShopProduct>, Problem> {
    let slug = ids(path)?;
    let mut tx = db.tenant_tx(&shop.scope, "shop.product").await?;
    let found = find_product(&mut tx, &slug).await?;
    found.map(Json).ok_or_else(Problem::not_found)
}

/// The same for the page of a product, which is made on the server.
pub async fn find_product(tx: &mut TenantTx, slug: &str) -> Result<Option<ShopProduct>, Problem> {
    let Some(product) = lynerrum_catalog::product_by_slug(tx, slug)
        .await?
        .filter(|product| product.state == ProductState::Active)
    else {
        return Ok(None);
    };
    let mut related = if product.category_ids.is_empty() {
        Vec::new()
    } else {
        let alike = Query {
            states: vec![ProductState::Active],
            priced: true,
            categories: Some(product.category_ids.clone()),
            // One of them may be this product.
            limit: RELATED + 1,
            ..Query::default()
        };
        lynerrum_catalog::search(tx, &alike).await?.ids
    };
    related.retain(|id| *id != product.id);
    related.truncate(RELATED);

    // All prices and all stock of the page at once.
    let mut shown = related.clone();
    shown.push(product.id);
    let variants = sold(tx, &shown).await?;
    let prices = lynerrum_pricing::base_prices(tx, &variants).await?;
    let own: Vec<VariantId> = variants
        .iter()
        .filter(|v| v.product_id == product.id)
        .map(|v| v.id)
        .collect();
    let others: Vec<VariantId> = variants
        .iter()
        .filter(|v| v.product_id != product.id)
        .map(|v| v.id)
        .collect();
    let ratings = ratings(tx, &shown).await?;
    let counted_at = lynerrum_pricing::now(tx).await?;
    let available = lynerrum_stock::available(tx, &own).await?;
    let stocked = if others.is_empty() {
        BTreeSet::new()
    } else {
        lynerrum_stock::in_stock(tx, &others).await?
    };

    let sellable: Vec<ShopVariant> = product
        .variants
        .into_iter()
        .filter(|v| v.active)
        .filter_map(|variant| {
            let id = VariantId(variant.id);
            let price = prices.get(&id)?;
            Some(ShopVariant {
                variant,
                price: price.unit,
                lowest_30_days: price.lowest_30_days,
                tiers: price
                    .tiers
                    .iter()
                    .map(|&(min_quantity, unit)| PriceTier { min_quantity, unit })
                    .collect(),
                stock: Stock {
                    available: available.get(&id).copied().unwrap_or(0),
                    counted_at,
                },
            })
        })
        .collect();
    if sellable.is_empty() {
        return Ok(None);
    }
    Ok(Some(ShopProduct {
        id: product.id,
        slug: product.slug,
        title: product.title,
        brand: product.brand,
        description: product.description,
        category_ids: product.category_ids,
        attributes: product.attributes,
        media: product.media,
        variants: sellable,
        hsn: product.hsn,
        tax_class: product.tax_class,
        country_of_origin: product.country_of_origin,
        maker: product.maker,
        updated_at: product.updated_at,
        rating: ratings.get(&product.id).copied(),
        related: cards(&related, &variants, &prices, &ratings, |id| {
            stocked.contains(&id)
        }),
    }))
}
