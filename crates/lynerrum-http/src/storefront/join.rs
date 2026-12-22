// SPDX-License-Identifier: AGPL-3.0-only
//! The only places where shop pages need other modules.

use std::collections::HashMap;

use lynerrum_catalog::{Block, ProductState, Query, Sort};
use lynerrum_db::TenantTx;
use lynerrum_storefront::{Offer, ProductHead};
use serde_json::Value;
use uuid::Uuid;

use super::{Category, Media};
use crate::catalog::find_product;
use crate::problem::Problem;

/// Most products in a sitemap. The format allows 50,000 addresses.
pub const MAX_SITEMAP: usize = 45_000;

#[derive(Default)]
pub struct Catalogue {
    pub categories: Vec<Category>,
    pub media: HashMap<Uuid, Media>,
}

/// All categories in their order, and those of the named pictures that exist.
pub async fn catalogue(tx: &mut TenantTx, media: &[Uuid]) -> Result<Catalogue, Problem> {
    let categories = lynerrum_catalog::categories(tx)
        .await?
        .into_iter()
        .map(|category| Category {
            id: category.id,
            parent_id: category.parent_id,
            name: category.name,
            slug: category.slug,
            position: category.position,
        })
        .collect();
    let pictures = if media.is_empty() {
        Vec::new()
    } else {
        lynerrum_catalog::media(tx, media).await?
    };
    let media = pictures
        .into_iter()
        .map(|picture| {
            let shown = Media {
                id: picture.id,
                url: picture.url,
                alt: picture.alt,
                width: picture.width.unsigned_abs(),
                height: picture.height.unsigned_abs(),
            };
            (picture.id, shown)
        })
        .collect();
    Ok(Catalogue { categories, media })
}

pub struct ProductPage {
    pub head: ProductHead,
    /// The description as plain text.
    pub description: Option<String>,
    /// Name and slug of the category to show above it.
    pub category: Option<(String, String)>,
    /// The `ShopProduct` that `GET /shop/products/{slug}` would answer.
    pub data: Value,
}

/// A product that can be bought, or `None`, which makes the page a 404.
pub async fn product(tx: &mut TenantTx, slug: &str) -> Result<Option<ProductPage>, Problem> {
    let Some(product) = find_product(tx, slug).await? else {
        return Ok(None);
    };
    let categories = lynerrum_catalog::categories(tx).await?;
    let category = product
        .category_ids
        .iter()
        .find_map(|id| categories.iter().find(|category| category.id == *id))
        .map(|category| (category.name.clone(), category.slug.clone()));
    let prices = || product.variants.iter().map(|variant| variant.price);
    let offer = prices()
        .min_by_key(|price| price.minor())
        .zip(prices().max_by_key(|price| price.minor()))
        .map(|(from, to)| Offer {
            from,
            to,
            variants: product.variants.len(),
            in_stock: product.variants.iter().any(|v| v.stock.available > 0),
        });
    let sku = match product.variants.as_slice() {
        [only] => Some(only.variant.sku.clone()),
        _ => None,
    };
    let ratings = lynerrum_reviews::ratings(tx, &[product.id]).await?;
    let rating = ratings.get(&product.id).and_then(|rating| {
        let tenths = u32::try_from(rating.average_tenths).ok()?;
        Some((tenths, u64::try_from(rating.count).ok()?))
    });
    let head = ProductHead {
        name: product.title.clone(),
        brand: product.brand.clone(),
        sku,
        images: product.media.iter().map(|m| m.url.clone()).collect(),
        offer,
        rating,
    };
    Ok(Some(ProductPage {
        head,
        description: plain(&product.description),
        category,
        data: serde_json::to_value(&product).map_err(|error| Problem::internal(&error))?,
    }))
}

fn plain(blocks: &[Block]) -> Option<String> {
    let words: Vec<&str> = blocks
        .iter()
        .flat_map(|block| match block {
            Block::Paragraph { text } | Block::Heading { text } => vec![text.as_str()],
            Block::List { items } => items.iter().map(String::as_str).collect(),
        })
        .collect();
    let text = words.join(" ");
    (!text.is_empty()).then_some(text)
}

/// The slugs of products that can be bought, at most [`MAX_SITEMAP`], the newest
/// first.
pub async fn product_slugs(tx: &mut TenantTx) -> Result<Vec<String>, Problem> {
    const PAGE: usize = 1_000;
    let mut query = Query {
        states: vec![ProductState::Active],
        priced: true,
        sort: Sort::New,
        limit: PAGE,
        ..Query::default()
    };
    let mut slugs = Vec::new();
    while slugs.len() < MAX_SITEMAP {
        let found = lynerrum_catalog::search(tx, &query).await?;
        let products = lynerrum_catalog::products(tx, &found.ids).await?;
        slugs.extend(products.into_iter().map(|product| product.slug));
        match found.next {
            Some(next) => query.after = Some(next),
            None => break,
        }
    }
    slugs.truncate(MAX_SITEMAP);
    Ok(slugs)
}
