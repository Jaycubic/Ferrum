// SPDX-License-Identifier: AGPL-3.0-only

use lynerrum_db::TenantTx;
use lynerrum_identity::{CustomerId, Phone, customer};
use lynerrum_journal::{Data, Kind as Event, append};
use lynerrum_kernel::{Currency, Money};
use lynerrum_payments::ledger;
use lynerrum_pricing::PriceListKind;
use lynerrum_vault::{TenantVault, Vault};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::member::{self, Role};
use crate::{TradeError, words};

const GSTIN: &str = "trade.gstin";
const PHONE: &str = "trade.phone";
pub(crate) const READABLE: [(&str, &str, &str); 2] = [
    ("trade.organisation", "gstin_sealed", GSTIN),
    ("trade.organisation", "phone_sealed", PHONE),
];

words! {
    OrganisationState {
        Pending = "pending",
        Active = "active",
        Suspended = "suspended",
    }
}

words! {
    #[schema(as = OrganisationKind)]
    Kind {
        Buyer = "buyer",
        Supplier = "supplier",
        Both = "both",
    }
}

// No Debug: a GSTIN or a telephone number can belong to one person.
#[derive(Clone, Serialize, ToSchema)]
pub struct Organisation {
    pub id: Uuid,
    pub name: String,
    #[schema(required)]
    pub gstin: Option<String>,
    #[schema(required)]
    pub phone: Option<String>,
    pub state: OrganisationState,
    pub kind: Kind,
    /// A contract list. Without one the shop's own prices apply.
    #[schema(required)]
    pub price_list_id: Option<Uuid>,
    pub credit_limit: Money,
    /// Orders on account that are not paid yet. Below zero if it has paid ahead.
    pub credit_used: Money,
    pub terms_days: i32,
    /// The least that the goods of one order must cost, after discounts and without
    /// delivery.
    #[schema(required)]
    pub minimum_order: Option<Money>,
}

/// What a business says when it applies.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = TradeApplication)]
pub struct Application {
    #[schema(max_length = 100)]
    pub name: String,
    #[schema(required)]
    pub gstin: Option<String>,
    pub kind: Kind,
    pub phone: String,
}

/// What staff decide about an organisation.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct OrganisationInput {
    #[schema(max_length = 100)]
    pub name: String,
    #[schema(required)]
    pub gstin: Option<String>,
    /// Left out, the number stays as it is.
    #[serde(default)]
    pub phone: Option<String>,
    /// `pending` is only for one that has applied and still waits.
    pub state: OrganisationState,
    pub kind: Kind,
    #[schema(required)]
    pub price_list_id: Option<Uuid>,
    pub credit_limit: Money,
    #[schema(minimum = 0, maximum = 365)]
    pub terms_days: i32,
    #[schema(required)]
    pub minimum_order: Option<Money>,
}

#[derive(sqlx::FromRow)]
pub(crate) struct Head {
    pub organisation_id: Uuid,
    pub name: String,
    gstin_sealed: Option<Vec<u8>>,
    phone_sealed: Option<Vec<u8>>,
    state: String,
    kind: String,
    pub price_list_id: Option<Uuid>,
    currency: String,
    credit_limit: i64,
    pub terms_days: i32,
    minimum_order: Option<i64>,
}

fn open(vault: &TenantVault, purpose: &str, sealed: &[u8]) -> Result<String, TradeError> {
    String::from_utf8(vault.open(purpose, sealed)?).map_err(|_| TradeError::Broken("a sealed text"))
}

impl Head {
    /// Locks the organisation. Everything that changes it, its members or what it owes
    /// on purpose does this first.
    pub(crate) async fn lock(tx: &mut TenantTx, id: Uuid) -> Result<Self, TradeError> {
        let tenant = tx.tenant().0;
        sqlx::query_as(
            "SELECT organisation_id, name, gstin_sealed, phone_sealed, state, kind, price_list_id,
                    currency, credit_limit, terms_days, minimum_order
             FROM trade.organisation WHERE tenant_id = $1 AND organisation_id = $2 FOR UPDATE",
        )
        .bind(tenant)
        .bind(id)
        .fetch_optional(tx.conn())
        .await?
        .ok_or(TradeError::NotFound)
    }

