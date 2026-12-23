// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeSet;

use lynerrum_catalog::VariantInfo;
use lynerrum_db::TenantTx;
use lynerrum_kernel::{Currency, Money, VariantId};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::quote::{Discount, Value};
use crate::{PricingError, base_list, find_base};

const MAX_SCOPE: usize = 500;
const MAX_PROMOTIONS: i64 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PromotionKind {
    Percent,
    Amount,
}

/// A discount for a time. With a code it is a coupon; without one it applies by
/// itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct Promotion {
    pub id: Uuid,
    pub name: String,
    pub code: Option<String>,
    pub kind: PromotionKind,
    pub percent_bp: Option<i32>,
    pub amount: Option<Money>,
    pub min_total: Option<Money>,
    pub category_ids: Vec<Uuid>,
    pub product_ids: Vec<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub starts_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(value_type = Option<String>, format = DateTime)]
    pub ends_at: Option<OffsetDateTime>,
    pub max_uses: Option<i64>,
    pub uses: i64,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PromotionInput {
    pub name: String,
    pub code: Option<String>,
    pub kind: PromotionKind,
    pub percent_bp: Option<i32>,
    pub amount: Option<Money>,
    pub min_total: Option<Money>,
    /// With `product_ids`, what it is for. Both empty means everything.
    pub category_ids: Vec<Uuid>,
    pub product_ids: Vec<Uuid>,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub starts_at: OffsetDateTime,
    #[serde(default, with = "time::serde::rfc3339::option")]
    #[schema(value_type = Option<String>, format = DateTime)]
    pub ends_at: Option<OffsetDateTime>,
    pub max_uses: Option<i64>,
    pub active: bool,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    name: String,
    code: Option<String>,
    percent_bp: Option<i32>,
    amount: Option<i64>,
    min_total: Option<i64>,
    category_ids: Vec<Uuid>,
    product_ids: Vec<Uuid>,
    starts_at: OffsetDateTime,
    ends_at: Option<OffsetDateTime>,
    max_uses: Option<i64>,
    uses: i64,
    active: bool,
    activated_at: Option<OffsetDateTime>,
}

impl Row {
    fn show(self, currency: Currency) -> Promotion {
        Promotion {
            id: self.id,
            name: self.name,
            code: self.code,
            kind: if self.percent_bp.is_some() {
                PromotionKind::Percent
            } else {
                PromotionKind::Amount
            },
            percent_bp: self.percent_bp,
            amount: self.amount.map(|amount| Money::new(amount, currency)),
            min_total: self.min_total.map(|amount| Money::new(amount, currency)),
            category_ids: self.category_ids,
            product_ids: self.product_ids,
            starts_at: self.starts_at,
            ends_at: self.ends_at,
            max_uses: self.max_uses,
            uses: self.uses,
            active: self.active,
        }
    }

    /// From when it ran, if it was ever on.
    fn from(&self) -> Option<OffsetDateTime> {
        self.activated_at.map(|at| at.max(self.starts_at))
    }

    fn is_for(&self, info: &VariantInfo, categories: &BTreeSet<Uuid>) -> bool {
        (self.product_ids.is_empty() && self.category_ids.is_empty())
            || self.product_ids.contains(&info.product_id)
            || info.category_ids.iter().any(|id| categories.contains(id))
    }
}

/// Every promotion, newest first.
pub async fn promotions(tx: &mut TenantTx) -> Result<Vec<Promotion>, PricingError> {
    let Some(base) = find_base(tx).await? else {
        return Ok(Vec::new());
    };
    let currency = base.currency()?;
    let tenant = tx.tenant().0;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, name, code, percent_bp, amount, min_total, category_ids, product_ids,
                starts_at, ends_at, max_uses, uses, active, activated_at
         FROM pricing.promotion WHERE tenant_id = $1 ORDER BY id DESC",
    )
    .bind(tenant)
    .fetch_all(tx.conn())
    .await?;
    Ok(rows.into_iter().map(|row| row.show(currency)).collect())
}

