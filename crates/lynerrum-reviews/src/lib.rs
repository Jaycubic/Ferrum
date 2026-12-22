// SPDX-License-Identifier: AGPL-3.0-only
//! Reviews by people who received the product.
//!
//! A shop may hide a review and must give a reason, which the writer sees and the
//! journal keeps. It can answer a review. It cannot change one: the database gives
//! the server no right to update the stars, the text or the name.
//!
//! **Lock order.** The review, then the product's tally.

mod supply;

use std::collections::BTreeMap;

use lynerrum_db::{DbError, TenantTx};
use lynerrum_identity::CustomerId;
use lynerrum_journal::{Data, JournalError, Kind};
use lynerrum_vault::{TenantVault, Vault, VaultError};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

pub use supply::{MAX_SUPPLIES, set_supplies, supplies};

const AUTHOR: &str = "reviews.author";
/// Sealed columns that hold no secret, with the purpose of each, for a takeout.
pub const READABLE: [(&str, &str, &str); 1] = [("reviews.review", "sealed_author", AUTHOR)];
const MAX_TITLE: usize = 120;
const MAX_TEXT: usize = 4_000;
const MAX_REPLY: usize = 2_000;

#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    /// Says which rule the input breaks, never the input.
    #[error("{0}")]
    Invalid(&'static str),
    #[error("no such review")]
    Unknown,
    #[error("this customer has reviewed the product already")]
    Twice,
    #[error("another organisation supplies one of these products")]
    Supplied,
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Journal(#[from] JournalError),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for ReviewError {
    fn from(error: sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = ReviewState)]
pub enum State {
    /// Nobody has looked at it yet. Only its writer and the staff see it.
    Pending,
    Published,
    Rejected,
}

impl State {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Published => "published",
            Self::Rejected => "rejected",
        }
    }
}

/// Why a review is hidden. "We do not like it" is not among them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = ReviewReason)]
pub enum Reason {
    OffTopic,
    PersonalData,
    Abusive,
    Spam,
    Unlawful,
}

impl Reason {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OffTopic => "off_topic",
            Self::PersonalData => "personal_data",
            Self::Abusive => "abusive",
            Self::Spam => "spam",
            Self::Unlawful => "unlawful",
        }
    }
}

/// What everybody sees. All of it is plain text and never HTML.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct Review {
    pub id: Uuid,
    pub rating: i16,
    pub title: String,
    pub text: String,
    /// A short form of the writer's name, such as `Asha R.`.
    pub author: String,
    /// Always true: nobody else can write one.
    pub verified_purchase: bool,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub created_at: OffsetDateTime,
    #[schema(required)]
    pub reply: Option<String>,
}

/// What the writer and the staff see.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct FullReview {
    #[serde(flatten)]
    pub review: Review,
    pub product_id: Uuid,
    /// `pending`, `published` or `rejected`.
    pub state: String,
    /// Why it is hidden, if it is.
    #[schema(required)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug)]
pub struct NewReview {
    pub product: Uuid,
    /// The delivered order that gives the right to a review.
    pub order: Uuid,
    pub rating: i16,
    pub title: String,
    pub text: String,
}

