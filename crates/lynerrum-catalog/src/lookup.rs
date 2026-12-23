// SPDX-License-Identifier: AGPL-3.0-only
//! What carts, prices and orders need to know about variants: many in one query.

use std::collections::BTreeMap;

use lynerrum_db::TenantTx;
use lynerrum_kernel::VariantId;
use sqlx::types::Json;
use uuid::Uuid;

use crate::media::describe;
use crate::{CatalogError, Media};

/// A variant together with what matters of its product.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariantInfo {
    pub id: VariantId,
    pub product_id: Uuid,
    pub product_slug: String,
    pub product_title: String,
    pub brand: Option<String>,
    pub title: String,
    pub sku: String,
    pub options: BTreeMap<String, String>,
    /// Orders are multiples of this.
    pub pack_size: u32,
    pub weight_grams: Option<i32>,
    pub hsn: Option<String>,
    pub tax_class: String,
    /// The product's own categories, without those above them.
    pub category_ids: Vec<Uuid>,
    /// The product's first picture.
    pub image: Option<Media>,
    /// The product is active and so is the variant. It may still have no price or
    /// no stock.
    pub sold: bool,
}

impl VariantInfo {
    /// Such as "Cotton shirt, M / Blue".
    #[must_use]
    pub fn full_title(&self) -> String {
        if self.title.is_empty() || self.title == self.product_title {
            self.product_title.clone()
        } else {
            format!("{}, {}", self.product_title, self.title)
        }
    }
}

/// What a report calls a product.
#[derive(Clone, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct Label {
    pub id: Uuid,
    pub title: String,
    /// Its first category.
    pub category_id: Option<Uuid>,
}

/// The names of these products, in no order. Unknown ids are left out.
pub async fn labels(tx: &mut TenantTx, products: &[Uuid]) -> Result<Vec<Label>, CatalogError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_as(
        "SELECT id, title,
                (SELECT category_id FROM catalog.product_category
                 WHERE tenant_id = $1 AND product_id = p.id
                 ORDER BY position LIMIT 1) AS category_id
         FROM catalog.product AS p WHERE tenant_id = $1 AND id = ANY ($2)",
    )
    .bind(tenant)
    .bind(products)
    .fetch_all(tx.conn())
    .await?)
}

/// How many products are on sale, and how many of those lack what the law wants on
/// an invoice or a product page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::FromRow)]
pub struct Gaps {
    pub active: i64,
    pub no_hsn: i64,
    pub no_origin: i64,
}

pub async fn gaps(tx: &mut TenantTx) -> Result<Gaps, CatalogError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_as(
        "SELECT count(*) AS active,
                count(*) FILTER (WHERE coalesce(hsn, '') = '') AS no_hsn,
                count(*) FILTER (WHERE coalesce(country_of_origin, '') = '') AS no_origin
         FROM catalog.product WHERE tenant_id = $1 AND state = 'active'",
    )
    .bind(tenant)
    .fetch_one(tx.conn())
    .await?)
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    product_id: Uuid,
    product_slug: String,
    product_title: String,
    brand: Option<String>,
    title: String,
    sku: String,
    options: Json<BTreeMap<String, String>>,
    pack_size: i32,
    weight_grams: Option<i32>,
    hsn: Option<String>,
    tax_class: String,
    category_ids: Vec<Uuid>,
    sold: bool,
    image_id: Option<Uuid>,
    image_type: Option<String>,
    image_alt: Option<String>,
    image_width: Option<i32>,
    image_height: Option<i32>,
}

impl From<Row> for VariantInfo {
    fn from(r: Row) -> Self {
        let image = match (r.image_id, r.image_type, r.image_alt) {
            (Some(id), Some(kind), Some(alt)) => Some(describe(
                id,
                &kind,
                alt,
                r.image_width.unwrap_or(1),
                r.image_height.unwrap_or(1),
            )),
            _ => None,
        };
        Self {
            id: VariantId(r.id),
            product_id: r.product_id,
            product_slug: r.product_slug,
            product_title: r.product_title,
            brand: r.brand,
            title: r.title,
            sku: r.sku,
            options: r.options.0,
            pack_size: u32::try_from(r.pack_size).unwrap_or(1).max(1),
            weight_grams: r.weight_grams,
            hsn: r.hsn,
            tax_class: r.tax_class,
            category_ids: r.category_ids,
            image,
            sold: r.sold,
        }
    }
}

