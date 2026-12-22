// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet};

use lynerrum_db::TenantTx;
use lynerrum_kernel::VariantId;
use serde_json::json;
use sqlx::types::Json;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{
    Block, CatalogError, Media, Product, ProductInput, ProductState, Variant, check, media,
};

pub async fn create_product(
    tx: &mut TenantTx,
    input: &ProductInput,
) -> Result<Product, CatalogError> {
    let id = Uuid::now_v7();
    check::product(input)?;
    check_references(tx, id, input).await?;
    let tenant = tx.tenant().0;
    sqlx::query(
        "INSERT INTO catalog.product
             (tenant_id, id, slug, title, brand, description, attributes, state, hsn,
              tax_class, country_of_origin, maker)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(tenant)
    .bind(id)
    .bind(&input.slug)
    .bind(&input.title)
    .bind(&input.brand)
    .bind(Json(&input.description))
    .bind(Json(&input.attributes))
    .bind(input.state.as_str())
    .bind(&input.hsn)
    .bind(&input.tax_class)
    .bind(&input.country_of_origin)
    .bind(&input.maker)
    .execute(tx.conn())
    .await?;
    write_parts(tx, id, input).await
}

/// Replaces a product. Variants that the input leaves out are no longer sold.
pub async fn update_product(
    tx: &mut TenantTx,
    id: Uuid,
    input: &ProductInput,
) -> Result<Product, CatalogError> {
    check::product(input)?;
    lock(tx, id).await?;
    check_references(tx, id, input).await?;
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE catalog.product
         SET slug = $3, title = $4, brand = $5, description = $6, attributes = $7, state = $8,
             hsn = $9, tax_class = $10, country_of_origin = $11, maker = $12, updated_at = now()
         WHERE tenant_id = $1 AND id = $2",
    )
    .bind(tenant)
    .bind(id)
    .bind(&input.slug)
    .bind(&input.title)
    .bind(&input.brand)
    .bind(Json(&input.description))
    .bind(Json(&input.attributes))
    .bind(input.state.as_str())
    .bind(&input.hsn)
    .bind(&input.tax_class)
    .bind(&input.country_of_origin)
    .bind(&input.maker)
    .execute(tx.conn())
    .await?;
    write_parts(tx, id, input).await
}

/// How many products a shop has, without archived ones, and the bytes of its files.
/// For the worker, which may read nothing more of the catalogue.
pub async fn usage(tx: &mut TenantTx) -> Result<(i64, i64), CatalogError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_as(
        "SELECT (SELECT count(*) FROM catalog.product
                 WHERE tenant_id = $1 AND state <> 'archived'),
                (SELECT COALESCE(sum(octet_length(bytes)), 0)::bigint FROM catalog.media_file
                 WHERE tenant_id = $1)",
    )
    .bind(tenant)
    .fetch_one(tx.conn())
    .await?)
}

/// Takes a product out of the shop and keeps it for the records.
pub async fn archive_product(tx: &mut TenantTx, id: Uuid) -> Result<(), CatalogError> {
    lock(tx, id).await?;
    let tenant = tx.tenant().0;
    for sql in [
        "UPDATE catalog.product SET state = 'archived', updated_at = now()
         WHERE tenant_id = $1 AND id = $2",
        "UPDATE catalog.search SET state = 'archived' WHERE tenant_id = $1 AND product_id = $2",
    ] {
        sqlx::query(sql)
            .bind(tenant)
            .bind(id)
            .execute(tx.conn())
            .await?;
    }
    Ok(())
}

async fn lock(tx: &mut TenantTx, id: Uuid) -> Result<(), CatalogError> {
    let tenant = tx.tenant().0;
    let found: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM catalog.product WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(tx.conn())
    .await?;
    found.map(|_| ()).ok_or(CatalogError::NotFound)
}

