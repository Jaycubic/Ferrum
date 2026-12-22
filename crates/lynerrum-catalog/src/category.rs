// SPDX-License-Identifier: AGPL-3.0-only

use lynerrum_db::TenantTx;
use uuid::Uuid;

use crate::{CatalogError, Category, CategoryInput, check};

/// A menu deeper or larger than this helps nobody.
const DEEPEST: usize = 6;
const MOST: i64 = 1_000;

/// Lets one request at a time change a tenant's tree.
async fn lock_tree(tx: &mut TenantTx) -> Result<(), CatalogError> {
    let tenant = tx.tenant().0;
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('catalog.category ' || $1::text, 0))",
    )
    .bind(tenant)
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// The whole tree as a list: by position, then name.
pub async fn categories(tx: &mut TenantTx) -> Result<Vec<Category>, CatalogError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_as(
        "SELECT id, parent_id, name, slug, position FROM catalog.category
         WHERE tenant_id = $1 ORDER BY position, lower(name), id",
    )
    .bind(tenant)
    .fetch_all(tx.conn())
    .await?)
}

pub async fn category_by_slug(
    tx: &mut TenantTx,
    slug: &str,
) -> Result<Option<Category>, CatalogError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_as(
        "SELECT id, parent_id, name, slug, position FROM catalog.category
         WHERE tenant_id = $1 AND slug = $2",
    )
    .bind(tenant)
    .bind(slug)
    .fetch_optional(tx.conn())
    .await?)
}

/// These categories and all inside them. Unknown ids are left out.
pub async fn descendants(tx: &mut TenantTx, ids: &[Uuid]) -> Result<Vec<Uuid>, CatalogError> {
    let tenant = tx.tenant().0;
    // UNION, not UNION ALL, ends even if the tree had a circle.
    Ok(sqlx::query_scalar(
        "WITH RECURSIVE inside AS (
             SELECT id FROM catalog.category WHERE tenant_id = $1 AND id = ANY ($2)
             UNION
             SELECT c.id FROM catalog.category AS c
             JOIN inside AS i ON c.parent_id = i.id
             WHERE c.tenant_id = $1
         )
         SELECT id FROM inside",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(tx.conn())
    .await?)
}

/// Checks the new parent of `id`, or of a new category. The tree must be locked.
async fn check_place(
    tx: &mut TenantTx,
    id: Option<Uuid>,
    parent: Option<Uuid>,
) -> Result<(), CatalogError> {
    let all = categories(tx).await?;
    let mut depth = 1;
    let mut next = parent;
    while let Some(current) = next {
        if Some(current) == id {
            return Err(CatalogError::Circle);
        }
        depth += 1;
        if depth > DEEPEST {
            return Err(CatalogError::Invalid(format!(
                "categories can be {DEEPEST} levels deep at most"
            )));
        }
        next = all
            .iter()
            .find(|c| c.id == current)
            .ok_or(CatalogError::UnknownCategory(current))?
            .parent_id;
    }
    // What is inside a moved category moves with it.
    let below = id.map_or(0, |id| height(&all, id, 0));
    if depth + below > DEEPEST {
        return Err(CatalogError::Invalid(format!(
            "categories can be {DEEPEST} levels deep at most"
        )));
    }
    Ok(())
}

fn height(all: &[Category], id: Uuid, depth: usize) -> usize {
    if depth > DEEPEST {
        return depth;
    }
    all.iter()
        .filter(|c| c.parent_id == Some(id))
        .map(|c| 1 + height(all, c.id, depth + 1))
        .max()
        .unwrap_or(0)
}

async fn check_slug(tx: &mut TenantTx, id: Option<Uuid>, slug: &str) -> Result<(), CatalogError> {
    match category_by_slug(tx, slug).await? {
        Some(other) if Some(other.id) != id => Err(CatalogError::SlugTaken(slug.to_owned())),
        _ => Ok(()),
    }
}

pub async fn create_category(
    tx: &mut TenantTx,
    input: &CategoryInput,
) -> Result<Category, CatalogError> {
    check::category(input)?;
    lock_tree(tx).await?;
    check_place(tx, None, input.parent_id).await?;
    check_slug(tx, None, &input.slug).await?;
    let tenant = tx.tenant().0;
    let made = sqlx::query_as(
        "INSERT INTO catalog.category (tenant_id, id, parent_id, name, slug, position)
         SELECT $1, $2, $3, $4, $5, $6
         WHERE (SELECT count(*) FROM catalog.category WHERE tenant_id = $1) < $7
         RETURNING id, parent_id, name, slug, position",
    )
    .bind(tenant)
    .bind(Uuid::now_v7())
    .bind(input.parent_id)
    .bind(&input.name)
    .bind(&input.slug)
    .bind(input.position)
    .bind(MOST)
    .fetch_optional(tx.conn())
    .await?;
    made.ok_or_else(|| CatalogError::Invalid(format!("a shop can have {MOST} categories at most")))
}

pub async fn update_category(
    tx: &mut TenantTx,
    id: Uuid,
    input: &CategoryInput,
) -> Result<Category, CatalogError> {
    check::category(input)?;
    lock_tree(tx).await?;
    if !categories(tx).await?.iter().any(|c| c.id == id) {
        return Err(CatalogError::NotFound);
    }
    check_place(tx, Some(id), input.parent_id).await?;
    check_slug(tx, Some(id), &input.slug).await?;
    let tenant = tx.tenant().0;
    Ok(sqlx::query_as(
        "UPDATE catalog.category SET parent_id = $3, name = $4, slug = $5, position = $6
         WHERE tenant_id = $1 AND id = $2
         RETURNING id, parent_id, name, slug, position",
    )
    .bind(tenant)
    .bind(id)
    .bind(input.parent_id)
    .bind(&input.name)
    .bind(&input.slug)
    .bind(input.position)
    .fetch_one(tx.conn())
    .await?)
}

/// Deletes an empty branch. Its products stay, and lose the category.
pub async fn delete_category(tx: &mut TenantTx, id: Uuid) -> Result<(), CatalogError> {
    lock_tree(tx).await?;
    let all = categories(tx).await?;
    if !all.iter().any(|c| c.id == id) {
        return Err(CatalogError::NotFound);
    }
    if all.iter().any(|c| c.parent_id == Some(id)) {
        return Err(CatalogError::HasChildren);
    }
    let tenant = tx.tenant().0;
    for sql in [
        "SELECT p.id FROM catalog.product AS p
         WHERE p.tenant_id = $1 AND EXISTS (
             SELECT FROM catalog.product_category AS c
             WHERE c.tenant_id = $1 AND c.category_id = $2 AND c.product_id = p.id)
         ORDER BY p.id FOR UPDATE",
        "UPDATE catalog.search SET category_ids = array_remove(category_ids, $2::uuid)
         WHERE tenant_id = $1 AND category_ids && ARRAY[$2::uuid]",
        "DELETE FROM catalog.product_category WHERE tenant_id = $1 AND category_id = $2",
        "DELETE FROM catalog.category WHERE tenant_id = $1 AND id = $2",
    ] {
        sqlx::query(sql)
            .bind(tenant)
            .bind(id)
            .execute(tx.conn())
            .await?;
    }
    Ok(())
}