/// Codes are upper case, so that a buyer may type them in any way.
fn normal(code: &str) -> Option<String> {
    let code = code.trim().to_ascii_uppercase();
    let valid = (3..=32).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-');
    valid.then_some(code)
}

/// Brings an input to its stored form.
fn check(input: &PromotionInput, currency: Currency) -> Result<PromotionInput, PricingError> {
    let invalid = |reason: &str| Err(PricingError::Invalid(reason.into()));
    let name = input.name.chars().count();
    if !(1..=100).contains(&name)
        || input.name.trim() != input.name
        || input.name.chars().any(char::is_control)
    {
        return invalid("`name` must have 1 to 100 characters, without spaces around it");
    }
    let code = match &input.code {
        None => None,
        Some(code) => match normal(code) {
            Some(code) => Some(code),
            None => {
                return invalid("`code` must be 3 to 32 letters, digits and hyphens");
            }
        },
    };
    match (input.kind, input.percent_bp, input.amount) {
        (PromotionKind::Percent, Some(1..=10_000), None) => {}
        (PromotionKind::Amount, None, Some(amount)) if amount.minor() > 0 => {}
        _ => {
            return invalid(
                "a percent promotion needs `percent_bp` from 1 to 10000 and no `amount`; an \
                 amount promotion needs an `amount` above 0 and no `percent_bp`",
            );
        }
    }
    for money in [input.amount, input.min_total].into_iter().flatten() {
        if money.currency() != currency || money.minor() < 0 {
            return invalid("amounts must be in the shop's currency and not negative");
        }
    }
    if input.max_uses.is_some_and(|uses| uses < 1) {
        return invalid("`max_uses` must be above 0");
    }
    if input.ends_at.is_some_and(|end| end <= input.starts_at) {
        return invalid("`ends_at` must be after `starts_at`");
    }
    if input.category_ids.len() > MAX_SCOPE || input.product_ids.len() > MAX_SCOPE {
        return invalid("a promotion can name 500 categories and 500 products at most");
    }
    Ok(PromotionInput {
        code,
        ..input.clone()
    })
}

async fn check_scope(tx: &mut TenantTx, input: &PromotionInput) -> Result<(), PricingError> {
    let categories: BTreeSet<Uuid> = lynerrum_catalog::descendants(tx, &input.category_ids)
        .await?
        .into_iter()
        .collect();
    if !input.category_ids.iter().all(|id| categories.contains(id)) {
        return Err(PricingError::Invalid(
            "`category_ids` has an unknown category".into(),
        ));
    }
    let wanted: BTreeSet<Uuid> = input.product_ids.iter().copied().collect();
    let ids: Vec<Uuid> = wanted.iter().copied().collect();
    if lynerrum_catalog::products(tx, &ids).await?.len() != wanted.len() {
        return Err(PricingError::Invalid(
            "`product_ids` has an unknown product".into(),
        ));
    }
    Ok(())
}

fn taken(error: sqlx::Error) -> PricingError {
    let duplicate = error
        .as_database_error()
        .is_some_and(sqlx::error::DatabaseError::is_unique_violation);
    if duplicate {
        PricingError::CodeTaken
    } else {
        error.into()
    }
}

