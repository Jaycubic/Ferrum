// SPDX-License-Identifier: AGPL-3.0-only
//! Orders as people see them.

use std::collections::BTreeMap;

use lynerrum_db::TenantTx;
use lynerrum_identity::{Address, CustomerId};
use lynerrum_kernel::{Currency, Money};
use lynerrum_pricing::QuoteStep;
use lynerrum_vault::Vault;
use serde::Serialize;
use sqlx::types::Json;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::OrderError;
use crate::event::{INTERNAL, open_note, text};
use crate::head::{Buyer, OrderState, PaymentState, email_index, words};
use crate::place::TOKEN;
use crate::secret::Secret;

words! {
    ReturnState {
        Requested = "requested",
        Approved = "approved",
        Received = "received",
        Refunded = "refunded",
        Rejected = "rejected",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct Quantity {
    pub variant_id: Uuid,
    pub quantity: i32,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct OrderLine {
    pub variant_id: Uuid,
    pub sku: String,
    pub title: String,
    #[schema(required)]
    pub hsn: Option<String>,
    pub quantity: i32,
    pub unit: Money,
    pub total: Money,
    pub tax: Money,
    pub tax_rate_bp: i32,
    pub dispatched: i32,
    pub returned: i32,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Shipment {
    pub id: Uuid,
    pub carrier: String,
    #[schema(required)]
    pub tracking: Option<String>,
    pub lines: Vec<Quantity>,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub dispatched_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    #[schema(value_type = Option<String>, format = DateTime, required)]
    pub delivered_at: Option<OffsetDateTime>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Return {
    pub id: Uuid,
    pub state: ReturnState,
    pub reason: String,
    pub lines: Vec<Quantity>,
    #[schema(required)]
    pub refund: Option<Money>,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub created_at: OffsetDateTime,
}

/// Money that should have gone back, but the gateway refused. Somebody must ask for the
/// refund again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct RefusedRefund {
    /// For the new refund. It is not always the payment that settled the order: a
    /// buyer who was charged twice has two.
    pub payment_id: Uuid,
    pub amount: Money,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Event {
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub at: OffsetDateTime,
    pub text: String,
    /// Who did it. For a buyer: `You`, `The shop` or `Lynerrum`.
    pub actor: String,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = OrderOrganisation)]
pub struct Organisation {
    pub id: Uuid,
    pub name: String,
}

#[derive(Clone, Serialize, ToSchema)]
pub struct Order {
    pub id: Uuid,
    pub number: String,
    pub state: OrderState,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub placed_at: OffsetDateTime,
    pub lines: Vec<OrderLine>,
    pub steps: Vec<QuoteStep>,
    pub subtotal: Money,
    pub discount: Money,
    pub shipping_cost: Money,
    pub tax: Money,
    pub total: Money,
    pub refunded: Money,
    #[schema(value_type = String)]
    pub payment_method: String,
    pub payment_state: PaymentState,
    /// Empty when the reader may not see personal data, or the buyer was erased.
    pub email: String,
    pub shipping: Address,
    #[schema(required)]
    pub billing: Option<Address>,
    #[schema(required)]
    pub gstin: Option<String>,
    #[schema(required)]
    pub po_number: Option<String>,
    #[schema(required)]
    pub organisation: Option<Organisation>,
    pub shipments: Vec<Shipment>,
    pub returns: Vec<Return>,
    /// Refunds that need attention. For a buyer always empty.
    pub refused_refunds: Vec<RefusedRefund>,
    pub events: Vec<Event>,
    /// Only in the answer to the buyer who placed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(skip)]
    pub payment: Uuid,
}

/// Who reads an order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Audience {
    /// The person or organisation that bought.
    Buyer,
    /// Staff. `personal` says whether they may see who the buyer is.
    Staff { personal: bool },
}

/// Whose orders to look among.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Customer(CustomerId),
    Organisation(Uuid),
}

impl Owner {
    fn ids(self) -> (Option<Uuid>, Option<Uuid>) {
        match self {
            Self::Customer(id) => (Some(id.0), None),
            Self::Organisation(id) => (None, Some(id)),
        }
    }
}

/// Which orders to list. Everything left out does not matter.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub owner: Option<Owner>,
    pub state: Option<OrderState>,
    /// The beginning of a number, or a whole email address.
    pub q: Option<String>,
    pub from: Option<OffsetDateTime>,
    pub to: Option<OffsetDateTime>,
    /// Only orders with a refund that the gateway refused and nobody asked for again.
    pub refused_refunds: bool,
    /// The last order of the page before.
    pub after: Option<Uuid>,
}

/// The ids of orders, the newest first.
pub async fn list(
    tx: &mut TenantTx,
    vault: &Vault,
    filter: &Filter,
    limit: i64,
) -> Result<Vec<Uuid>, OrderError> {
    let own = vault.tenant(tx.tenant());
    let q = filter.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let (mut number, mut email) = (None, None);
    match q {
        Some(q) if q.contains('@') => email = Some(email_index(&own, q)?),
        Some(q) => number = Some(q.to_uppercase()),
        None => {}
    }
    let only: Option<Vec<Uuid>> = if filter.refused_refunds {
        let refused = lynerrum_payments::unreturned(tx, None).await?;
        Some(refused.into_iter().map(|one| one.order).collect())
    } else {
        None
    };
    let (customer, organisation) = filter.owner.map_or((None, None), Owner::ids);
    let tenant = tx.tenant().0;
    Ok(sqlx::query_scalar(
        "SELECT h.order_id FROM orders.head AS h
         WHERE h.tenant_id = $1
           AND ($2::uuid IS NULL OR h.customer_id = $2)
           AND ($3::uuid IS NULL OR h.organisation_id = $3)
           AND ($4::text IS NULL OR h.state = $4)
           AND ($5::text IS NULL OR starts_with(h.number, $5))
           AND ($6::bytea IS NULL OR h.email_index = $6)
           AND ($7::timestamptz IS NULL OR h.placed_at >= $7)
           AND ($8::timestamptz IS NULL OR h.placed_at < $8)
           AND ($9::uuid IS NULL OR (h.placed_at, h.order_id) < (
               SELECT placed_at, order_id FROM orders.head WHERE tenant_id = $1 AND order_id = $9))
           AND ($11::uuid[] IS NULL OR h.order_id = ANY ($11))
         ORDER BY h.placed_at DESC, h.order_id DESC
         LIMIT $10",
    )
    .bind(tenant)
    .bind(customer)
    .bind(organisation)
    .bind(filter.state.map(OrderState::as_str))
    .bind(number)
    .bind(email)
    .bind(filter.from)
    .bind(filter.to)
    .bind(filter.after)
    .bind(limit)
    .bind(only)
    .fetch_all(tx.conn())
    .await?)
}

/// How many orders are in each state, for the tabs of a list.
pub async fn counts(tx: &mut TenantTx) -> Result<BTreeMap<&'static str, i64>, OrderError> {
    let tenant = tx.tenant().0;
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT state, count(*) FROM orders.head WHERE tenant_id = $1 GROUP BY state",
    )
    .bind(tenant)
    .fetch_all(tx.conn())
    .await?;
    let mut counts: BTreeMap<&'static str, i64> = OrderState::ALL
        .iter()
        .map(|state| (state.as_str(), 0))
        .collect();
    for (state, count) in rows {
        let state = OrderState::parse(&state).ok_or(OrderError::Broken("an order's state"))?;
        counts.insert(state.as_str(), count);
    }
    Ok(counts)
}