/// Looks for problems before writing, so that the answer can name them.
async fn check_references(
    tx: &mut TenantTx,
    id: Uuid,
    input: &ProductInput,
) -> Result<(), CatalogError> {
    let tenant = tx.tenant().0;
    let taken: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM catalog.product WHERE tenant_id = $1 AND slug = $2 AND id <> $3",
    )
    .bind(tenant)
    .bind(&input.slug)
    .bind(id)
    .fetch_optional(tx.conn())
    .await?;
    if taken.is_some() {
        return Err(CatalogError::SlugTaken(input.slug.clone()));
    }

    let skus: Vec<String> = input
        .variants
        .iter()
        .map(|v| v.sku.to_ascii_lowercase())
        .collect();
    let taken: Option<String> = sqlx::query_scalar(
        "SELECT sku FROM catalog.variant
         WHERE tenant_id = $1 AND lower(sku) = ANY ($2) AND NOT retired AND product_id <> $3
         LIMIT 1",
    )
    .bind(tenant)
    .bind(skus)
    .bind(id)
    .fetch_optional(tx.conn())
    .await?;
    if let Some(sku) = taken {
        return Err(CatalogError::SkuTaken(sku));
    }

    let missing: Option<Uuid> = sqlx::query_scalar(
        "SELECT w.id FROM unnest($2::uuid[]) AS w (id)
         WHERE NOT EXISTS (
             SELECT FROM catalog.category AS c WHERE c.tenant_id = $1 AND c.id = w.id)
         LIMIT 1",
    )
    .bind(tenant)
    .bind(&input.category_ids)
    .fetch_optional(tx.conn())
    .await?;
    if let Some(category) = missing {
        return Err(CatalogError::UnknownCategory(category));
    }
    let missing: Option<Uuid> = sqlx::query_scalar(
        "SELECT w.id FROM unnest($2::uuid[]) AS w (id)
         WHERE NOT EXISTS (
             SELECT FROM catalog.media AS m WHERE m.tenant_id = $1 AND m.id = w.id)
         LIMIT 1",
    )
    .bind(tenant)
    .bind(&input.media_ids)
    .fetch_optional(tx.conn())
    .await?;
    if let Some(picture) = missing {
        return Err(CatalogError::UnknownMedia(picture));
    }
    Ok(())
}

/// Writes what hangs on the product row, which is locked or new.
async fn write_parts(
    tx: &mut TenantTx,
    id: Uuid,
    input: &ProductInput,
) -> Result<Product, CatalogError> {
    let tenant = tx.tenant().0;
    write_variants(tx, id, input).await?;

    for (clear, fill, ids) in [
        (
            "DELETE FROM catalog.product_category WHERE tenant_id = $1 AND product_id = $2",
            "INSERT INTO catalog.product_category (tenant_id, product_id, category_id, position)
             SELECT $1, $2, w.id, w.n FROM unnest($3::uuid[]) WITH ORDINALITY AS w (id, n)",
            &input.category_ids,
        ),
        (
            "DELETE FROM catalog.product_media WHERE tenant_id = $1 AND product_id = $2",
            "INSERT INTO catalog.product_media (tenant_id, product_id, media_id, position)
             SELECT $1, $2, w.id, w.n FROM unnest($3::uuid[]) WITH ORDINALITY AS w (id, n)",
            &input.media_ids,
        ),
    ] {
        sqlx::query(clear)
            .bind(tenant)
            .bind(id)
            .execute(tx.conn())
            .await?;
        sqlx::query(fill)
            .bind(tenant)
            .bind(id)
            .bind(ids)
            .execute(tx.conn())
            .await?;
    }
    write_search(tx, id, input).await?;
    product(tx, id).await
}

