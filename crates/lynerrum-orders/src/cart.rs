// SPDX-License-Identifier: AGPL-3.0-only
//! Carts. A cart remembers what and how many, never a price: it is priced again
//! every time somebody looks. Its secret is in the buyer's cookie; the database has
//! only a keyed hash.

use lynerrum_catalog::VariantInfo;
use lynerrum_db::TenantTx;
use lynerrum_identity::CustomerId;
use lynerrum_kernel::{Qty, VariantId};
use lynerrum_pricing::{PricingError, Quote, QuoteLineRequest};
use lynerrum_vault::Vault;
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::OrderError;
use crate::price::{Asked, Rules, price};
use crate::secret::Secret;

const TOKEN: &str = "orders.cart";
/// Different products in one cart. A quote takes no more than twice this.
pub const MAX_LINES: i64 = 100;
/// Most units of one product in a shopper's cart.
pub const MAX_QUANTITY: u32 = 10_000;
/// A cart nobody touches for this long is thrown away.
const KEEP_DAYS: i32 = 60;

/// A cart that was found or made.
pub struct Found {
    pub id: Uuid,
    /// Set when the browser must be given a new cookie.
    pub token: Option<Secret>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProblemCode {
    OutOfStock,
    LessStock,
    NotSold,
    PackSize,
    CouponNotValid,
    /// The shop's own offers are missing from the quote. It does not stop an order.
    RulesBusy,
}

/// Why a cart cannot be ordered as it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct CartProblem {
    /// Null when it is about the whole cart.
    #[schema(required)]
    pub variant_id: Option<Uuid>,
    pub code: ProblemCode,
    pub detail: String,
}

/// One product of a cart.
#[derive(Clone, Debug)]
pub struct CartLine {
    pub info: VariantInfo,
    pub quantity: u32,
    pub available: i64,
}

/// A cart as it is now.
#[derive(Clone, Debug)]
pub struct Cart {
    pub id: Uuid,
    /// Of the lines that can be bought. `None` if there are none.
    pub quote: Option<Quote>,
    pub lines: Vec<CartLine>,
    pub coupon: Option<String>,
    pub pincode: Option<String>,
    pub problems: Vec<CartProblem>,
}

/// Finds the cart of this visitor, locked. A customer who is signed in has one cart on
/// every device; what was put into the cart of this browser before joins it here. A
/// cart that belongs to a customer opens only to that customer, so the next person at
/// a shared computer starts with an empty one.
pub async fn locate(
    tx: &mut TenantTx,
    vault: &Vault,
    token: Option<&Secret>,
    customer: Option<CustomerId>,
) -> Result<Option<Uuid>, OrderError> {
    let own = vault.tenant(tx.tenant());
    let hash = token.map(|token| token.hash(&own, TOKEN)).transpose()?;
    let tenant = tx.tenant().0;
    // Both rows, always in the same order.
    let rows: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        "SELECT cart_id, customer_id FROM orders.cart
         WHERE tenant_id = $1 AND ((token_hash = $2 AND customer_id IS NULL) OR customer_id = $3)
         ORDER BY cart_id FOR UPDATE",
    )
    .bind(tenant)
    .bind(hash)
    .bind(customer.map(|id| id.0))
    .fetch_all(tx.conn())
    .await?;
    let theirs = rows.iter().find(|row| row.1.is_some()).map(|row| row.0);
    let loose = rows.iter().find(|row| row.1.is_none()).map(|row| row.0);
    let Some(customer) = customer else {
        return Ok(loose);
    };
    match (theirs, loose) {
        (Some(theirs), Some(loose)) => {
            merge(tx, loose, theirs).await?;
            Ok(Some(theirs))
        }
        (None, Some(loose)) => {
            sqlx::query(
                "UPDATE orders.cart SET customer_id = $3 WHERE tenant_id = $1 AND cart_id = $2",
            )
            .bind(tenant)
            .bind(loose)
            .bind(customer.0)
            .execute(tx.conn())
            .await?;
            Ok(Some(loose))
        }
        (theirs, None) => Ok(theirs),
    }
}