/// The newest order in which a parcel with this product reached the customer. Only
/// such a customer may review the product.
pub async fn delivered(
    tx: &mut TenantTx,
    customer: CustomerId,
    product: Uuid,
) -> Result<Option<Uuid>, OrderError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_scalar(
        "SELECT h.order_id
         FROM orders.head AS h
         JOIN orders.line AS l
             ON l.tenant_id = $1 AND l.order_id = h.order_id AND l.product_id = $3
         JOIN orders.shipment AS s
             ON s.tenant_id = $1 AND s.order_id = h.order_id AND s.delivered_at IS NOT NULL
         JOIN orders.shipment_line AS p
             ON p.tenant_id = $1 AND p.shipment_id = s.shipment_id AND p.variant_id = l.variant_id
         WHERE h.tenant_id = $1 AND h.customer_id = $2
         ORDER BY h.placed_at DESC, h.order_id DESC LIMIT 1",
    )
    .bind(tenant)
    .bind(customer.0)
    .bind(product)
    .fetch_optional(tx.conn())
    .await?)
}

/// An order by its number, if `owner` bought it.
pub async fn find(
    tx: &mut TenantTx,
    number: &str,
    owner: Owner,
) -> Result<Option<Uuid>, OrderError> {
    let (customer, organisation) = owner.ids();
    let tenant = tx.tenant().0;
    Ok(sqlx::query_scalar(
        "SELECT order_id FROM orders.head
         WHERE tenant_id = $1 AND number = $2 AND (customer_id = $3 OR organisation_id = $4)",
    )
    .bind(tenant)
    .bind(number)
    .bind(customer)
    .bind(organisation)
    .fetch_optional(tx.conn())
    .await?)
}

