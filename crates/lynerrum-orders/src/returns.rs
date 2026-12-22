// SPDX-License-Identifier: AGPL-3.0-only
//! Goods that come back: asked for, approved, received, refunded.

use std::collections::BTreeMap;

use lynerrum_db::TenantTx;
use lynerrum_journal::{Data, Kind, append};
use lynerrum_kernel::{Money, VariantId};
use lynerrum_vault::Vault;
use uuid::Uuid;

use crate::change::{RefundRequest, close_unpaid, left, pay_back, refundable};
use crate::event::{What, record, seal_note, typed};
use crate::head::{Head, OrderState, PaymentState, lines};
use crate::view::{Return, ReturnState};
use crate::{OrderError, stock, view};

/// Asks to send goods back. `by_staff` is for goods that came back by themselves,
/// such as a parcel nobody accepted: then the time limit does not count.
#[allow(clippy::too_many_arguments)]
pub async fn request_return(
    tx: &mut TenantTx,
    vault: &Vault,
    order: Uuid,
    id: Uuid,
    units: &BTreeMap<VariantId, u32>,
    reason: &str,
    actor: &str,
    by_staff: bool,
) -> Result<(), OrderError> {
    let reason = typed(reason, "`reason` must have 1 to 1,000 characters")?;
    if units.is_empty() || units.values().any(|units| *units == 0) {
        return Err(OrderError::Invalid(
            "a return needs at least one unit of each line",
        ));
    }
    let head = Head::lock(tx, order).await?;
    if !matches!(
        head.state()?,
        OrderState::Fulfilling | OrderState::Completed
    ) {
        return Err(OrderError::WrongState(
            "nothing in this order can be returned",
        ));
    }
    let tenant = tx.tenant().0;
    let open: bool = sqlx::query_scalar(
        "SELECT completed_at IS NULL OR now() < completed_at + make_interval(days => return_days)
         FROM orders.head WHERE tenant_id = $1 AND order_id = $2",
    )
    .bind(tenant)
    .bind(order)
    .fetch_one(tx.conn())
    .await?;
    if !by_staff && (!open || head.return_days == 0) {
        return Err(OrderError::ReturnsClosed);
    }
    // Units in other returns that have not arrived yet. The order's lock covers them.
    let asked: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT l.variant_id, sum(l.quantity)::bigint FROM orders.return AS r
         JOIN orders.return_line AS l ON l.tenant_id = $1 AND l.return_id = r.return_id
         WHERE r.tenant_id = $1 AND r.order_id = $2 AND r.state IN ('requested', 'approved')
         GROUP BY l.variant_id",
    )
    .bind(tenant)
    .bind(order)
    .fetch_all(tx.conn())
    .await?;
    let asked: BTreeMap<Uuid, i64> = asked.into_iter().collect();
    let sold = lines(tx, order).await?;
    for (variant, units) in units {
        let line = sold
            .iter()
            .find(|line| line.variant_id == variant.0)
            .ok_or(OrderError::TooMany(*variant))?;
        let free = i64::from(line.dispatched - line.returned)
            - asked.get(&variant.0).copied().unwrap_or(0);
        if i64::from(*units) > free {
            return Err(OrderError::TooMany(*variant));
        }
    }
    let own = vault.tenant(tx.tenant());
    sqlx::query(
        "INSERT INTO orders.return (tenant_id, return_id, order_id, state, reason)
         VALUES ($1, $2, $3, 'requested', $4)",
    )
    .bind(tenant)
    .bind(id)
    .bind(order)
    .bind(seal_note(&own, &reason)?)
    .execute(tx.conn())
    .await?;
    for (variant, units) in units {
        sqlx::query(
            "INSERT INTO orders.return_line (tenant_id, return_id, variant_id, quantity)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(tenant)
        .bind(id)
        .bind(variant.0)
        .bind(units.cast_signed())
        .execute(tx.conn())
        .await?;
    }
    record(tx, &own, order, What::ReturnRequested, actor, None).await?;
    let data = Data::new()
        .reference("number", &head.number)
        .id("return_id", id);
    append(tx, Kind::ReturnRequested, order, data).await?;
    Ok(())
}

/// The next step of a return.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Approve,
    Reject,
    /// The goods are here: back on sale, or written off.
    Receive {
        restock: bool,
    },
    /// Returns this much money. `None` only if there is none to return: the order was
    /// free, its money went back already, or nobody paid and everything came back.
    Refund {
        amount: Option<Money>,
        staff: Option<Uuid>,
    },
}