fn checked(
    text: &str,
    most: usize,
    lines: bool,
    rule: &'static str,
) -> Result<String, ReviewError> {
    let text = text.trim();
    // Characters that change the direction of text can make a review say something
    // else than its letters.
    let odd = |c: char| {
        (c.is_control() && !(lines && c == '\n'))
            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    if text.is_empty() || text.chars().count() > most || text.chars().any(odd) {
        return Err(ReviewError::Invalid(rule));
    }
    Ok(text.to_owned())
}

/// The first name and the first letter of the last one.
fn short_name(name: &str) -> String {
    let mut words = name.split_whitespace();
    let Some(first) = words.next() else {
        return "A customer".to_owned();
    };
    let first: String = first.chars().take(40).collect();
    match words.last().and_then(|last| last.chars().next()) {
        Some(letter) => format!("{first} {}.", letter.to_uppercase()),
        None => first,
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    review_id: Uuid,
    product_id: Uuid,
    rating: i16,
    title: String,
    body: String,
    sealed_author: Vec<u8>,
    state: String,
    reason: Option<String>,
    reply: Option<String>,
    created_at: OffsetDateTime,
}

impl Row {
    fn open(self, vault: &TenantVault) -> Result<FullReview, ReviewError> {
        let author = vault.open(AUTHOR, &self.sealed_author)?;
        Ok(FullReview {
            review: Review {
                id: self.review_id,
                rating: self.rating,
                title: self.title,
                text: self.body,
                author: String::from_utf8(author).map_err(|_| VaultError::CannotOpen)?,
                verified_purchase: true,
                created_at: self.created_at,
                reply: self.reply,
            },
            product_id: self.product_id,
            state: self.state,
            reason: self.reason,
        })
    }
}

/// Adds a review, which waits until somebody of the shop has looked at it. The caller
/// must have made sure that `order` belongs to the customer, was delivered, and holds
/// the product. `name` is the customer's full name.
pub async fn add(
    tx: &mut TenantTx,
    vault: &Vault,
    customer: CustomerId,
    name: &str,
    new: &NewReview,
) -> Result<FullReview, ReviewError> {
    if !(1..=5).contains(&new.rating) {
        return Err(ReviewError::Invalid("`rating` must be from 1 to 5"));
    }
    let title = checked(
        &new.title,
        MAX_TITLE,
        false,
        "`title` must be one line of 1 to 120 characters",
    )?;
    let text = checked(
        &new.text,
        MAX_TEXT,
        true,
        "`text` must be plain text of 1 to 4000 characters",
    )?;
    let tenant = tx.tenant();
    let vault = vault.tenant(tenant);
    let row: Option<Row> = sqlx::query_as(
        "INSERT INTO reviews.review
             (tenant_id, review_id, product_id, customer_id, order_id, rating, title, body,
              sealed_author)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
         ON CONFLICT (tenant_id, product_id, customer_id) DO NOTHING
         RETURNING *",
    )
    .bind(tenant.0)
    .bind(Uuid::now_v7())
    .bind(new.product)
    .bind(customer.0)
    .bind(new.order)
    .bind(new.rating)
    .bind(title)
    .bind(text)
    .bind(vault.seal(AUTHOR, short_name(name).as_bytes())?)
    .fetch_optional(tx.conn())
    .await?;
    row.ok_or(ReviewError::Twice)?.open(&vault)
}

/// The published reviews of a product, the newest first.
pub async fn published(
    tx: &mut TenantTx,
    vault: &Vault,
    product: Uuid,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Review>, ReviewError> {
    let tenant = tx.tenant();
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT * FROM reviews.review
         WHERE tenant_id = $1 AND product_id = $2 AND state = 'published'
           AND ($3::uuid IS NULL OR review_id < $3)
         ORDER BY review_id DESC LIMIT $4",
    )
    .bind(tenant.0)
    .bind(product)
    .bind(after)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    let vault = vault.tenant(tenant);
    rows.into_iter()
        .map(|row| Ok(row.open(&vault)?.review))
        .collect()
}

/// For staff: the newest first, in one state or in all.
pub async fn list(
    tx: &mut TenantTx,
    vault: &Vault,
    state: Option<State>,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<FullReview>, ReviewError> {
    let tenant = tx.tenant();
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT * FROM reviews.review
         WHERE tenant_id = $1 AND ($2::text IS NULL OR state = $2)
           AND ($3::uuid IS NULL OR review_id < $3)
         ORDER BY review_id DESC LIMIT $4",
    )
    .bind(tenant.0)
    .bind(state.map(State::as_str))
    .bind(after)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    let vault = vault.tenant(tenant);
    rows.into_iter().map(|row| row.open(&vault)).collect()
}

/// A customer's own reviews, hidden ones too, with the reason.
pub async fn of_customer(
    tx: &mut TenantTx,
    vault: &Vault,
    customer: CustomerId,
) -> Result<Vec<FullReview>, ReviewError> {
    let tenant = tx.tenant();
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT * FROM reviews.review WHERE tenant_id = $1 AND customer_id = $2
         ORDER BY review_id DESC LIMIT 1000",
    )
    .bind(tenant.0)
    .bind(customer.0)
    .fetch_all(tx.conn())
    .await?;
    let vault = vault.tenant(tenant);
    rows.into_iter().map(|row| row.open(&vault)).collect()
}

/// What staff decided.
#[derive(Clone, Copy, Debug)]
pub enum Decision {
    Publish,
    Hide(Reason),
}

/// Shows or hides a review, and sets the shop's answer to it.
pub async fn decide(
    tx: &mut TenantTx,
    vault: &Vault,
    id: Uuid,
    decision: Decision,
    reply: Option<&str>,
    actor: &str,
) -> Result<FullReview, ReviewError> {
    let reply = reply
        .map(|reply| {
            checked(
                reply,
                MAX_REPLY,
                true,
                "`reply` must be plain text of 1 to 2000 characters, or null",
            )
        })
        .transpose()?;
    let tenant = tx.tenant();
    let before: Option<(String, Option<String>)> = sqlx::query_as(
        "SELECT state, reason FROM reviews.review
         WHERE tenant_id = $1 AND review_id = $2 FOR UPDATE",
    )
    .bind(tenant.0)
    .bind(id)
    .fetch_optional(tx.conn())
    .await?;
    let (old_state, old_reason) = before.ok_or(ReviewError::Unknown)?;
    let (state, reason) = match decision {
        Decision::Publish => (State::Published, None),
        Decision::Hide(reason) => (State::Rejected, Some(reason.as_str())),
    };
    let row: Row = sqlx::query_as(
        "UPDATE reviews.review SET state = $3, reason = $4, reply = $5, decided_at = now()
         WHERE tenant_id = $1 AND review_id = $2 RETURNING *",
    )
    .bind(tenant.0)
    .bind(id)
    .bind(state.as_str())
    .bind(reason)
    .bind(reply)
    .fetch_one(tx.conn())
    .await?;
    let (was, is) = (
        old_state == State::Published.as_str(),
        state == State::Published,
    );
    if was != is {
        let sign = if is { 1 } else { -1 };
        count(tx, row.product_id, sign, sign * i64::from(row.rating)).await?;
    }
    // A new answer alone is no decision about the review.
    if old_state != state.as_str() || old_reason.as_deref() != reason {
        let kind = match decision {
            Decision::Publish => Kind::ReviewPublished,
            Decision::Hide(_) => Kind::ReviewHidden,
        };
        let mut data = Data::new().id("product_id", row.product_id);
        if let Decision::Hide(reason) = decision {
            data = data.word("reason", reason.as_str());
        }
        lynerrum_journal::append(tx, kind, id, data.actor(actor)).await?;
    }
    row.open(&vault.tenant(tenant))
}

/// Adds to the tally of a product. The row's lock puts parallel changes in a line.
async fn count(
    tx: &mut TenantTx,
    product: Uuid,
    reviews: i64,
    stars: i64,
) -> Result<(), ReviewError> {
    let tenant = tx.tenant().0;
    // First without a check of the sum: a negative number cannot be inserted.
    sqlx::query(
        "INSERT INTO reviews.tally (tenant_id, product_id, count, stars) VALUES ($1, $2, 0, 0)
         ON CONFLICT DO NOTHING",
    )
    .bind(tenant)
    .bind(product)
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "UPDATE reviews.tally SET count = count + $3, stars = stars + $4
         WHERE tenant_id = $1 AND product_id = $2",
    )
    .bind(tenant)
    .bind(product)
    .bind(reviews)
    .bind(stars)
    .execute(tx.conn())
    .await?;
    Ok(())
}