pub async fn create_promotion(
    tx: &mut TenantTx,
    input: &PromotionInput,
) -> Result<Promotion, PricingError> {
    let currency = base_list(tx).await?.currency()?;
    let input = check(input, currency)?;
    check_scope(tx, &input).await?;
    let tenant = tx.tenant().0;
    let row: Option<Row> = sqlx::query_as(
        "INSERT INTO pricing.promotion
             (tenant_id, id, name, code, kind, percent_bp, amount, min_total, category_ids,
              product_ids, starts_at, ends_at, max_uses, active, activated_at)
         SELECT $1, $2, $3, $4, CASE WHEN $5::integer IS NULL THEN 'amount' ELSE 'percent' END,
                $5, $6, $7, $8, $9, $10, $11, $12, $13, CASE WHEN $13 THEN now() END
         WHERE (SELECT count(*) FROM pricing.promotion WHERE tenant_id = $1) < $14
         RETURNING id, name, code, percent_bp, amount, min_total, category_ids, product_ids,
                   starts_at, ends_at, max_uses, uses, active, activated_at",
    )
    .bind(tenant)
    .bind(Uuid::now_v7())
    .bind(&input.name)
    .bind(&input.code)
    .bind(input.percent_bp)
    .bind(input.amount.map(Money::minor))
    .bind(input.min_total.map(Money::minor))
    .bind(&input.category_ids)
    .bind(&input.product_ids)
    .bind(input.starts_at)
    .bind(input.ends_at)
    .bind(input.max_uses)
    .bind(input.active)
    .bind(MAX_PROMOTIONS)
    .fetch_optional(tx.conn())
    .await
    .map_err(taken)?;
    let row = row.ok_or(PricingError::NotAllowed(
        "a shop can have 1,000 promotions at most",
    ))?;
    Ok(row.show(currency))
}

/// Changes a promotion. Once it has begun, only its name, its end, its limit and
/// whether it is on can change, and once it is over it stays over. What ran in the
/// past decides whether a "lowest price" is honest, so the past cannot be edited.
pub async fn update_promotion(
    tx: &mut TenantTx,
    id: Uuid,
    input: &PromotionInput,
) -> Result<Promotion, PricingError> {
    let currency = base_list(tx).await?.currency()?;
    let mut input = check(input, currency)?;
    check_scope(tx, &input).await?;
    let tenant = tx.tenant().0;
    let known: Option<Row> = sqlx::query_as(
        "SELECT id, name, code, percent_bp, amount, min_total, category_ids, product_ids,
                starts_at, ends_at, max_uses, uses, active, activated_at
         FROM pricing.promotion WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(tx.conn())
    .await?;
    let known = known.ok_or(PricingError::NotFound)?;
    let now = crate::now(tx).await?;
    let mut activated_at = input.active.then_some(known.activated_at.unwrap_or(now));

    if known.from().is_some_and(|from| from <= now) {
        let same = known.code == input.code
            && known.percent_bp == input.percent_bp
            && known.amount == input.amount.map(Money::minor)
            && known.min_total == input.min_total.map(Money::minor)
            && known.category_ids == input.category_ids
            && known.product_ids == input.product_ids
            && known.starts_at == input.starts_at;
        if !same {
            return Err(PricingError::NotAllowed(
                "this promotion has begun: only its name, end, limit and state can change",
            ));
        }
        let over = known.ends_at.is_some_and(|end| end <= now);
        if over && (known.ends_at != input.ends_at || (input.active && !known.active)) {
            return Err(PricingError::NotAllowed(
                "this promotion is over: make a new one",
            ));
        }
        activated_at = known.activated_at;
        if !over && !input.active {
            input.ends_at = Some(now.max(input.starts_at));
        } else if !over && input.ends_at.is_some_and(|end| end < now) {
            return Err(PricingError::Invalid("`ends_at` is in the past".into()));
        }
    }
    if input.max_uses.is_some_and(|most| most < known.uses) {
        return Err(PricingError::Invalid(format!(
            "`max_uses` cannot be below the {} uses so far",
            known.uses
        )));
    }

    let row: Row = sqlx::query_as(
        "UPDATE pricing.promotion
         SET name = $3, code = $4,
             kind = CASE WHEN $5::integer IS NULL THEN 'amount' ELSE 'percent' END,
             percent_bp = $5, amount = $6, min_total = $7, category_ids = $8,
             product_ids = $9, starts_at = $10, ends_at = $11, max_uses = $12, active = $13,
             activated_at = $14
         WHERE tenant_id = $1 AND id = $2
         RETURNING id, name, code, percent_bp, amount, min_total, category_ids, product_ids,
                   starts_at, ends_at, max_uses, uses, active, activated_at",
    )
    .bind(tenant)
    .bind(id)
    .bind(&input.name)
    .bind(&input.code)
    .bind(input.percent_bp)
    .bind(input.amount.map(Money::minor))
    .bind(input.min_total.map(Money::minor))
    .bind(&input.category_ids)
    .bind(&input.product_ids)
    .bind(input.starts_at)
    .bind(input.ends_at)
    .bind(input.max_uses)
    .bind(input.active)
    .bind(activated_at)
    .fetch_one(tx.conn())
    .await
    .map_err(taken)?;
    Ok(row.show(currency))
}

/// Uses the promotions of a quote ([`crate::Quote::promotion_ids`]) for one order.
/// Call it in the transaction that places the order: if it fails, the order must
/// not be placed. The same order counts once, however often this is called.
pub async fn redeem(
    tx: &mut TenantTx,
    promotions: &[Uuid],
    order: Uuid,
) -> Result<(), PricingError> {
    let tenant = tx.tenant().0;
    let in_order: BTreeSet<Uuid> = promotions.iter().copied().collect();
    for id in in_order {
        // The lock makes a second call for the same order wait for the first.
        let locked: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM pricing.promotion WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
        )
        .bind(tenant)
        .bind(id)
        .fetch_optional(tx.conn())
        .await?;
        if locked.is_none() {
            return Err(PricingError::NotFound);
        }
        let recorded = sqlx::query(
            "INSERT INTO pricing.redemption (tenant_id, order_id, promotion_id)
             VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
        )
        .bind(tenant)
        .bind(order)
        .bind(id)
        .execute(tx.conn())
        .await?;
        if recorded.rows_affected() == 0 {
            continue;
        }
        let used = sqlx::query(
            "UPDATE pricing.promotion SET uses = uses + 1
             WHERE tenant_id = $1 AND id = $2 AND active
               AND starts_at <= now() AND (ends_at IS NULL OR ends_at > now())
               AND (max_uses IS NULL OR uses < max_uses)",
        )
        .bind(tenant)
        .bind(id)
        .execute(tx.conn())
        .await?;
        if used.rows_affected() == 0 {
            return Err(PricingError::PromotionUsedUp);
        }
    }
    Ok(())
}