    pub(crate) async fn read(tx: &mut TenantTx, id: Uuid) -> Result<Self, TradeError> {
        let tenant = tx.tenant().0;
        sqlx::query_as(
            "SELECT organisation_id, name, gstin_sealed, phone_sealed, state, kind, price_list_id,
                    currency, credit_limit, terms_days, minimum_order
             FROM trade.organisation WHERE tenant_id = $1 AND organisation_id = $2",
        )
        .bind(tenant)
        .bind(id)
        .fetch_optional(tx.conn())
        .await?
        .ok_or(TradeError::NotFound)
    }

    pub(crate) fn state(&self) -> Result<OrganisationState, TradeError> {
        OrganisationState::parse(&self.state).ok_or(TradeError::Broken("an organisation's state"))
    }

    fn kind(&self) -> Result<Kind, TradeError> {
        Kind::parse(&self.kind).ok_or(TradeError::Broken("an organisation's kind"))
    }

    pub(crate) fn must_be_active(&self) -> Result<(), TradeError> {
        match self.state()? {
            OrganisationState::Active => Ok(()),
            _ => Err(TradeError::NotActive),
        }
    }

    /// Prices, credit and orders are only for those that buy and are agreed with.
    pub(crate) fn must_buy(&self) -> Result<(), TradeError> {
        self.must_be_active()?;
        match self.kind()? {
            Kind::Supplier => Err(TradeError::NotABuyer),
            Kind::Buyer | Kind::Both => Ok(()),
        }
    }

    pub(crate) fn currency(&self) -> Result<Currency, TradeError> {
        Ok(Currency::parse(&self.currency)?)
    }

    pub(crate) fn minimum_order(&self) -> Result<Option<Money>, TradeError> {
        let currency = self.currency()?;
        Ok(self.minimum_order.map(|minor| Money::new(minor, currency)))
    }

    pub(crate) fn gstin(&self, vault: &TenantVault) -> Result<Option<String>, TradeError> {
        let sealed = self.gstin_sealed.as_deref();
        sealed.map(|sealed| open(vault, GSTIN, sealed)).transpose()
    }

    /// What may still be bought on account. Below zero after the limit was lowered.
    /// To spend it, hold the lock.
    pub(crate) async fn credit_left(&self, tx: &mut TenantTx) -> Result<Money, TradeError> {
        let currency = self.currency()?;
        let used = used(tx, self.organisation_id, currency).await?;
        Ok(Money::new(self.credit_limit, currency).checked_sub(used)?)
    }

    fn show(self, vault: &TenantVault, used: Money) -> Result<Organisation, TradeError> {
        let currency = self.currency()?;
        let phone = self.phone_sealed.as_deref();
        Ok(Organisation {
            gstin: self.gstin(vault)?,
            phone: phone.map(|sealed| open(vault, PHONE, sealed)).transpose()?,
            state: self.state()?,
            kind: self.kind()?,
            minimum_order: self.minimum_order()?,
            id: self.organisation_id,
            name: self.name,
            price_list_id: self.price_list_id,
            credit_limit: Money::new(self.credit_limit, currency),
            credit_used: used,
            terms_days: self.terms_days,
        })
    }
}

async fn used(tx: &mut TenantTx, id: Uuid, currency: Currency) -> Result<Money, TradeError> {
    let found = ledger::on_account(tx, &[id], currency).await?;
    Ok(found.get(&id).copied().unwrap_or(Money::new(0, currency)))
}

fn gstin(text: Option<&str>) -> Result<Option<String>, TradeError> {
    let Some(text) = text.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    let text = text.to_ascii_uppercase();
    lynerrum_storefront::check_gstin("gstin", &text)
        .map_err(|_| TradeError::Invalid("`gstin` is not a GST number"))?;
    Ok(Some(text))
}

fn seal(
    vault: &TenantVault,
    purpose: &str,
    text: Option<&str>,
) -> Result<Option<Vec<u8>>, TradeError> {
    let sealed = text.map(|text| vault.seal(purpose, text.as_bytes()));
    Ok(sealed.transpose()?)
}

async fn shop_currency(tx: &mut TenantTx) -> Result<Currency, TradeError> {
    Ok(lynerrum_storefront::settings(tx).await?.currency()?)
}