/// How many reviews nobody has looked at yet.
pub async fn waiting(tx: &mut TenantTx) -> Result<i64, ReviewError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM reviews.review WHERE tenant_id = $1 AND state = 'pending'",
    )
    .bind(tenant)
    .fetch_one(tx.conn())
    .await?)
}

/// How a product is rated, over its published reviews.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rating {
    /// Ten times the average, rounded, and a half goes up: 4.25 is 43.
    pub average_tenths: i64,
    pub count: i64,
}

fn average_tenths(stars: i64, count: i64) -> i64 {
    (stars * 20 + count) / (count * 2)
}

/// The ratings of these products. One without a published review is left out.
pub async fn ratings(
    tx: &mut TenantTx,
    products: &[Uuid],
) -> Result<BTreeMap<Uuid, Rating>, ReviewError> {
    let tenant = tx.tenant().0;
    let rows: Vec<(Uuid, i64, i64)> = sqlx::query_as(
        "SELECT product_id, count, stars FROM reviews.tally
         WHERE tenant_id = $1 AND product_id = ANY ($2) AND count > 0",
    )
    .bind(tenant)
    .bind(products)
    .fetch_all(tx.conn())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(product, count, stars)| {
            let average_tenths = average_tenths(stars, count);
            (
                product,
                Rating {
                    average_tenths,
                    count,
                },
            )
        })
        .collect())
}

/// Forgets a customer: their reviews go, and the averages follow.
pub async fn erase_customer(tx: &mut TenantTx, customer: CustomerId) -> Result<u64, ReviewError> {
    let tenant = tx.tenant().0;
    let gone: Vec<(Uuid, i16, String)> = sqlx::query_as(
        "DELETE FROM reviews.review WHERE tenant_id = $1 AND customer_id = $2
         RETURNING product_id, rating, state",
    )
    .bind(tenant)
    .bind(customer.0)
    .fetch_all(tx.conn())
    .await?;
    let mut shown: Vec<_> = gone
        .iter()
        .filter(|(_, _, state)| state == State::Published.as_str())
        .collect();
    // In one order, so that two customers who leave at once do not block each other.
    shown.sort();
    for (product, rating, _) in shown {
        count(tx, *product, -1, -i64::from(*rating)).await?;
    }
    Ok(gone.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_half_goes_up() {
        // 17 stars in 4 reviews are 4.25.
        assert_eq!(average_tenths(17, 4), 43);
        assert_eq!(average_tenths(13, 3), 43);
        assert_eq!(average_tenths(14, 3), 47);
        assert_eq!(average_tenths(5, 1), 50);
        assert_eq!(average_tenths(1, 1), 10);
    }

    #[test]
    fn names_are_shortened() {
        assert_eq!(short_name("Asha Rao"), "Asha R.");
        assert_eq!(short_name("Asha  Devi rao"), "Asha R.");
        assert_eq!(short_name("Asha"), "Asha");
        assert_eq!(short_name(""), "A customer");
    }

    #[test]
    fn only_plain_text() {
        let rule = "x";
        assert_eq!(checked(" a\nb ", 9, true, rule).unwrap(), "a\nb");
        for bad in ["", "  ", "a\nb", "a\u{0}b", "a\u{202e}b", "0123456789"] {
            assert!(checked(bad, 9, false, rule).is_err(), "{bad:?}");
        }
        // Markup is text like any other; whoever shows it must escape it.
        assert_eq!(checked("<b>", 9, false, rule).unwrap(), "<b>");
    }
}