/// Gives back what an order used, when it lapses or is cancelled before payment.
/// Calling it again changes nothing. Returns how many uses were given back.
pub async fn release_redemptions(tx: &mut TenantTx, order: Uuid) -> Result<u64, PricingError> {
    let tenant = tx.tenant().0;
    let promotions: Vec<Uuid> = sqlx::query_scalar(
        "SELECT p.id FROM pricing.promotion AS p
         WHERE p.tenant_id = $1 AND EXISTS (
             SELECT FROM pricing.redemption AS r
             WHERE r.tenant_id = $1 AND r.order_id = $2 AND r.promotion_id = p.id)
         ORDER BY p.id FOR UPDATE",
    )
    .bind(tenant)
    .bind(order)
    .fetch_all(tx.conn())
    .await?;
    let mut released = 0;
    for id in promotions {
        let gone = sqlx::query(
            "DELETE FROM pricing.redemption
             WHERE tenant_id = $1 AND order_id = $2 AND promotion_id = $3",
        )
        .bind(tenant)
        .bind(order)
        .bind(id)
        .execute(tx.conn())
        .await?;
        if gone.rows_affected() == 1 {
            sqlx::query(
                "UPDATE pricing.promotion SET uses = uses - 1 WHERE tenant_id = $1 AND id = $2",
            )
            .bind(tenant)
            .bind(id)
            .execute(tx.conn())
            .await?;
            released += 1;
        }
    }
    Ok(released)
}

/// The promotions without a code that ever ran.
pub(crate) struct Runs {
    rows: Vec<(Row, BTreeSet<Uuid>)>,
}