/// An order by its number, for whoever holds its token.
pub async fn find_by_token(
    tx: &mut TenantTx,
    vault: &Vault,
    number: &str,
    token: &str,
) -> Result<Option<Uuid>, OrderError> {
    let Some(token) = Secret::parse(token) else {
        return Ok(None);
    };
    let hash = token.hash(&vault.tenant(tx.tenant()), TOKEN)?;
    let tenant = tx.tenant().0;
    Ok(sqlx::query_scalar(
        "SELECT order_id FROM orders.head
         WHERE tenant_id = $1 AND number = $2 AND token_hash = $3",
    )
    .bind(tenant)
    .bind(number)
    .bind(hash)
    .fetch_optional(tx.conn())
    .await?)
}

#[derive(sqlx::FromRow)]
struct Row {
    order_id: Uuid,
    number: String,
    state: String,
    payment_state: String,
    method: String,
    payment_id: Uuid,
    currency: String,
    subtotal: i64,
    discount: i64,
    shipping: i64,
    tax: i64,
    total: i64,
    refunded: i64,
    steps: Json<Vec<QuoteStep>>,
    organisation_id: Option<Uuid>,
    organisation_name: Option<String>,
    po_number: Option<String>,
    buyer: Option<Vec<u8>>,
    place_of_supply: String,
    placed_at: OffsetDateTime,
}

#[derive(sqlx::FromRow)]
struct LineRow {
    order_id: Uuid,
    variant_id: Uuid,
    sku: String,
    title: String,
    hsn: Option<String>,
    quantity: i32,
    unit: i64,
    total: i64,
    tax: i64,
    tax_rate_bp: i32,
    dispatched: i32,
    returned: i32,
}

#[derive(sqlx::FromRow)]
struct ParcelRow {
    order_id: Uuid,
    shipment_id: Uuid,
    carrier: String,
    tracking: Option<String>,
    dispatched_at: OffsetDateTime,
    delivered_at: Option<OffsetDateTime>,
    variants: Vec<Uuid>,
    quantities: Vec<i32>,
}

fn quantities(variants: Vec<Uuid>, quantities: Vec<i32>) -> Vec<Quantity> {
    variants
        .into_iter()
        .zip(quantities)
        .map(|(variant_id, quantity)| Quantity {
            variant_id,
            quantity,
        })
        .collect()
}