/// Moves a return on. Each step happens once: a second call finds it in another
/// state.
pub async fn decide(
    tx: &mut TenantTx,
    vault: &Vault,
    id: Uuid,
    decision: Decision,
    actor: &str,
) -> Result<(), OrderError> {
    let tenant = tx.tenant().0;
    let order: Uuid = sqlx::query_scalar(
        "SELECT order_id FROM orders.return WHERE tenant_id = $1 AND return_id = $2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(tx.conn())
    .await?
    .ok_or(OrderError::NotFound)?;
    let mut head = Head::lock(tx, order).await?;
    let (from, to, what) = match decision {
        Decision::Approve => (
            ReturnState::Requested,
            ReturnState::Approved,
            What::ReturnApproved,
        ),
        Decision::Reject => (
            ReturnState::Requested,
            ReturnState::Rejected,
            What::ReturnRejected,
        ),
        Decision::Receive { restock } => (
            ReturnState::Approved,
            ReturnState::Received,
            if restock {
                What::ReturnReceived
            } else {
                What::ReturnWrittenOff
            },
        ),
        Decision::Refund { .. } => (
            ReturnState::Received,
            ReturnState::Refunded,
            What::ReturnClosed,
        ),
    };
    let amount = match decision {
        Decision::Refund { amount, .. } => amount,
        _ => None,
    };
    if amount.is_some_and(|amount| Some(amount.currency()) != head.currency().ok()) {
        return Err(OrderError::Invalid("`refund` is in another currency"));
    }
    let moved = sqlx::query(
        "UPDATE orders.return SET state = $4, refund = $5
         WHERE tenant_id = $1 AND return_id = $2 AND state = $3",
    )
    .bind(tenant)
    .bind(id)
    .bind(from.as_str())
    .bind(to.as_str())
    .bind(amount.map(Money::minor).filter(|minor| *minor > 0))
    .execute(tx.conn())
    .await?;
    if moved.rows_affected() != 1 {
        return Err(OrderError::WrongState(
            "the return is not in the state that comes before this one",
        ));
    }
    let own = vault.tenant(tx.tenant());
    record(tx, &own, order, what, actor, None).await?;
    let data = Data::new()
        .reference("number", &head.number)
        .id("return_id", id)
        .word("state", to.as_str());
    append(tx, Kind::ReturnChanged, order, data).await?;

    match decision {
        Decision::Approve | Decision::Reject => Ok(()),
        Decision::Receive { restock } => receive(tx, order, id, restock).await,
        Decision::Refund { amount, staff } => {
            if head.payment_state()? == PaymentState::Pending {
                return unpaid(tx, vault, &mut head, amount).await;
            }
            let Some(amount) = amount else {
                return match left(tx, &head).await? {
                    Some(left) if left.minor() > 0 => {
                        Err(OrderError::Invalid("say how much to refund in `refund`"))
                    }
                    _ => Ok(()),
                };
            };
            refundable(tx, &head).await?;
            let request = RefundRequest {
                refund: Uuid::now_v7(),
                payment: None,
                amount,
                reason: String::new(),
                restock: false,
                staff,
            };
            pay_back(tx, vault, &head, &request, Some(id)).await
        }
    }
}

async fn receive(
    tx: &mut TenantTx,
    order: Uuid,
    id: Uuid,
    restock: bool,
) -> Result<(), OrderError> {
    let tenant = tx.tenant().0;
    let units: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT variant_id, quantity FROM orders.return_line
         WHERE tenant_id = $1 AND return_id = $2 ORDER BY variant_id",
    )
    .bind(tenant)
    .bind(id)
    .fetch_all(tx.conn())
    .await?;
    for (variant, quantity) in &units {
        let back = sqlx::query(
            "UPDATE orders.line SET returned = returned + $4
             WHERE tenant_id = $1 AND order_id = $2 AND variant_id = $3
               AND $4 <= dispatched - returned",
        )
        .bind(tenant)
        .bind(order)
        .bind(variant)
        .bind(quantity)
        .execute(tx.conn())
        .await?;
        if back.rows_affected() != 1 {
            return Err(OrderError::TooMany(VariantId(*variant)));
        }
    }
    if restock {
        let units = units
            .into_iter()
            .map(|(variant, units)| (VariantId(variant), units.cast_unsigned()))
            .collect();
        stock::put_back(tx, order, Some(&units)).await?;
    }
    Ok(())
}

/// Closes a return of goods that nobody paid for. The order's one bill cannot be made
/// smaller, so this works only when everything is back.
async fn unpaid(
    tx: &mut TenantTx,
    vault: &Vault,
    head: &mut Head,
    amount: Option<Money>,
) -> Result<(), OrderError> {
    let all_back = lines(tx, head.order_id)
        .await?
        .iter()
        .all(|line| line.returned == line.quantity);
    if amount.is_some() || !all_back {
        return Err(OrderError::NotPaid);
    }
    close_unpaid(tx, vault, head).await
}

/// Returns, the newest first, those before `before` if given and in one state if
/// given. Each comes with its order's id and number.
pub async fn list_returns(
    tx: &mut TenantTx,
    vault: &Vault,
    state: Option<ReturnState>,
    before: Option<Uuid>,
    limit: i64,
) -> Result<Vec<(Return, Uuid, String)>, OrderError> {
    view::returns(
        tx,
        vault,
        view::Which::Page {
            state,
            before,
            limit,
        },
    )
    .await
}

/// One return.
pub async fn find_return(tx: &mut TenantTx, vault: &Vault, id: Uuid) -> Result<Return, OrderError> {
    let tenant = tx.tenant().0;
    let order: Option<Uuid> = sqlx::query_scalar(
        "SELECT order_id FROM orders.return WHERE tenant_id = $1 AND return_id = $2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_optional(tx.conn())
    .await?;
    let order = order.ok_or(OrderError::NotFound)?;
    view::returns(tx, vault, view::Which::Of(&[order]))
        .await?
        .into_iter()
        .map(|(one, ..)| one)
        .find(|one| one.id == id)
        .ok_or(OrderError::NotFound)
}