/// Quantities of the same product add up, up to the limits.
async fn merge(tx: &mut TenantTx, from: Uuid, into: Uuid) -> Result<(), OrderError> {
    let tenant = tx.tenant().0;
    sqlx::query(
        "INSERT INTO orders.cart_line AS l (tenant_id, cart_id, variant_id, quantity, added_at)
         SELECT $1, $3, variant_id, quantity, added_at FROM orders.cart_line
         WHERE tenant_id = $1 AND cart_id = $2
         ON CONFLICT (tenant_id, cart_id, variant_id) DO UPDATE
         SET quantity = LEAST(l.quantity + excluded.quantity, $4)",
    )
    .bind(tenant)
    .bind(from)
    .bind(into)
    .bind(MAX_QUANTITY.cast_signed())
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "DELETE FROM orders.cart_line WHERE tenant_id = $1 AND cart_id = $2 AND variant_id IN (
             SELECT variant_id FROM orders.cart_line WHERE tenant_id = $1 AND cart_id = $2
             ORDER BY added_at, variant_id OFFSET $3)",
    )
    .bind(tenant)
    .bind(into)
    .bind(MAX_LINES)
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "UPDATE orders.cart AS c
         SET coupon = COALESCE(o.coupon, c.coupon), pincode = COALESCE(o.pincode, c.pincode),
             updated_at = now()
         FROM orders.cart AS o
         WHERE c.tenant_id = $1 AND c.cart_id = $3 AND o.tenant_id = $1 AND o.cart_id = $2",
    )
    .bind(tenant)
    .bind(from)
    .bind(into)
    .execute(tx.conn())
    .await?;
    sqlx::query("DELETE FROM orders.cart WHERE tenant_id = $1 AND cart_id = $2")
        .bind(tenant)
        .bind(from)
        .execute(tx.conn())
        .await?;
    Ok(())
}

/// Like [`locate`], but makes a cart if there is none.
pub async fn open(
    tx: &mut TenantTx,
    vault: &Vault,
    token: Option<&Secret>,
    customer: Option<CustomerId>,
) -> Result<Found, OrderError> {
    if let Some(id) = locate(tx, vault, token, customer).await? {
        return Ok(Found { id, token: None });
    }
    let token = Secret::generate()?;
    let hash = token.hash(&vault.tenant(tx.tenant()), TOKEN)?;
    let tenant = tx.tenant().0;
    // Two first requests of one customer at the same moment make one cart.
    let id = sqlx::query_scalar(
        "INSERT INTO orders.cart AS c (tenant_id, cart_id, token_hash, customer_id)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (tenant_id, customer_id) DO UPDATE SET updated_at = now()
         RETURNING cart_id",
    )
    .bind(tenant)
    .bind(Uuid::now_v7())
    .bind(hash)
    .bind(customer.map(|id| id.0))
    .fetch_one(tx.conn())
    .await?;
    Ok(Found {
        id,
        token: Some(token),
    })
}

async fn touch(tx: &mut TenantTx, cart: Uuid) -> Result<(), OrderError> {
    let tenant = tx.tenant().0;
    sqlx::query("UPDATE orders.cart SET updated_at = now() WHERE tenant_id = $1 AND cart_id = $2")
        .bind(tenant)
        .bind(cart)
        .execute(tx.conn())
        .await?;
    Ok(())
}

/// Sets how many of a product are in the cart. 0 takes it out. The cart must be
/// locked, as [`open`] leaves it.
pub async fn set_line(
    tx: &mut TenantTx,
    cart: Uuid,
    variant: VariantId,
    quantity: u32,
) -> Result<(), OrderError> {
    let tenant = tx.tenant().0;
    if quantity == 0 {
        sqlx::query(
            "DELETE FROM orders.cart_line
             WHERE tenant_id = $1 AND cart_id = $2 AND variant_id = $3",
        )
        .bind(tenant)
        .bind(cart)
        .bind(variant.0)
        .execute(tx.conn())
        .await?;
        return touch(tx, cart).await;
    }
    if quantity > MAX_QUANTITY || Qty::new(quantity).is_none() {
        return Err(OrderError::Invalid("`quantity` must be from 0 to 10,000"));
    }
    let info = lynerrum_catalog::variants(tx, &[variant]).await?.pop();
    let info = info.filter(|info| info.sold).ok_or(OrderError::NotFound)?;
    if !quantity.is_multiple_of(info.pack_size) {
        return Err(PricingError::PackSize(vec![(variant, info.pack_size)]).into());
    }
    let left = lynerrum_stock::available(tx, &[variant]).await?;
    let available = left.get(&variant).copied().unwrap_or(0);
    if i64::from(quantity) > available {
        return Err(OrderError::OutOfStock { variant, available });
    }
    let written = sqlx::query(
        "INSERT INTO orders.cart_line (tenant_id, cart_id, variant_id, quantity)
         SELECT $1, $2, $3, $4
         WHERE EXISTS (SELECT FROM orders.cart_line
                       WHERE tenant_id = $1 AND cart_id = $2 AND variant_id = $3)
            OR (SELECT count(*) FROM orders.cart_line WHERE tenant_id = $1 AND cart_id = $2) < $5
         ON CONFLICT (tenant_id, cart_id, variant_id) DO UPDATE SET quantity = excluded.quantity",
    )
    .bind(tenant)
    .bind(cart)
    .bind(variant.0)
    .bind(quantity.cast_signed())
    .bind(MAX_LINES)
    .execute(tx.conn())
    .await?;
    if written.rows_affected() == 0 {
        return Err(OrderError::Invalid(
            "a cart holds at most 100 different products",
        ));
    }
    touch(tx, cart).await
}