/// The same columns with different conditions, each a query of its own, so that
/// each can use its own index.
macro_rules! variants_where {
    ($condition:literal) => {
        concat!(
            "SELECT v.id, v.product_id, p.slug AS product_slug, p.title AS product_title,
                    p.brand, v.title, v.sku, v.options, v.pack_size, v.weight_grams, p.hsn,
                    p.tax_class,
                    ARRAY(SELECT category_id FROM catalog.product_category
                          WHERE tenant_id = $1 AND product_id = p.id
                          ORDER BY position) AS category_ids,
                    (p.state = 'active' AND v.active AND NOT v.retired) AS sold,
                    m.id AS image_id, m.content_type AS image_type, m.alt AS image_alt,
                    m.width AS image_width, m.height AS image_height
             FROM catalog.variant AS v
             JOIN catalog.product AS p ON p.tenant_id = $1 AND p.id = v.product_id
             LEFT JOIN LATERAL (
                 SELECT media_id FROM catalog.product_media
                 WHERE tenant_id = $1 AND product_id = p.id
                 ORDER BY position LIMIT 1
             ) AS first ON true
             LEFT JOIN catalog.media AS m ON m.tenant_id = $1 AND m.id = first.media_id
             WHERE v.tenant_id = $1 AND ",
            $condition
        )
    };
}

/// These variants, in no order. Unknown ids are left out; variants no longer sold
/// are there with `sold` false.
pub async fn variants(
    tx: &mut TenantTx,
    ids: &[VariantId],
) -> Result<Vec<VariantInfo>, CatalogError> {
    let tenant = tx.tenant().0;
    let ids: Vec<Uuid> = ids.iter().map(|id| id.0).collect();
    let rows: Vec<Row> = sqlx::query_as(variants_where!("v.id = ANY ($2)"))
        .bind(tenant)
        .bind(ids)
        .fetch_all(tx.conn())
        .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// The variants with these SKUs, in any case of letters.
pub async fn variants_by_sku(
    tx: &mut TenantTx,
    skus: &[String],
) -> Result<Vec<VariantInfo>, CatalogError> {
    let tenant = tx.tenant().0;
    let skus: Vec<String> = skus.iter().map(|sku| sku.to_ascii_lowercase()).collect();
    let rows: Vec<Row> =
        sqlx::query_as(variants_where!("lower(v.sku) = ANY ($2) AND NOT v.retired"))
            .bind(tenant)
            .bind(skus)
            .fetch_all(tx.conn())
            .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// All variants of these products that are not retired, in the order of each
/// product.
pub async fn variants_of(
    tx: &mut TenantTx,
    products: &[Uuid],
) -> Result<Vec<VariantInfo>, CatalogError> {
    let tenant = tx.tenant().0;
    let rows: Vec<Row> = sqlx::query_as(variants_where!(
        "v.product_id = ANY ($2) AND NOT v.retired ORDER BY v.product_id, v.position"
    ))
    .bind(tenant)
    .bind(products)
    .fetch_all(tx.conn())
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}

/// Up to `limit` variants by SKU, after the SKU `after`: of these products or of all.
pub async fn variants_page(
    tx: &mut TenantTx,
    products: Option<&[Uuid]>,
    after: Option<&str>,
    limit: i64,
) -> Result<Vec<VariantInfo>, CatalogError> {
    let tenant = tx.tenant().0;
    let rows: Vec<Row> = sqlx::query_as(variants_where!(
        "NOT v.retired
         AND ($2::uuid[] IS NULL OR v.product_id = ANY ($2))
         AND ($3::text IS NULL OR lower(v.sku) > lower($3))
         ORDER BY lower(v.sku)
         LIMIT $4"
    ))
    .bind(tenant)
    .bind(products)
    .bind(after)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    Ok(rows.into_iter().map(Into::into).collect())
}
