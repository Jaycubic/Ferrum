// SPDX-License-Identifier: AGPL-3.0-only

use std::fmt;

use lynerrum_db::TenantTx;
use lynerrum_journal::{Data, Kind, append};
use lynerrum_vault::TenantVault;
use uuid::Uuid;

use crate::gateway::Credentials;
use crate::{Method, PaymentError};

const SECRET: &str = "payments.razorpay.secret";
const HOOK_SECRET: &str = "payments.razorpay.hook";

/// What a shop has switched on. Secrets are never part of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    pub test: bool,
    pub cod: bool,
    pub credit: bool,
    pub razorpay: bool,
    /// The public half of the Razorpay key, once keys have been saved.
    pub razorpay_key_id: Option<String>,
}

/// Keys from Razorpay's dashboard.
#[derive(Clone)]
pub struct RazorpayKeys {
    pub key_id: String,
    pub secret: String,
    /// The word the shop typed when it set up the webhook at Razorpay.
    pub hook_secret: String,
}

impl fmt::Debug for RazorpayKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RazorpayKeys(..)")
    }
}

impl RazorpayKeys {
    fn check(&self) -> Result<(), PaymentError> {
        let word = |s: &str, min: usize| {
            (min..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_graphic())
        };
        let id_fits = self.key_id.starts_with("rzp_")
            && self
                .key_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_');
        // A short hook secret could be guessed, and with it a payment forged.
        if id_fits && word(&self.key_id, 8) && word(&self.secret, 8) && word(&self.hook_secret, 16)
        {
            Ok(())
        } else {
            Err(PaymentError::BadKeys)
        }
    }
}

pub async fn settings(tx: &mut TenantTx) -> Result<Settings, PaymentError> {
    let tenant = tx.tenant().0;
    let rows: Vec<(String, bool, Option<String>)> =
        sqlx::query_as("SELECT method, enabled, key_id FROM payments.gateway WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_all(tx.conn())
            .await?;
    let mut settings = Settings::default();
    for (method, enabled, key_id) in rows {
        match Method::parse(&method).ok_or_else(|| crate::bad_row("payment method"))? {
            Method::Test => settings.test = enabled,
            Method::Cod => settings.cod = enabled,
            Method::Credit => settings.credit = enabled,
            Method::Razorpay => {
                settings.razorpay = enabled;
                settings.razorpay_key_id = key_id;
            }
        }
    }
    Ok(settings)
}

/// The ways to pay that a shop offers now.
pub async fn enabled_methods(tx: &mut TenantTx) -> Result<Vec<Method>, PaymentError> {
    let on = settings(tx).await?;
    Ok([
        (Method::Razorpay, on.razorpay),
        (Method::Cod, on.cod),
        (Method::Credit, on.credit),
        (Method::Test, on.test),
    ]
    .into_iter()
    .filter_map(|(method, enabled)| enabled.then_some(method))
    .collect())
}

/// Saves what is switched on. `keys` replaces the Razorpay keys; without it the old
/// ones stay. `razorpay_key_id` in `new` is ignored.
pub async fn save_settings(
    tx: &mut TenantTx,
    vault: &TenantVault,
    new: &Settings,
    keys: Option<&RazorpayKeys>,
    actor: Option<Uuid>,
) -> Result<Settings, PaymentError> {
    let tenant = tx.tenant().0;
    for (method, enabled) in [
        (Method::Test, new.test),
        (Method::Cod, new.cod),
        (Method::Credit, new.credit),
    ] {
        sqlx::query(
            "INSERT INTO payments.gateway (tenant_id, method, enabled) VALUES ($1, $2, $3)
             ON CONFLICT (tenant_id, method) DO UPDATE SET enabled = $3, updated_at = now()",
        )
        .bind(tenant)
        .bind(method.as_str())
        .bind(enabled)
        .execute(tx.conn())
        .await?;
    }
    if let Some(keys) = keys {
        keys.check()?;
        sqlx::query(
            "INSERT INTO payments.gateway
                 (tenant_id, method, enabled, key_id, secret_sealed, hook_secret_sealed)
             VALUES ($1, 'razorpay', $2, $3, $4, $5)
             ON CONFLICT (tenant_id, method) DO UPDATE
             SET enabled = $2, key_id = $3, secret_sealed = $4, hook_secret_sealed = $5,
                 updated_at = now()",
        )
        .bind(tenant)
        .bind(new.razorpay)
        .bind(&keys.key_id)
        .bind(vault.seal(SECRET, keys.secret.as_bytes())?)
        .bind(vault.seal(HOOK_SECRET, keys.hook_secret.as_bytes())?)
        .execute(tx.conn())
        .await?;
        sqlx::query("SELECT directory.open_payment_hook()")
            .execute(tx.conn())
            .await?;
    } else {
        let changed = sqlx::query(
            "UPDATE payments.gateway SET enabled = $2, updated_at = now()
             WHERE tenant_id = $1 AND method = 'razorpay'",
        )
        .bind(tenant)
        .bind(new.razorpay)
        .execute(tx.conn())
        .await?;
        if new.razorpay && changed.rows_affected() == 0 {
            return Err(PaymentError::BadKeys);
        }
    }
    let data = Data::new()
        .maybe_id("staff_id", actor)
        .flag("test", new.test)
        .flag("cod", new.cod)
        .flag("credit", new.credit)
        .flag("razorpay", new.razorpay)
        .flag("new_keys", keys.is_some());
    append(tx, Kind::GatewayChanged, tenant, data).await?;
    settings(tx).await
}

pub(crate) async fn is_enabled(tx: &mut TenantTx, method: Method) -> Result<bool, PaymentError> {
    let tenant = tx.tenant().0;
    let enabled: Option<bool> = sqlx::query_scalar(
        "SELECT enabled FROM payments.gateway WHERE tenant_id = $1 AND method = $2",
    )
    .bind(tenant)
    .bind(method.as_str())
    .fetch_optional(tx.conn())
    .await?;
    Ok(enabled.unwrap_or(false))
}

/// The keys, also when Razorpay is switched off: earlier payments still need them.
pub(crate) async fn credentials(
    tx: &mut TenantTx,
    vault: &TenantVault,
) -> Result<Credentials, PaymentError> {
    let tenant = tx.tenant().0;
    let row: Option<(String, Vec<u8>)> = sqlx::query_as(
        "SELECT key_id, secret_sealed FROM payments.gateway
         WHERE tenant_id = $1 AND method = 'razorpay'",
    )
    .bind(tenant)
    .fetch_optional(tx.conn())
    .await?;
    let (key_id, sealed) = row.ok_or(PaymentError::BadKeys)?;
    Ok(Credentials {
        key_id,
        secret: vault.open(SECRET, &sealed)?,
    })
}

pub(crate) async fn hook_secret(
    tx: &mut TenantTx,
    vault: &TenantVault,
) -> Result<Vec<u8>, PaymentError> {
    let tenant = tx.tenant().0;
    let sealed: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT hook_secret_sealed FROM payments.gateway
         WHERE tenant_id = $1 AND method = 'razorpay'",
    )
    .bind(tenant)
    .fetch_optional(tx.conn())
    .await?;
    let sealed = sealed.ok_or(PaymentError::BadSignature)?;
    Ok(vault.open(HOOK_SECRET, &sealed)?)
}