/// Puts a coupon into the cart, or takes it out. A code that does not work now is
/// refused.
pub async fn set_coupon(
    tx: &mut TenantTx,
    vault: &Vault,
    cart: Uuid,
    code: Option<&str>,
) -> Result<(), OrderError> {
    let code = code
        .map(|code| code.trim().to_uppercase())
        .filter(|code| !code.is_empty());
    if code.as_ref().is_some_and(|code| code.chars().count() > 40) {
        return Err(PricingError::CouponNotValid.into());
    }
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE orders.cart SET coupon = $3, updated_at = now()
         WHERE tenant_id = $1 AND cart_id = $2",
    )
    .bind(tenant)
    .bind(cart)
    .bind(&code)
    .execute(tx.conn())
    .await?;
    if code.is_some() {
        // The shop's extensions cannot make a code work, so they are not asked.
        let now = read(tx, vault, cart, &mut Rules::without()).await?;
        let refused = |problem: &CartProblem| problem.code == ProblemCode::CouponNotValid;
        if now.is_some_and(|now| now.problems.iter().any(refused)) {
            return Err(PricingError::CouponNotValid.into());
        }
    }
    Ok(())
}

/// Remembers where to deliver, so that the cart's total includes it.
pub async fn set_pincode(
    tx: &mut TenantTx,
    cart: Uuid,
    pincode: Option<&str>,
) -> Result<(), OrderError> {
    if let Some(pincode) = pincode
        && (pincode.len() != 6
            || pincode.starts_with('0')
            || !pincode.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(OrderError::Invalid("`pincode` must be six digits"));
    }
    let tenant = tx.tenant().0;
    sqlx::query(
        "UPDATE orders.cart SET pincode = $3, updated_at = now()
         WHERE tenant_id = $1 AND cart_id = $2",
    )
    .bind(tenant)
    .bind(cart)
    .bind(pincode)
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// What is in the cart, for [`crate::place`]: the lines and the coupon.
pub async fn contents(
    tx: &mut TenantTx,
    cart: Uuid,
) -> Result<(Vec<QuoteLineRequest>, Option<String>), OrderError> {
    let tenant = tx.tenant().0;
    let rows: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT variant_id, quantity FROM orders.cart_line
         WHERE tenant_id = $1 AND cart_id = $2 ORDER BY added_at, variant_id",
    )
    .bind(tenant)
    .bind(cart)
    .fetch_all(tx.conn())
    .await?;
    let coupon =
        sqlx::query_scalar("SELECT coupon FROM orders.cart WHERE tenant_id = $1 AND cart_id = $2")
            .bind(tenant)
            .bind(cart)
            .fetch_one(tx.conn())
            .await?;
    let lines = rows
        .into_iter()
        .map(|(variant_id, quantity)| QuoteLineRequest {
            variant_id,
            quantity: quantity.cast_unsigned(),
        })
        .collect();
    Ok((lines, coupon))
}