/// These orders in full, in the order of `ids`. Unknown ids are left out.
pub async fn details(
    tx: &mut TenantTx,
    vault: &Vault,
    ids: &[Uuid],
    audience: Audience,
) -> Result<Vec<Order>, OrderError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let tenant = tx.tenant().0;
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT h.order_id, h.number, h.state, h.payment_state, h.method, h.payment_id,
                h.currency, h.subtotal, h.discount, h.shipping, h.tax, h.total, h.refunded,
                h.steps, h.organisation_id, h.organisation_name, h.po_number, h.buyer,
                h.place_of_supply, h.placed_at
         FROM orders.head AS h
         WHERE h.tenant_id = $1 AND h.order_id = ANY ($2)
         ORDER BY array_position($2, h.order_id)",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(tx.conn())
    .await?;
    let mut lines: BTreeMap<Uuid, Vec<LineRow>> = BTreeMap::new();
    let stored: Vec<LineRow> = sqlx::query_as(
        "SELECT order_id, variant_id, sku, title, hsn, quantity, unit, total, tax, tax_rate_bp,
                dispatched, returned
         FROM orders.line WHERE tenant_id = $1 AND order_id = ANY ($2) ORDER BY line_no",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(tx.conn())
    .await?;
    for line in stored {
        lines.entry(line.order_id).or_default().push(line);
    }
    let mut parcels: BTreeMap<Uuid, Vec<Shipment>> = BTreeMap::new();
    let stored: Vec<ParcelRow> = sqlx::query_as(
        "SELECT s.order_id, s.shipment_id, s.carrier, s.tracking, s.dispatched_at, s.delivered_at,
                array_agg(l.variant_id ORDER BY l.variant_id) AS variants,
                array_agg(l.quantity ORDER BY l.variant_id) AS quantities
         FROM orders.shipment AS s
         JOIN orders.shipment_line AS l ON l.tenant_id = $1 AND l.shipment_id = s.shipment_id
         WHERE s.tenant_id = $1 AND s.order_id = ANY ($2)
         GROUP BY s.order_id, s.shipment_id, s.carrier, s.tracking, s.dispatched_at, s.delivered_at
         ORDER BY s.dispatched_at, s.shipment_id",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(tx.conn())
    .await?;
    for one in stored {
        parcels.entry(one.order_id).or_default().push(Shipment {
            id: one.shipment_id,
            carrier: one.carrier,
            tracking: one.tracking,
            lines: quantities(one.variants, one.quantities),
            dispatched_at: one.dispatched_at,
            delivered_at: one.delivered_at,
        });
    }
    let mut back: BTreeMap<Uuid, Vec<Return>> = BTreeMap::new();
    for (one, order, _) in returns(tx, vault, Which::Of(ids)).await? {
        back.entry(order).or_default().push(one);
    }
    let mut refused: BTreeMap<Uuid, Vec<RefusedRefund>> = BTreeMap::new();
    if audience != Audience::Buyer {
        for one in lynerrum_payments::unreturned(tx, Some(ids)).await? {
            refused.entry(one.order).or_default().push(RefusedRefund {
                payment_id: one.payment,
                amount: one.amount,
            });
        }
    }
    let mut events = events(tx, vault, ids, audience).await?;

    let own = vault.tenant(tx.tenant());
    let personal = audience != Audience::Staff { personal: false };
    rows.into_iter()
        .map(|row| {
            let currency = Currency::parse(&row.currency)?;
            let money = |minor| Money::new(minor, currency);
            let buyer = match &row.buyer {
                Some(sealed) => Some(Buyer::open(&own, sealed)?),
                None => None,
            };
            let place = match &buyer {
                Some(buyer) => blank(&buyer.shipping),
                None => Address {
                    state_code: row.place_of_supply,
                    ..blank(&Address {
                        name: String::new(),
                        phone: String::new(),
                        line1: String::new(),
                        line2: None,
                        city: String::new(),
                        state_code: String::new(),
                        pincode: String::new(),
                    })
                },
            };
            let shown = buyer.filter(|_| personal);
            let id = row.order_id;
            Ok(Order {
                id,
                number: row.number,
                state: OrderState::parse(&row.state)
                    .ok_or(OrderError::Broken("an order's state"))?,
                placed_at: row.placed_at,
                lines: lines
                    .remove(&id)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|line| OrderLine {
                        variant_id: line.variant_id,
                        sku: line.sku,
                        title: line.title,
                        hsn: line.hsn,
                        quantity: line.quantity,
                        unit: money(line.unit),
                        total: money(line.total),
                        tax: money(line.tax),
                        tax_rate_bp: line.tax_rate_bp,
                        dispatched: line.dispatched,
                        returned: line.returned,
                    })
                    .collect(),
                steps: row.steps.0,
                subtotal: money(row.subtotal),
                discount: money(row.discount),
                shipping_cost: money(row.shipping),
                tax: money(row.tax),
                total: money(row.total),
                refunded: money(row.refunded),
                payment_method: row.method,
                payment_state: PaymentState::parse(&row.payment_state)
                    .ok_or(OrderError::Broken("a payment state"))?,
                email: shown.as_ref().map(|b| b.email.clone()).unwrap_or_default(),
                billing: shown.as_ref().and_then(|b| b.billing.clone()),
                gstin: shown.as_ref().and_then(|b| b.gstin.clone()),
                shipping: shown.map_or(place, |b| b.shipping),
                po_number: row.po_number,
                organisation: row
                    .organisation_id
                    .zip(row.organisation_name)
                    .map(|(id, name)| Organisation { id, name }),
                shipments: parcels.remove(&id).unwrap_or_default(),
                returns: back.remove(&id).unwrap_or_default(),
                refused_refunds: refused.remove(&id).unwrap_or_default(),
                events: events.remove(&id).unwrap_or_default(),
                token: None,
                payment: row.payment_id,
            })
        })
        .collect()
}

/// An address without the person: enough to know where a parcel goes, roughly.
fn blank(address: &Address) -> Address {
    Address {
        name: String::new(),
        phone: String::new(),
        line1: String::new(),
        line2: None,
        city: address.city.clone(),
        state_code: address.state_code.clone(),
        pincode: address.pincode.clone(),
    }
}