/// A customer asks for an account for their business, and becomes its first admin.
/// It can do nothing until staff make it active.
pub async fn apply(
    tx: &mut TenantTx,
    vault: &Vault,
    who: CustomerId,
    form: &Application,
) -> Result<Organisation, TradeError> {
    let name = lynerrum_identity::name(&form.name)?;
    let gstin = gstin(form.gstin.as_deref())?;
    let phone = Phone::parse(&form.phone)?;
    if !customer::address_proven(tx, who).await? {
        return Err(TradeError::AddressNotProven);
    }
    let person = customer::get(tx, vault, who).await?;
    let currency = shop_currency(tx).await?;
    let tenant = tx.tenant();
    let own = vault.tenant(tenant);
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO trade.organisation
             (tenant_id, organisation_id, name, gstin_sealed, phone_sealed, state, kind, currency)
         VALUES ($1, $2, $3, $4, $5, 'pending', $6, $7)",
    )
    .bind(tenant.0)
    .bind(id)
    .bind(&name)
    .bind(seal(&own, GSTIN, gstin.as_deref())?)
    .bind(seal(&own, PHONE, Some(phone.as_str()))?)
    .bind(form.kind.as_str())
    .bind(currency.code())
    .execute(tx.conn())
    .await?;
    // Somebody who already has an organisation is refused here, and with that the row
    // above goes too.
    let name = if person.name.is_empty() {
        &person.email
    } else {
        &person.name
    };
    member::insert(tx, &own, id, who, &person.email, name, Role::Admin, None).await?;
    organisation(tx, vault, id).await
}

struct Checked {
    name: String,
    gstin: Option<String>,
    phone: Option<Phone>,
    currency: Currency,
}

async fn check(tx: &mut TenantTx, input: &OrganisationInput) -> Result<Checked, TradeError> {
    let currency = shop_currency(tx).await?;
    let limit = input.credit_limit;
    if limit.currency() != currency || limit.minor() < 0 {
        return Err(TradeError::Invalid(
            "`credit_limit` must be an amount in the shop's currency, and not below 0",
        ));
    }
    if input
        .minimum_order
        .is_some_and(|least| least.currency() != currency || least.minor() <= 0)
    {
        return Err(TradeError::Invalid(
            "`minimum_order` must be null, or an amount above 0 in the shop's currency",
        ));
    }
    if !(0..=365).contains(&input.terms_days) {
        return Err(TradeError::Invalid("`terms_days` must be from 0 to 365"));
    }
    if let Some(id) = input.price_list_id {
        let lists = lynerrum_pricing::lists(tx).await?;
        let contract = |kind: &PriceListKind| matches!(kind, PriceListKind::Contract);
        if !lists
            .iter()
            .any(|list| list.id == id && contract(&list.kind))
        {
            return Err(TradeError::Invalid(
                "`price_list_id` must be a contract list of this shop",
            ));
        }
    }
    let phone = input.phone.as_deref().map(str::trim);
    Ok(Checked {
        name: lynerrum_identity::name(&input.name)?,
        gstin: gstin(input.gstin.as_deref())?,
        phone: phone
            .filter(|phone| !phone.is_empty())
            .map(Phone::parse)
            .transpose()?,
        currency,
    })
}

async fn journal(tx: &mut TenantTx, id: Uuid, input: &OrganisationInput) -> Result<(), TradeError> {
    let data = Data::new()
        .word("state", input.state.as_str())
        .money("limit", input.credit_limit)
        .count("terms_days", i64::from(input.terms_days))
        .maybe_id("price_list_id", input.price_list_id);
    Ok(append(tx, Event::CreditChanged, id, data).await?)
}

/// Staff open an account for a business. It has no members yet.
pub async fn create(
    tx: &mut TenantTx,
    vault: &Vault,
    input: &OrganisationInput,
) -> Result<Organisation, TradeError> {
    let checked = check(tx, input).await?;
    let tenant = tx.tenant();
    let own = vault.tenant(tenant);
    let id = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO trade.organisation
             (tenant_id, organisation_id, name, gstin_sealed, phone_sealed, state, kind,
              price_list_id, currency, credit_limit, terms_days, minimum_order)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(tenant.0)
    .bind(id)
    .bind(&checked.name)
    .bind(seal(&own, GSTIN, checked.gstin.as_deref())?)
    .bind(seal(
        &own,
        PHONE,
        checked.phone.as_ref().map(Phone::as_str),
    )?)
    .bind(input.state.as_str())
    .bind(input.kind.as_str())
    .bind(input.price_list_id)
    .bind(checked.currency.code())
    .bind(input.credit_limit.minor())
    .bind(input.terms_days)
    .bind(input.minimum_order.map(Money::minor))
    .execute(tx.conn())
    .await?;
    journal(tx, id, input).await?;
    organisation(tx, vault, id).await
}