/// Takes everything out, after the order was placed.
pub async fn clear(tx: &mut TenantTx, cart: Uuid) -> Result<(), OrderError> {
    let tenant = tx.tenant().0;
    sqlx::query("DELETE FROM orders.cart_line WHERE tenant_id = $1 AND cart_id = $2")
        .bind(tenant)
        .bind(cart)
        .execute(tx.conn())
        .await?;
    sqlx::query(
        "UPDATE orders.cart SET coupon = NULL, updated_at = now()
         WHERE tenant_id = $1 AND cart_id = $2",
    )
    .bind(tenant)
    .bind(cart)
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// The cart with today's prices and stock. What cannot be bought stays in the list with
/// a problem, and is not in the quote. `None` while a question waits in `rules`: commit,
/// call [`Rules::run`], and read again.
pub async fn read(
    tx: &mut TenantTx,
    vault: &Vault,
    cart: Uuid,
    rules: &mut Rules,
) -> Result<Option<Cart>, OrderError> {
    let (wanted, coupon) = contents(tx, cart).await?;
    let tenant = tx.tenant().0;
    let pincode: Option<String> =
        sqlx::query_scalar("SELECT pincode FROM orders.cart WHERE tenant_id = $1 AND cart_id = $2")
            .bind(tenant)
            .bind(cart)
            .fetch_one(tx.conn())
            .await?;
    let ids: Vec<VariantId> = wanted
        .iter()
        .map(|line| VariantId(line.variant_id))
        .collect();
    let infos = lynerrum_catalog::variants(tx, &ids).await?;
    let left = lynerrum_stock::available(tx, &ids).await?;
    let mut answer = Cart {
        id: cart,
        quote: None,
        lines: Vec::with_capacity(wanted.len()),
        coupon: coupon.clone(),
        pincode: pincode.clone(),
        problems: Vec::new(),
    };
    let mut good = Vec::with_capacity(wanted.len());
    for line in wanted {
        let id = VariantId(line.variant_id);
        let Some(info) = infos.iter().find(|info| info.id == id).cloned() else {
            answer.problem(Some(id), ProblemCode::NotSold, "This is no longer sold.");
            continue;
        };
        let available = left.get(&id).copied().unwrap_or(0).max(0);
        let quantity = line.quantity;
        if !info.sold {
            answer.problem(Some(id), ProblemCode::NotSold, "This is no longer sold.");
        } else if available == 0 {
            answer.problem(Some(id), ProblemCode::OutOfStock, "This has sold out.");
        } else if i64::from(quantity) > available {
            let detail = format!("Only {available} are left.");
            answer.problem(Some(id), ProblemCode::LessStock, detail);
        } else if !quantity.is_multiple_of(info.pack_size) {
            let detail = format!("This is sold in packs of {}.", info.pack_size);
            answer.problem(Some(id), ProblemCode::PackSize, detail);
        } else {
            good.push(line);
        }
        answer.lines.push(CartLine {
            info,
            quantity,
            available,
        });
    }
    let mut coupon = coupon;
    // Each turn takes out what stands in the way, so this ends.
    while !good.is_empty() {
        let asked = Asked {
            lines: &good,
            coupon: coupon.as_deref(),
            pincode: pincode.as_deref(),
            price_list: None,
        };
        match price(tx, vault, &asked, rules).await {
            Ok(None) => return Ok(None),
            Ok(Some(priced)) => {
                answer.quote = Some(priced.quote);
                if rules.skipped() {
                    let detail = "This shop's own offers are not in this total yet. \
                                  Look again in a moment.";
                    answer.problem(None, ProblemCode::RulesBusy, detail);
                }
                break;
            }
            Err(OrderError::Pricing(PricingError::CouponNotValid)) if coupon.is_some() => {
                coupon = None;
                let detail = "This code does not work for this cart now.";
                answer.problem(None, ProblemCode::CouponNotValid, detail);
            }
            Err(OrderError::Pricing(PricingError::NotSold(gone))) if !gone.is_empty() => {
                good.retain(|line| !gone.contains(&VariantId(line.variant_id)));
                for id in gone {
                    answer.problem(Some(id), ProblemCode::NotSold, "This has no price now.");
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(Some(answer))
}

impl Cart {
    fn problem(
        &mut self,
        variant: Option<VariantId>,
        code: ProblemCode,
        detail: impl Into<String>,
    ) {
        self.problems.push(CartProblem {
            variant_id: variant.map(|id| id.0),
            code,
            detail: detail.into(),
        });
    }

    /// What a visitor without a cart sees.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            id: Uuid::nil(),
            quote: None,
            lines: Vec::new(),
            coupon: None,
            pincode: None,
            problems: Vec::new(),
        }
    }
}

/// Throws away carts nobody has touched for a long time.
pub async fn purge(tx: &mut TenantTx, limit: i64) -> Result<u64, OrderError> {
    let tenant = tx.tenant().0;
    let gone = sqlx::query(
        "DELETE FROM orders.cart WHERE tenant_id = $1 AND cart_id IN (
             SELECT cart_id FROM orders.cart
             WHERE tenant_id = $1 AND updated_at < now() - make_interval(days => $2)
             LIMIT $3)",
    )
    .bind(tenant)
    .bind(KEEP_DAYS)
    .bind(limit)
    .execute(tx.conn())
    .await?;
    Ok(gone.rows_affected())
}