async fn events(
    tx: &mut TenantTx,
    vault: &Vault,
    ids: &[Uuid],
    audience: Audience,
) -> Result<BTreeMap<Uuid, Vec<Event>>, OrderError> {
    type EventRow = (Uuid, OffsetDateTime, String, String, Option<Vec<u8>>);
    let own = vault.tenant(tx.tenant());
    let tenant = tx.tenant().0;
    let rows: Vec<EventRow> = sqlx::query_as(
        "SELECT order_id, at, kind, actor, note FROM orders.event
         WHERE tenant_id = $1 AND order_id = ANY ($2) ORDER BY event_no",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(tx.conn())
    .await?;
    let buyer = audience == Audience::Buyer;
    // A note is free text and may name a person.
    let notes = audience != Audience::Staff { personal: false };
    let mut events: BTreeMap<Uuid, Vec<Event>> = BTreeMap::new();
    for (order, at, kind, actor, note) in rows {
        if buyer && INTERNAL.contains(&kind.as_str()) {
            continue;
        }
        let mut line = text(&kind).to_owned();
        if let Some(note) = note.filter(|_| notes) {
            line.push_str(": ");
            line.push_str(&open_note(&own, &note)?);
        }
        let actor = if buyer {
            match actor.split(':').next().unwrap_or_default() {
                "shopper" | "customer" => "You",
                "staff" | "key" | "supplier" => "The shop",
                _ => "Lynerrum",
            }
            .to_owned()
        } else {
            actor
        };
        events.entry(order).or_default().push(Event {
            at,
            text: line,
            actor,
        });
    }
    Ok(events)
}

pub(crate) enum Which<'a> {
    Of(&'a [Uuid]),
    Page {
        state: Option<ReturnState>,
        before: Option<Uuid>,
        limit: i64,
    },
}

#[derive(sqlx::FromRow)]
struct ReturnRow {
    return_id: Uuid,
    order_id: Uuid,
    number: String,
    currency: String,
    state: String,
    reason: Option<Vec<u8>>,
    refund: Option<i64>,
    created_at: OffsetDateTime,
    variants: Vec<Uuid>,
    quantities: Vec<i32>,
}

pub(crate) async fn returns(
    tx: &mut TenantTx,
    vault: &Vault,
    which: Which<'_>,
) -> Result<Vec<(Return, Uuid, String)>, OrderError> {
    let own = vault.tenant(tx.tenant());
    let tenant = tx.tenant().0;
    let query = match which {
        Which::Of(ids) => sqlx::query_as(
            "SELECT r.return_id, r.order_id, h.number, h.currency, r.state, r.reason, r.refund,
                    r.created_at,
                    ARRAY(SELECT variant_id FROM orders.return_line
                          WHERE tenant_id = $1 AND return_id = r.return_id
                          ORDER BY variant_id) AS variants,
                    ARRAY(SELECT quantity FROM orders.return_line
                          WHERE tenant_id = $1 AND return_id = r.return_id
                          ORDER BY variant_id) AS quantities
             FROM orders.return AS r
             JOIN orders.head AS h ON h.tenant_id = $1 AND h.order_id = r.order_id
             WHERE r.tenant_id = $1 AND r.order_id = ANY ($2)
             ORDER BY r.created_at, r.return_id",
        )
        .bind(tenant)
        .bind(ids.to_vec()),
        Which::Page {
            state,
            before,
            limit,
        } => sqlx::query_as(
            "SELECT r.return_id, r.order_id, h.number, h.currency, r.state, r.reason, r.refund,
                    r.created_at,
                    ARRAY(SELECT variant_id FROM orders.return_line
                          WHERE tenant_id = $1 AND return_id = r.return_id
                          ORDER BY variant_id) AS variants,
                    ARRAY(SELECT quantity FROM orders.return_line
                          WHERE tenant_id = $1 AND return_id = r.return_id
                          ORDER BY variant_id) AS quantities
             FROM orders.return AS r
             JOIN orders.head AS h ON h.tenant_id = $1 AND h.order_id = r.order_id
             WHERE r.tenant_id = $1 AND ($2::text IS NULL OR r.state = $2)
               AND ($3::uuid IS NULL OR r.return_id < $3)
             ORDER BY r.return_id DESC LIMIT $4",
        )
        .bind(tenant)
        .bind(state.map(ReturnState::as_str))
        .bind(before)
        .bind(limit),
    };
    let rows: Vec<ReturnRow> = query.fetch_all(tx.conn()).await?;
    rows.into_iter()
        .map(|row| {
            let currency = Currency::parse(&row.currency)?;
            let one = Return {
                id: row.return_id,
                state: ReturnState::parse(&row.state)
                    .ok_or(OrderError::Broken("a return's state"))?,
                reason: match &row.reason {
                    Some(sealed) => open_note(&own, sealed)?,
                    None => String::new(),
                },
                lines: quantities(row.variants, row.quantities),
                refund: row.refund.map(|minor| Money::new(minor, currency)),
                created_at: row.created_at,
            };
            Ok((one, row.order_id, row.number))
        })
        .collect()
}