/// Changes the contract. A limit may be set below what is used already: then nothing
/// more can be bought on account until enough is paid.
pub async fn update(
    tx: &mut TenantTx,
    vault: &Vault,
    id: Uuid,
    input: &OrganisationInput,
) -> Result<Organisation, TradeError> {
    let head = Head::lock(tx, id).await?;
    let checked = check(tx, input).await?;
    if input.state == OrganisationState::Pending && head.state()? != OrganisationState::Pending {
        return Err(TradeError::Invalid(
            "`state` must be active or suspended: the application was already decided",
        ));
    }
    // Debts in the old currency would vanish from the credit that is used.
    if checked.currency != head.currency()? {
        let owed = ledger::owed_by(tx, id, head.currency()?).await?;
        if owed.minor() != 0 {
            return Err(TradeError::MoneyOwed);
        }
    }
    let tenant = tx.tenant();
    let own = vault.tenant(tenant);
    sqlx::query(
        "UPDATE trade.organisation
         SET name = $3, gstin_sealed = $4, phone_sealed = COALESCE($5, phone_sealed), state = $6,
             kind = $7, price_list_id = $8, currency = $9, credit_limit = $10, terms_days = $11,
             minimum_order = $12
         WHERE tenant_id = $1 AND organisation_id = $2",
    )
    .bind(tenant.0)
    .bind(id)
    .bind(&checked.name)
    .bind(seal(&own, GSTIN, checked.gstin.as_deref())?)
    .bind(seal(
        &own,
        PHONE,
        checked.phone.as_ref().map(Phone::as_str),
    )?)
    .bind(input.state.as_str())
    .bind(input.kind.as_str())
    .bind(input.price_list_id)
    .bind(checked.currency.code())
    .bind(input.credit_limit.minor())
    .bind(input.terms_days)
    .bind(input.minimum_order.map(Money::minor))
    .execute(tx.conn())
    .await?;
    journal(tx, id, input).await?;
    organisation(tx, vault, id).await
}

pub async fn organisation(
    tx: &mut TenantTx,
    vault: &Vault,
    id: Uuid,
) -> Result<Organisation, TradeError> {
    let head = Head::read(tx, id).await?;
    let used = used(tx, id, head.currency()?).await?;
    head.show(&vault.tenant(tx.tenant()), used)
}

/// The newest first. `after` is the last one of the page before.
pub async fn organisations(
    tx: &mut TenantTx,
    vault: &Vault,
    state: Option<OrganisationState>,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<Organisation>, TradeError> {
    let tenant = tx.tenant();
    let heads: Vec<Head> = sqlx::query_as(
        "SELECT organisation_id, name, gstin_sealed, phone_sealed, state, kind, price_list_id,
                currency, credit_limit, terms_days, minimum_order
         FROM trade.organisation
         WHERE tenant_id = $1 AND ($2::text IS NULL OR state = $2)
           AND ($3::uuid IS NULL OR organisation_id < $3)
         ORDER BY organisation_id DESC LIMIT $4",
    )
    .bind(tenant.0)
    .bind(state.map(OrganisationState::as_str))
    .bind(after)
    .bind(limit)
    .fetch_all(tx.conn())
    .await?;
    let own = vault.tenant(tenant);
    let ids: Vec<Uuid> = heads.iter().map(|head| head.organisation_id).collect();
    let currency = shop_currency(tx).await?;
    let known = ledger::on_account(tx, &ids, currency).await?;
    let mut all = Vec::with_capacity(heads.len());
    for head in heads {
        let id = head.organisation_id;
        let spent = if head.currency()? == currency {
            known.get(&id).copied().unwrap_or(Money::new(0, currency))
        } else {
            // Rare: the shop has changed its currency since.
            used(tx, id, head.currency()?).await?
        };
        all.push(head.show(&own, spent)?);
    }
    Ok(all)
}

/// How many applications wait for the shop's decision.
pub async fn applications_waiting(tx: &mut TenantTx) -> Result<i64, TradeError> {
    let tenant = tx.tenant().0;
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM trade.organisation WHERE tenant_id = $1 AND state = 'pending'",
    )
    .bind(tenant)
    .fetch_one(tx.conn())
    .await?)
}
