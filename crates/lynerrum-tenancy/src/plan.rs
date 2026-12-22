// SPDX-License-Identifier: AGPL-3.0-only
//! What a shop may use. Lynerrum shows what a plan costs and collects nothing: the
//! operator sends the bills.

use lynerrum_db::PlatformTx;
use lynerrum_kernel::{Currency, Money};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

use crate::{OperatorId, TenancyError, trail};

const MAX_PLANS: i64 = 100;
/// The parts of Lynerrum that a plan can name.
const MODULES: [&str; 3] = ["extensions", "reviews", "trade"];

/// Null, or left out, means no limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub products: Option<i64>,
    pub staff: Option<i64>,
    /// In any 30 days.
    pub orders_per_month: Option<i64>,
    /// Pictures and other files.
    #[serde(default)]
    pub storage_bytes: Option<i64>,
    /// Requests with an API key, in a day of UTC.
    #[serde(default)]
    pub api_requests_per_day: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub code: String,
    pub name: String,
    pub monthly: Money,
    pub limits: Limits,
    pub modules: Vec<String>,
}

type Row = (
    String,
    String,
    i64,
    String,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Vec<String>,
);

pub async fn plans(tx: &mut PlatformTx) -> Result<Vec<Plan>, TenancyError> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT code, name, monthly, currency, products, staff, orders_per_month, storage_bytes,
                api_requests_per_day, modules
         FROM tenancy.plan ORDER BY monthly, code LIMIT $1",
    )
    .bind(MAX_PLANS)
    .fetch_all(tx.conn())
    .await?;
    rows.into_iter()
        .map(|row| {
            let currency = Currency::parse(&row.3)
                .map_err(|_| TenancyError::Invalid("a stored plan has an unknown currency"))?;
            Ok(Plan {
                code: row.0,
                name: row.1,
                monthly: Money::new(row.2, currency),
                limits: Limits {
                    products: row.4,
                    staff: row.5,
                    orders_per_month: row.6,
                    storage_bytes: row.7,
                    api_requests_per_day: row.8,
                },
                modules: row.9,
            })
        })
        .collect()
}

impl Plan {
    fn check(&self) -> Result<(), TenancyError> {
        if !crate::shop::is_label(&self.code, 32) {
            return Err(TenancyError::Invalid(
                "`code` must be 1 to 32 lower-case letters, digits and hyphens",
            ));
        }
        crate::shop::check_name(&self.name)?;
        if self.monthly.minor() < 0 {
            return Err(TenancyError::Invalid("`monthly` must not be negative"));
        }
        let limits = self.limits;
        let all = [
            limits.products,
            limits.staff,
            limits.orders_per_month,
            limits.storage_bytes,
            limits.api_requests_per_day,
        ];
        if all.iter().flatten().any(|limit| *limit < 0) {
            return Err(TenancyError::Invalid("a limit must not be negative"));
        }
        let mut seen = Vec::new();
        for module in &self.modules {
            if !MODULES.contains(&module.as_str()) || seen.contains(&module) {
                return Err(TenancyError::Invalid(
                    "`modules` may name extensions, reviews and trade, each once",
                ));
            }
            seen.push(module);
        }
        Ok(())
    }
}

/// Makes or replaces a plan. A lower limit stops new things; it deletes nothing.
pub async fn save_plan(
    tx: &mut PlatformTx,
    who: OperatorId,
    plan: &Plan,
) -> Result<(), TenancyError> {
    plan.check()?;
    sqlx::query(
        "INSERT INTO tenancy.plan
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
         ON CONFLICT (code) DO UPDATE SET name = $2, monthly = $3, currency = $4, products = $5,
             staff = $6, orders_per_month = $7, storage_bytes = $8, api_requests_per_day = $9,
             modules = $10",
    )
    .bind(&plan.code)
    .bind(&plan.name)
    .bind(plan.monthly.minor())
    .bind(plan.monthly.currency().code())
    .bind(plan.limits.products)
    .bind(plan.limits.staff)
    .bind(plan.limits.orders_per_month)
    .bind(plan.limits.storage_bytes)
    .bind(plan.limits.api_requests_per_day)
    .bind(&plan.modules)
    .execute(tx.conn())
    .await?;
    let detail = json!({ "plan": plan.code });
    trail::note(tx, Some(who), "plan.saved", None, detail).await?;
    Ok(())
}