impl Runs {
    pub(crate) async fn load(tx: &mut TenantTx) -> Result<Self, PricingError> {
        let tenant = tx.tenant().0;
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT id, name, code, percent_bp, amount, min_total, category_ids, product_ids,
                    starts_at, ends_at, max_uses, uses, active, activated_at
             FROM pricing.promotion
             WHERE tenant_id = $1 AND code IS NULL AND activated_at IS NOT NULL
               AND starts_at <= now()",
        )
        .bind(tenant)
        .fetch_all(tx.conn())
        .await?;
        Ok(Self {
            rows: with_categories(tx, rows).await?,
        })
    }

    /// Whether a promotion lowered this product's price at any time in the window.
    pub(crate) fn touched(
        &self,
        info: &VariantInfo,
        from: OffsetDateTime,
        to: OffsetDateTime,
    ) -> bool {
        self.rows.iter().any(|(row, categories)| {
            row.from().is_some_and(|start| start < to)
                && row.ends_at.is_none_or(|end| end > from)
                && row.is_for(info, categories)
        })
    }
}

/// Adds to each promotion its categories and all inside them.
async fn with_categories(
    tx: &mut TenantTx,
    rows: Vec<Row>,
) -> Result<Vec<(Row, BTreeSet<Uuid>)>, PricingError> {
    let mut done = Vec::with_capacity(rows.len());
    for row in rows {
        let categories = if row.category_ids.is_empty() {
            BTreeSet::new()
        } else {
            let all = lynerrum_catalog::descendants(tx, &row.category_ids).await?;
            all.into_iter().collect()
        };
        done.push((row, categories));
    }
    Ok(done)
}

/// What can lower the price of a cart now.
pub(crate) struct Offers {
    pub automatic: Vec<Discount>,
    pub coupon: Option<(String, Discount)>,
}

/// Loads the promotions running at `now` that apply by themselves, and the one with
/// the buyer's code.
pub(crate) async fn offers(
    tx: &mut TenantTx,
    coupon: Option<&str>,
    now: OffsetDateTime,
    cart: &[VariantInfo],
) -> Result<Offers, PricingError> {
    let coupon = match coupon.map(str::trim).filter(|code| !code.is_empty()) {
        None => None,
        Some(code) => Some(normal(code).ok_or(PricingError::CouponNotValid)?),
    };
    let tenant = tx.tenant().0;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id, name, code, percent_bp, amount, min_total, category_ids, product_ids,
                starts_at, ends_at, max_uses, uses, active, activated_at
         FROM pricing.promotion
         WHERE tenant_id = $1 AND (code IS NULL OR code = $2) AND active
           AND starts_at <= $3 AND (ends_at IS NULL OR ends_at > $3)
           AND (max_uses IS NULL OR uses < max_uses)
         ORDER BY id",
    )
    .bind(tenant)
    .bind(&coupon)
    .bind(now)
    .fetch_all(tx.conn())
    .await?;
    let mut offers = Offers {
        automatic: Vec::new(),
        coupon: None,
    };
    for (row, categories) in with_categories(tx, rows).await? {
        let all = row.product_ids.is_empty() && row.category_ids.is_empty();
        let only: BTreeSet<VariantId> = cart
            .iter()
            .filter(|info| row.is_for(info, &categories))
            .map(|info| info.id)
            .collect();
        let value = match (row.percent_bp, row.amount) {
            (Some(bp), _) => {
                Value::Percent(u32::try_from(bp).map_err(|_| PricingError::Broken("a promotion"))?)
            }
            (None, Some(amount)) => Value::Amount(amount),
            (None, None) => return Err(PricingError::Broken("a promotion")),
        };
        let discount = Discount {
            id: row.id,
            label: row.name,
            value,
            min_total: row.min_total,
            only: (!all).then_some(only),
        };
        match row.code {
            Some(code) => offers.coupon = Some((code, discount)),
            None => offers.automatic.push(discount),
        }
    }
    if coupon.is_some() && offers.coupon.is_none() {
        return Err(PricingError::CouponNotValid);
    }
    Ok(offers)
}