async fn write_variants(
    tx: &mut TenantTx,
    id: Uuid,
    input: &ProductInput,
) -> Result<(), CatalogError> {
    let tenant = tx.tenant().0;
    let existing: Vec<(Uuid, String, bool)> = sqlx::query_as(
        "SELECT id, lower(sku), retired FROM catalog.variant
         WHERE tenant_id = $1 AND product_id = $2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_all(tx.conn())
    .await?;
    let named: BTreeSet<Uuid> = input.variants.iter().filter_map(|v| v.id).collect();
    if let Some(unknown) = named
        .iter()
        .find(|id| !existing.iter().any(|(known, ..)| known == *id))
    {
        return Err(CatalogError::UnknownVariant(*unknown));
    }
    let rows: Vec<serde_json::Value> = input
        .variants
        .iter()
        .enumerate()
        .map(|(position, v)| {
            // Without an id, the SKU says which variant is meant, so that its stock
            // and prices stay with it.
            let same_sku = || {
                let sku = v.sku.to_ascii_lowercase();
                existing
                    .iter()
                    .find(|(id, known, retired)| *known == sku && !retired && !named.contains(id))
                    .map(|(id, ..)| *id)
            };
            let id = v.id.or_else(same_sku).unwrap_or_else(Uuid::now_v7);
            json!({
                "id": id, "position": position, "sku": v.sku, "title": v.title,
                "options": v.options, "barcode": v.barcode, "weight_grams": v.weight_grams,
                "pack_size": v.pack_size, "active": v.active,
            })
        })
        .collect();
    // Retiring all first frees every SKU, so two variants can swap theirs.
    sqlx::query(
        "UPDATE catalog.variant SET retired = true, active = false
         WHERE tenant_id = $1 AND product_id = $2 AND NOT retired",
    )
    .bind(tenant)
    .bind(id)
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO catalog.variant
             (tenant_id, id, product_id, position, sku, title, options, barcode, weight_grams,
              pack_size, active)
         SELECT $1, v.id, $2, v.position, v.sku, v.title, v.options, v.barcode, v.weight_grams,
                v.pack_size, v.active
         FROM jsonb_to_recordset($3) AS v (
             id uuid, position integer, sku text, title text, options jsonb, barcode text,
             weight_grams integer, pack_size integer, active boolean)
         ON CONFLICT (tenant_id, id) DO UPDATE
         SET position = excluded.position, sku = excluded.sku, title = excluded.title,
             options = excluded.options, barcode = excluded.barcode,
             weight_grams = excluded.weight_grams, pack_size = excluded.pack_size,
             active = excluded.active, retired = false",
    )
    .bind(tenant)
    .bind(id)
    .bind(Json(rows))
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Tells search about a product. The price is not known here: see
/// [`set_price_from`].
async fn write_search(
    tx: &mut TenantTx,
    id: Uuid,
    input: &ProductInput,
) -> Result<(), CatalogError> {
    let options = input
        .variants
        .iter()
        .filter(|v| v.active)
        .flat_map(|v| &v.options);
    let tags: BTreeSet<String> = input
        .attributes
        .iter()
        .map(|(name, value)| (name, value))
        .chain(options)
        .map(|(name, value)| format!("{name}:{value}"))
        .collect();
    let tags: Vec<String> = tags.into_iter().collect();
    let skus: Vec<&str> = input.variants.iter().map(|v| v.sku.as_str()).collect();
    let brand = input.brand.as_deref().unwrap_or_default();
    let names = format!("{} {} {}", input.title, brand, skus.join(" "));
    let details = format!(
        "{} {}",
        brand,
        tags.iter()
            .filter_map(|tag| tag.split_once(':'))
            .map(|(_, value)| value)
            .collect::<Vec<_>>()
            .join(" ")
    );
    let mut description = String::new();
    for block in &input.description {
        let texts = match block {
            Block::Paragraph { text } | Block::Heading { text } => std::slice::from_ref(text),
            Block::List { items } => items,
        };
        for text in texts {
            description.push_str(text);
            description.push('\n');
        }
    }
    let tenant = tx.tenant().0;
    // English finds "shirts" for "shirt". The simple form keeps every word as it is,
    // for names, codes and other languages.
    sqlx::query(
        "INSERT INTO catalog.search
             (tenant_id, product_id, state, created_at, brand, category_ids, tags, names, document)
         SELECT $1, p.id, p.state, p.created_at, p.brand, $3, $4, $5,
                setweight(to_tsvector('pg_catalog.english', $5), 'A')
                || setweight(to_tsvector('pg_catalog.simple', $5), 'A')
                || setweight(to_tsvector('pg_catalog.english', $6), 'B')
                || setweight(to_tsvector('pg_catalog.simple', $6), 'B')
                || setweight(to_tsvector('pg_catalog.english', $7), 'D')
                || setweight(to_tsvector('pg_catalog.simple', $7), 'D')
         FROM catalog.product AS p
         WHERE p.tenant_id = $1 AND p.id = $2
         ON CONFLICT (tenant_id, product_id) DO UPDATE
         SET state = excluded.state, brand = excluded.brand,
             category_ids = excluded.category_ids, tags = excluded.tags,
             names = excluded.names, document = excluded.document",
    )
    .bind(tenant)
    .bind(id)
    .bind(&input.category_ids)
    .bind(tags)
    .bind(names)
    .bind(details)
    .bind(description)
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Locks a product and returns the variants a shopper could buy. Prices are set
/// under this lock, so that the price known to search is never an old one.
pub async fn lock_for_price(
    tx: &mut TenantTx,
    product: Uuid,
) -> Result<Vec<VariantId>, CatalogError> {
    lock(tx, product).await?;
    let tenant = tx.tenant().0;
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM catalog.variant
         WHERE tenant_id = $1 AND product_id = $2 AND active AND NOT retired",
    )
    .bind(tenant)
    .bind(product)
    .fetch_all(tx.conn())
    .await?;
    Ok(ids.into_iter().map(VariantId).collect())
}

/// Tells search the lowest price of a product, in minor units. `None` takes the
/// product out of the shop. Only the pricing module calls this.
pub async fn set_price_from(
    tx: &mut TenantTx,
    product: Uuid,
    price: Option<i64>,
) -> Result<(), CatalogError> {
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE catalog.search SET price_from = $3
         WHERE tenant_id = $1 AND product_id = $2 AND price_from IS DISTINCT FROM $3",
    )
    .bind(tenant)
    .bind(product)
    .bind(price)
    .execute(tx.conn())
    .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct ProductRow {
    id: Uuid,
    slug: String,
    title: String,
    brand: Option<String>,
    description: Json<Vec<Block>>,
    attributes: Json<Vec<(String, String)>>,
    state: String,
    hsn: Option<String>,
    tax_class: String,
    country_of_origin: Option<String>,
    maker: Option<String>,
    updated_at: OffsetDateTime,
    category_ids: Vec<Uuid>,
    media_ids: Vec<Uuid>,
}

#[derive(sqlx::FromRow)]
struct VariantRow {
    id: Uuid,
    product_id: Uuid,
    sku: String,
    title: String,
    options: Json<BTreeMap<String, String>>,
    barcode: Option<String>,
    weight_grams: Option<i32>,
    pack_size: i32,
    active: bool,
}

/// These products in this order, in three queries however many there are. Unknown
/// ids are left out.
pub async fn products(tx: &mut TenantTx, ids: &[Uuid]) -> Result<Vec<Product>, CatalogError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let tenant = tx.tenant().0;
    let rows: Vec<ProductRow> = sqlx::query_as(
        "SELECT p.id, p.slug, p.title, p.brand, p.description, p.attributes, p.state, p.hsn,
                p.tax_class, p.country_of_origin, p.maker, p.updated_at,
                ARRAY(SELECT category_id FROM catalog.product_category
                      WHERE tenant_id = $1 AND product_id = p.id ORDER BY position)
                    AS category_ids,
                ARRAY(SELECT media_id FROM catalog.product_media
                      WHERE tenant_id = $1 AND product_id = p.id ORDER BY position)
                    AS media_ids
         FROM catalog.product AS p
         WHERE p.tenant_id = $1 AND p.id = ANY ($2)",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(tx.conn())
    .await?;
    let variants: Vec<VariantRow> = sqlx::query_as(
        "SELECT id, product_id, sku, title, options, barcode, weight_grams, pack_size, active
         FROM catalog.variant
         WHERE tenant_id = $1 AND product_id = ANY ($2) AND NOT retired
         ORDER BY product_id, position",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(tx.conn())
    .await?;
    let mut variants_of: BTreeMap<Uuid, Vec<Variant>> = BTreeMap::new();
    for v in variants {
        variants_of.entry(v.product_id).or_default().push(Variant {
            id: v.id,
            sku: v.sku,
            title: v.title,
            options: v.options.0,
            barcode: v.barcode,
            weight_grams: v.weight_grams,
            pack_size: v.pack_size,
            active: v.active,
        });
    }
    let pictures: Vec<Uuid> = rows.iter().flat_map(|r| r.media_ids.clone()).collect();
    let pictures: BTreeMap<Uuid, Media> = if pictures.is_empty() {
        BTreeMap::new()
    } else {
        let found = media::media(tx, &pictures).await?;
        found.into_iter().map(|m| (m.id, m)).collect()
    };

    let mut found: BTreeMap<Uuid, Product> = rows
        .into_iter()
        .map(|r| {
            let product = Product {
                id: r.id,
                slug: r.slug,
                title: r.title,
                brand: r.brand,
                description: r.description.0,
                category_ids: r.category_ids,
                attributes: r.attributes.0,
                media: r
                    .media_ids
                    .iter()
                    .filter_map(|id| pictures.get(id).cloned())
                    .collect(),
                variants: variants_of.remove(&r.id).unwrap_or_default(),
                // The database allows no other word.
                state: ProductState::parse(&r.state).unwrap_or(ProductState::Archived),
                hsn: r.hsn,
                tax_class: r.tax_class,
                country_of_origin: r.country_of_origin,
                maker: r.maker,
                updated_at: r.updated_at,
            };
            (r.id, product)
        })
        .collect();
    Ok(ids.iter().filter_map(|id| found.remove(id)).collect())
}

pub async fn product(tx: &mut TenantTx, id: Uuid) -> Result<Product, CatalogError> {
    let found = products(tx, &[id]).await?.pop();
    found.ok_or(CatalogError::NotFound)
}

pub async fn product_by_slug(
    tx: &mut TenantTx,
    slug: &str,
) -> Result<Option<Product>, CatalogError> {
    let tenant = tx.tenant().0;
    let id: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM catalog.product WHERE tenant_id = $1 AND slug = $2")
            .bind(tenant)
            .bind(slug)
            .fetch_optional(tx.conn())
            .await?;
    match id {
        Some(id) => Ok(products(tx, &[id]).await?.pop()),
        None => Ok(None),
    }
}
