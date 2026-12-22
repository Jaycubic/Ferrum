// SPDX-License-Identifier: AGPL-3.0-only
//! Search, through the one function in the database that may look past row
//! security. It takes the tenant from the transaction itself.

use std::collections::BTreeMap;

use lynerrum_db::TenantTx;
use serde::{Deserialize, Serialize};
use sqlx::types::Json;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{CatalogError, ProductState};

/// More words than anybody types.
const MAX_WORDS: usize = 200;
const MAX_FILTERS: usize = 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    /// Newest first when there are no words.
    Relevance,
    Price,
    PriceDown,
    #[default]
    New,
}

impl Sort {
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "relevance" => Self::Relevance,
            "price" => Self::Price,
            "-price" => Self::PriceDown,
            "new" => Self::New,
            _ => return None,
        })
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Relevance => "relevance",
            Self::Price => "price",
            Self::PriceDown => "-price",
            Self::New => "new",
        }
    }
}

/// What to look for. The default finds everything, newest first.
#[derive(Clone, Debug, Default)]
pub struct Query {
    pub words: Option<String>,
    /// Empty means any state.
    pub states: Vec<ProductState>,
    /// Only products with a price on the base list, as in the shop.
    pub priced: bool,
    /// Products in any of these. Include the categories inside them yourself: see
    /// [`crate::descendants`].
    pub categories: Option<Vec<Uuid>>,
    /// Any of these. Empty means all.
    pub brands: Vec<String>,
    /// Minor units of the base list's currency.
    pub min: Option<i64>,
    pub max: Option<i64>,
    /// Products with one of these variants: those in stock, for example.
    pub with_variants: Option<Vec<Uuid>>,
    /// Names and values. Two values of one name mean either; two names mean both.
    pub attributes: Vec<(String, String)>,
    pub sort: Sort,
    /// What [`Results::next`] was.
    pub after: Option<String>,
    /// 0 to 1,000.
    pub limit: usize,
    /// Counting facets takes time, so ask only when they are shown.
    pub facets: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FacetValue {
    pub value: String,
    pub count: i64,
}

/// A filter that would narrow the results. The one called `brand` is the brand; the
/// others are options and attributes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Facet {
    pub name: String,
    pub values: Vec<FacetValue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Results {
    pub ids: Vec<Uuid>,
    /// Pass it as [`Query::after`] with the same query to get the next page.
    pub next: Option<String>,
    /// On all pages together.
    pub total: i64,
    pub facets: Vec<Facet>,
}

#[derive(Deserialize)]
struct Item {
    id: Uuid,
    key: i64,
}

#[derive(Deserialize)]
struct Answer {
    items: Vec<Item>,
    total: i64,
    facets: Vec<Facet>,
}

pub async fn search(tx: &mut TenantTx, query: &Query) -> Result<Results, CatalogError> {
    let words = query.words.as_deref().map(str::trim);
    let words = words.filter(|words| !words.is_empty());
    if words.is_some_and(|w| w.chars().count() > MAX_WORDS || w.contains('\0')) {
        return Err(CatalogError::Invalid(format!(
            "`q` can have {MAX_WORDS} characters at most"
        )));
    }
    if query.attributes.len() + query.brands.len() > MAX_FILTERS {
        return Err(CatalogError::Invalid(format!(
            "`attr` can be given {MAX_FILTERS} times at most"
        )));
    }
    let after = query.after.as_deref().map(parse_cursor).transpose()?;
    let sort = match (query.sort, words) {
        (Sort::Relevance, None) => Sort::New,
        (sort, _) => sort,
    };
    let states: Vec<&str> = if query.states.is_empty() {
        ProductState::ALL.iter().map(|s| s.as_str()).collect()
    } else {
        query.states.iter().map(|s| s.as_str()).collect()
    };
    let mut tags: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (name, value) in &query.attributes {
        tags.entry(name)
            .or_default()
            .push(format!("{name}:{value}"));
    }
    let only = match &query.with_variants {
        Some(variants) => Some(products_with(tx, variants).await?),
        None => None,
    };
    let limit = query.limit.min(1_000);

    let Json(answer): Json<Answer> = sqlx::query_scalar(
        "SELECT catalog.search_products(
             $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)",
    )
    .bind(words)
    .bind(states)
    .bind(query.priced)
    .bind(&query.categories)
    .bind((!query.brands.is_empty()).then_some(&query.brands))
    .bind(query.min)
    .bind(query.max)
    .bind(only)
    .bind(Json(tags))
    .bind(sort.as_str())
    .bind(after.map(|(key, _)| key))
    .bind(after.map(|(_, id)| id))
    // One more than asked for tells whether there is another page.
    .bind(i32::try_from(limit + 1).unwrap_or(i32::MAX))
    .bind(query.facets)
    .fetch_one(tx.conn())
    .await?;

    let mut items = answer.items;
    let more = items.len() > limit;
    items.truncate(limit);
    let next = items
        .last()
        .filter(|_| more)
        .map(|last| format!("{}_{}", last.key, last.id));
    Ok(Results {
        ids: items.into_iter().map(|item| item.id).collect(),
        next,
        total: answer.total,
        facets: answer.facets,
    })
}

fn parse_cursor(cursor: &str) -> Result<(i64, Uuid), CatalogError> {
    cursor
        .split_once('_')
        .and_then(|(key, id)| Some((key.parse().ok()?, Uuid::parse_str(id).ok()?)))
        .ok_or_else(|| CatalogError::Invalid("`after` is not a cursor from this list".into()))
}

async fn products_with(tx: &mut TenantTx, variants: &[Uuid]) -> Result<Vec<Uuid>, CatalogError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT product_id FROM catalog.variant
         WHERE tenant_id = $1 AND id = ANY ($2) AND active AND NOT retired",
    )
    .bind(tenant)
    .bind(variants)
    .fetch_all(tx.conn())
    .await?)
}
