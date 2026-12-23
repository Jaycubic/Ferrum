// SPDX-License-Identifier: AGPL-3.0-only

use lynerrum_db::TenantTx;
use sqlx::types::Json;

use crate::{DeliveryRules, ShopSettings, StorefrontError, check, check_origin, invalid};

const MAX_ORIGINS: usize = 20;

/// The shop's settings, or [`ShopSettings::unset`] if it has none yet.
pub async fn settings(tx: &mut TenantTx) -> Result<ShopSettings, StorefrontError> {
    let tenant = tx.tenant().0;
    let row: Option<Option<Json<ShopSettings>>> =
        sqlx::query_scalar("SELECT settings FROM storefront.shop WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_optional(tx.conn())
            .await?;
    Ok(row
        .flatten()
        .map_or_else(ShopSettings::unset, |Json(settings)| settings))
}

pub async fn delivery_rules(tx: &mut TenantTx) -> Result<Option<DeliveryRules>, StorefrontError> {
    let tenant = tx.tenant().0;
    let row: Option<Option<Json<DeliveryRules>>> =
        sqlx::query_scalar("SELECT delivery FROM storefront.shop WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_optional(tx.conn())
            .await?;
    Ok(row.flatten().map(|Json(rules)| rules))
}

/// The sites that may embed this shop.
pub async fn origins(tx: &mut TenantTx) -> Result<Vec<String>, StorefrontError> {
    let tenant = tx.tenant().0;
    let row: Option<Vec<String>> =
        sqlx::query_scalar("SELECT embed_origins FROM storefront.shop WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_optional(tx.conn())
            .await?;
    Ok(row.unwrap_or_default())
}

/// Where buyers see the shop, if another website shows it.
pub async fn public_address(tx: &mut TenantTx) -> Result<Option<String>, StorefrontError> {
    let tenant = tx.tenant().0;
    let row: Option<Option<String>> =
        sqlx::query_scalar("SELECT public_address FROM storefront.shop WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_optional(tx.conn())
            .await?;
    Ok(row.flatten())
}

/// Saves the address, or removes it. The caller writes the journal.
pub async fn save_public_address(
    tx: &mut TenantTx,
    address: Option<&str>,
) -> Result<(), StorefrontError> {
    address.map_or(Ok(()), check::public_address)?;
    lock(tx).await?;
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE storefront.shop SET public_address = $2, updated_at = now() WHERE tenant_id = $1",
    )
    .bind(tenant)
    .bind(address)
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Makes the shop's row if needed and locks it, so that two changes that depend on
/// each other's fields follow one another.
async fn lock(tx: &mut TenantTx) -> Result<(), StorefrontError> {
    let tenant = tx.tenant().0;
    sqlx::query("INSERT INTO storefront.shop (tenant_id) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(tenant)
        .execute(tx.conn())
        .await?;
    sqlx::query("SELECT 1 FROM storefront.shop WHERE tenant_id = $1 FOR UPDATE")
        .bind(tenant)
        .execute(tx.conn())
        .await?;
    Ok(())
}

pub async fn save_settings(
    tx: &mut TenantTx,
    settings: ShopSettings,
) -> Result<ShopSettings, StorefrontError> {
    let settings = settings.checked()?;
    lock(tx).await?;
    if let Some(rules) = delivery_rules(tx).await?
        && !rules.only_in(settings.currency()?)
    {
        return Err(invalid(
            "`currency` differs from the delivery costs. Remove those first",
        ));
    }
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE storefront.shop SET settings = $2, updated_at = now() WHERE tenant_id = $1",
    )
    .bind(tenant)
    .bind(Json(&settings))
    .execute(tx.conn())
    .await?;
    Ok(settings)
}

pub async fn save_delivery(
    tx: &mut TenantTx,
    rules: &DeliveryRules,
) -> Result<(), StorefrontError> {
    rules.check()?;
    lock(tx).await?;
    let currency = settings(tx).await?.currency()?;
    if !rules.only_in(currency) {
        return Err(invalid(format!(
            "`cost` and `free_above` must be in {}, the shop's currency",
            currency.code()
        )));
    }
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE storefront.shop SET delivery = $2, updated_at = now() WHERE tenant_id = $1",
    )
    .bind(tenant)
    .bind(Json(rules))
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// Replaces the list. A token for an origin that is no longer in it stops working
/// at once.
pub async fn save_origins(
    tx: &mut TenantTx,
    origins: &[String],
) -> Result<Vec<String>, StorefrontError> {
    check::at_most("origins", origins.len(), MAX_ORIGINS)?;
    let mut origins = origins.to_vec();
    origins.sort();
    origins.dedup();
    for origin in &origins {
        check_origin(origin)?;
    }
    lock(tx).await?;
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE storefront.shop SET embed_origins = $2, updated_at = now() WHERE tenant_id = $1",
    )
    .bind(tenant)
    .bind(&origins)
    .execute(tx.conn())
    .await?;
    Ok(origins)
}
