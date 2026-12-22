// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;

use lynerrum_db::TenantTx;
use lynerrum_identity::{CustomerId, Email, customer, queue_mail};
use lynerrum_kernel::{Currency, Money};
use lynerrum_payments::ledger;
use lynerrum_vault::{TenantVault, Vault};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::organisation::Head;
use crate::{Organisation, TradeError, organisation, words};

const EMAIL: &str = "trade.member.email";
const NAME: &str = "trade.member.name";
pub(crate) const READABLE: [(&str, &str, &str); 2] = [
    ("trade.member", "email_sealed", EMAIL),
    ("trade.member", "name_sealed", NAME),
];

/// The most people one organisation may have.
pub const MAX_MEMBERS: i64 = 200;

words! {
    #[schema(as = MemberRole)]
    Role {
        Buyer = "buyer",
        Approver = "approver",
        Admin = "admin",
    }
}

// No Debug: it names a person.
#[derive(Clone, Serialize, ToSchema)]
pub struct Member {
    pub id: Uuid,
    pub customer_id: Uuid,
    pub email: String,
    pub name: String,
    pub role: Role,
    /// An order above this waits for somebody else's approval.
    #[schema(required)]
    pub order_limit: Option<Money>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MemberInput {
    /// Stays the same for the life of a membership.
    #[schema(max_length = 254)]
    pub email: String,
    #[schema(max_length = 100)]
    pub name: String,
    pub role: Role,
    /// Always null for an admin.
    #[schema(required)]
    pub order_limit: Option<Money>,
}

/// For whom a customer buys, for other modules and for the customer's own page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Membership {
    pub organisation: Uuid,
    pub name: String,
    pub role: Role,
}

#[derive(sqlx::FromRow)]
struct Row {
    member_id: Uuid,
    customer_id: Uuid,
    email_sealed: Vec<u8>,
    name_sealed: Vec<u8>,
    role: String,
    order_limit: Option<i64>,
}

fn role(text: &str) -> Result<Role, TradeError> {
    Role::parse(text).ok_or(TradeError::Broken("a member's role"))
}

impl Row {
    fn show(self, vault: &TenantVault, currency: Currency) -> Result<Member, TradeError> {
        let open = |purpose, sealed: &[u8]| {
            String::from_utf8(vault.open(purpose, sealed)?)
                .map_err(|_| TradeError::Broken("a member"))
        };
        Ok(Member {
            id: self.member_id,
            customer_id: self.customer_id,
            email: open(EMAIL, &self.email_sealed)?,
            name: open(NAME, &self.name_sealed)?,
            role: role(&self.role)?,
            order_limit: self.order_limit.map(|minor| Money::new(minor, currency)),
        })
    }
}

/// Somebody who acts for an organisation.
pub(crate) struct Acting {
    pub organisation: Head,
    pub role: Role,
    pub order_limit: Option<Money>,
}

impl Acting {
    async fn with(tx: &mut TenantTx, who: CustomerId, head: Head) -> Result<Self, TradeError> {
        let tenant = tx.tenant().0;
        // Read after the lock, so it is what counts now.
        let row: Option<(String, Option<i64>)> = sqlx::query_as(
            "SELECT role, order_limit FROM trade.member
             WHERE tenant_id = $1 AND customer_id = $2 AND organisation_id = $3",
        )
        .bind(tenant)
        .bind(who.0)
        .bind(head.organisation_id)
        .fetch_optional(tx.conn())
        .await?;
        let (text, limit) = row.ok_or(TradeError::NoOrganisation)?;
        let currency = head.currency()?;
        Ok(Self {
            organisation: head,
            role: role(&text)?,
            order_limit: limit.map(|minor| Money::new(minor, currency)),
        })
    }

    /// Whoever is signed in, and the organisation that follows from it.
    pub(crate) async fn read(tx: &mut TenantTx, who: CustomerId) -> Result<Self, TradeError> {
        let id = organisation_of(tx, who).await?;
        let head = Head::read(tx, id).await?;
        Self::with(tx, who, head).await
    }

    /// The same, with the organisation locked.
    pub(crate) async fn lock(tx: &mut TenantTx, who: CustomerId) -> Result<Self, TradeError> {
        let id = organisation_of(tx, who).await?;
        let head = Head::lock(tx, id).await?;
        Self::with(tx, who, head).await
    }

    fn must_be_admin(&self) -> Result<(), TradeError> {
        self.organisation.must_be_active()?;
        match self.role {
            Role::Admin => Ok(()),
            Role::Buyer | Role::Approver => Err(TradeError::Role("an admin")),
        }
    }

    pub(crate) fn must_approve(&self) -> Result<(), TradeError> {
        match self.role {
            Role::Admin | Role::Approver => Ok(()),
            Role::Buyer => Err(TradeError::Role("an approver or an admin")),
        }
    }

    /// Whether an amount is more than this person may decide about alone.
    pub(crate) fn over_limit(&self, total: Money) -> bool {
        self.order_limit.is_some_and(|limit| {
            limit.currency() != total.currency() || total.minor() > limit.minor()
        })
    }
}

async fn organisation_of(tx: &mut TenantTx, who: CustomerId) -> Result<Uuid, TradeError> {
    let tenant = tx.tenant().0;
    sqlx::query_scalar(
        "SELECT organisation_id FROM trade.member WHERE tenant_id = $1 AND customer_id = $2",
    )
    .bind(tenant)
    .bind(who.0)
    .fetch_optional(tx.conn())
    .await?
    .ok_or(TradeError::NoOrganisation)
}

/// The organisation of whoever is signed in, and their own part in it.
pub async fn me(
    tx: &mut TenantTx,
    vault: &Vault,
    who: CustomerId,
) -> Result<(Organisation, Member), TradeError> {
    let id = organisation_of(tx, who).await?;
    let organisation = organisation(tx, vault, id).await?;
    let member = one(tx, vault, id, Find::Customer(who)).await?;
    Ok((organisation, member))
}

/// For whom each of these customers buys. Those who buy for nobody are left out.
pub async fn memberships(
    tx: &mut TenantTx,
    customers: &[CustomerId],
) -> Result<BTreeMap<Uuid, Membership>, TradeError> {
    let ids: Vec<Uuid> = customers.iter().map(|id| id.0).collect();
    let tenant = tx.tenant().0;
    let rows: Vec<(Uuid, Uuid, String, String)> = sqlx::query_as(
        "SELECT m.customer_id, o.organisation_id, o.name, m.role
         FROM trade.member AS m
         JOIN trade.organisation AS o
             ON o.tenant_id = $1 AND o.organisation_id = m.organisation_id
         WHERE m.tenant_id = $1 AND m.customer_id = ANY ($2)",
    )
    .bind(tenant)
    .bind(ids)
    .fetch_all(tx.conn())
    .await?;
    rows.into_iter()
        .map(|(customer, organisation, name, text)| {
            let role = role(&text)?;
            let membership = Membership {
                organisation,
                name,
                role,
            };
            Ok((customer, membership))
        })
        .collect()
}

enum Find {
    Member(Uuid),
    Customer(CustomerId),
}

async fn one(
    tx: &mut TenantTx,
    vault: &Vault,
    organisation: Uuid,
    find: Find,
) -> Result<Member, TradeError> {
    let (member, customer) = match find {
        Find::Member(id) => (Some(id), None),
        Find::Customer(id) => (None, Some(id.0)),
    };
    let currency = Head::read(tx, organisation).await?.currency()?;
    let tenant = tx.tenant();
    let row: Option<Row> = sqlx::query_as(
        "SELECT member_id, customer_id, email_sealed, name_sealed, role, order_limit
         FROM trade.member
         WHERE tenant_id = $1 AND organisation_id = $2 AND (member_id = $3 OR customer_id = $4)",
    )
    .bind(tenant.0)
    .bind(organisation)
    .bind(member)
    .bind(customer)
    .fetch_optional(tx.conn())
    .await?;
    row.ok_or(TradeError::NotFound)?
        .show(&vault.tenant(tenant), currency)
}

/// Whose members they are, and who asks.
#[derive(Clone, Copy)]
pub enum By {
    /// Staff, for any organisation of the shop.
    Staff(Uuid),
    /// An admin, for their own organisation.
    Admin(CustomerId),
}

async fn enter(tx: &mut TenantTx, by: By, lock: bool) -> Result<Head, TradeError> {
    match by {
        By::Staff(id) if lock => Head::lock(tx, id).await,
        By::Staff(id) => Head::read(tx, id).await,
        By::Admin(who) => {
            let acting = if lock {
                Acting::lock(tx, who).await?
            } else {
                Acting::read(tx, who).await?
            };
            acting.must_be_admin()?;
            Ok(acting.organisation)
        }
    }
}

pub async fn members(tx: &mut TenantTx, vault: &Vault, by: By) -> Result<Vec<Member>, TradeError> {
    let head = enter(tx, by, false).await?;
    let tenant = tx.tenant();
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT member_id, customer_id, email_sealed, name_sealed, role, order_limit
         FROM trade.member WHERE tenant_id = $1 AND organisation_id = $2
         ORDER BY member_id LIMIT $3",
    )
    .bind(tenant.0)
    .bind(head.organisation_id)
    .bind(MAX_MEMBERS)
    .fetch_all(tx.conn())
    .await?;
    let own = vault.tenant(tenant);
    let currency = head.currency()?;
    rows.into_iter()
        .map(|row| row.show(&own, currency))
        .collect()
}

/// The limit to store. An admin has none: they set the limits, so their own protects
/// nobody, and the only admin would wait for an approval that nobody can give.
fn limit(role: Role, input: Option<Money>, currency: Currency) -> Result<Option<i64>, TradeError> {
    match input {
        None => Ok(None),
        Some(_) if role == Role::Admin => Err(TradeError::Invalid(
            "`order_limit` must be null for an admin, who could lift it",
        )),
        Some(limit) if limit.currency() == currency && limit.minor() >= 0 => {
            Ok(Some(limit.minor()))
        }
        Some(_) => Err(TradeError::Invalid(
            "`order_limit` must be null, or an amount in the organisation's currency",
        )),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn insert(
    tx: &mut TenantTx,
    vault: &TenantVault,
    organisation: Uuid,
    who: CustomerId,
    email: &str,
    name: &str,
    role: Role,
    order_limit: Option<i64>,
) -> Result<Uuid, TradeError> {
    let tenant = tx.tenant().0;
    let id = Uuid::now_v7();
    let added = sqlx::query(
        "INSERT INTO trade.member
             (tenant_id, member_id, organisation_id, customer_id, email_sealed, name_sealed, role,
              order_limit)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         ON CONFLICT (tenant_id, customer_id) DO NOTHING",
    )
    .bind(tenant)
    .bind(id)
    .bind(organisation)
    .bind(who.0)
    .bind(vault.seal(EMAIL, email.as_bytes())?)
    .bind(vault.seal(NAME, name.as_bytes())?)
    .bind(role.as_str())
    .bind(order_limit)
    .execute(tx.conn())
    .await?;
    if added.rows_affected() == 1 {
        Ok(id)
    } else {
        Err(TradeError::AlreadyMember)
    }
}

/// Adds a person by their address, and mails them. They sign in as any customer
/// does, which proves that the address is theirs.
pub async fn add_member(
    tx: &mut TenantTx,
    vault: &Vault,
    by: By,
    input: &MemberInput,
) -> Result<Member, TradeError> {
    let email = Email::parse(&input.email)?;
    let name = lynerrum_identity::name(&input.name)?;
    let head = enter(tx, by, true).await?;
    let id = head.organisation_id;
    let order_limit = limit(input.role, input.order_limit, head.currency()?)?;
    let tenant = tx.tenant();
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM trade.member WHERE tenant_id = $1 AND organisation_id = $2",
    )
    .bind(tenant.0)
    .bind(id)
    .fetch_one(tx.conn())
    .await?;
    if count >= MAX_MEMBERS {
        return Err(TradeError::TooManyMembers);
    }
    let who = customer::find_or_create(tx, vault, &email, &name).await?;
    let own = vault.tenant(tenant);
    let role = input.role;
    let added = insert(tx, &own, id, who, email.as_str(), &name, role, order_limit).await;
    if matches!(added, Err(TradeError::AlreadyMember)) && organisation_of(tx, who).await? != id {
        return Err(TradeError::CannotAdd);
    }
    let member = added?;
    let shop = lynerrum_storefront::settings(tx).await?.name;
    let text = format!(
        "You can now order from {shop} for {}. Sign in to the shop with this email address.\n\n\
         If you do not know this business, reply to the shop.\n\n{shop}",
        head.name
    );
    let subject = format!("You can order for {}", head.name);
    queue_mail(tx, vault, email.as_str(), &subject, &text).await?;
    one(tx, vault, id, Find::Member(member)).await
}

/// Refuses to go on if this is the only admin. The organisation is locked, so two
/// admins cannot remove each other at the same moment.
async fn keep_an_admin(
    tx: &mut TenantTx,
    organisation: Uuid,
    member: Uuid,
) -> Result<(), TradeError> {
    let tenant = tx.tenant().0;
    let (this, others): (bool, i64) = sqlx::query_as(
        "SELECT COALESCE(bool_or(member_id = $3), false), count(*) FILTER (WHERE member_id <> $3)
         FROM trade.member WHERE tenant_id = $1 AND organisation_id = $2 AND role = 'admin'",
    )
    .bind(tenant)
    .bind(organisation)
    .bind(member)
    .fetch_one(tx.conn())
    .await?;
    if this && others == 0 {
        Err(TradeError::LastAdmin)
    } else {
        Ok(())
    }
}

pub async fn change_member(
    tx: &mut TenantTx,
    vault: &Vault,
    by: By,
    member: Uuid,
    input: &MemberInput,
) -> Result<Member, TradeError> {
    let email = Email::parse(&input.email)?;
    let name = lynerrum_identity::name(&input.name)?;
    let head = enter(tx, by, true).await?;
    let id = head.organisation_id;
    let order_limit = limit(input.role, input.order_limit, head.currency()?)?;
    let before = one(tx, vault, id, Find::Member(member)).await?;
    if before.email != email.as_str() {
        return Err(TradeError::Invalid(
            "`email` cannot change. Remove this person and add the new address",
        ));
    }
    if input.role != Role::Admin {
        keep_an_admin(tx, id, member).await?;
    }
    let tenant = tx.tenant();
    sqlx::query(
        "UPDATE trade.member SET name_sealed = $4, role = $5, order_limit = $6
         WHERE tenant_id = $1 AND organisation_id = $2 AND member_id = $3",
    )
    .bind(tenant.0)
    .bind(id)
    .bind(member)
    .bind(vault.tenant(tenant).seal(NAME, name.as_bytes())?)
    .bind(input.role.as_str())
    .bind(order_limit)
    .execute(tx.conn())
    .await?;
    one(tx, vault, id, Find::Member(member)).await
}

/// Ends a membership. The person keeps their account and the orders they placed.
pub async fn remove_member(tx: &mut TenantTx, by: By, member: Uuid) -> Result<(), TradeError> {
    let id = enter(tx, by, true).await?.organisation_id;
    keep_an_admin(tx, id, member).await?;
    delete(tx, id, member).await
}

async fn delete(tx: &mut TenantTx, organisation: Uuid, member: Uuid) -> Result<(), TradeError> {
    let tenant = tx.tenant().0;
    let gone = sqlx::query(
        "DELETE FROM trade.member
         WHERE tenant_id = $1 AND organisation_id = $2 AND member_id = $3",
    )
    .bind(tenant)
    .bind(organisation)
    .bind(member)
    .execute(tx.conn())
    .await?;
    if gone.rows_affected() == 1 {
        Ok(())
    } else {
        Err(TradeError::NotFound)
    }
}

/// What this module holds about a customer, or `None`.
pub async fn export(
    tx: &mut TenantTx,
    vault: &Vault,
    who: CustomerId,
) -> Result<Option<Value>, TradeError> {
    let (organisation, member) = match me(tx, vault, who).await {
        Ok(found) => found,
        Err(TradeError::NoOrganisation) => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok(Some(json!({
        "organisation": organisation.name,
        "email": member.email,
        "name": member.name,
        "role": member.role.as_str(),
        "order_limit": member.order_limit,
    })))
}

/// Forgets a customer, before their account is erased. The last admin must first
/// hand over. When the last person leaves, the organisation is closed and loses its
/// telephone and GST number, which could be that person's own; its orders and
/// invoices stay. It cannot leave a debt behind.
pub async fn erase_customer(
    tx: &mut TenantTx,
    vault: &Vault,
    who: CustomerId,
) -> Result<(), TradeError> {
    let head = match Acting::lock(tx, who).await {
        Ok(acting) => acting.organisation,
        Err(TradeError::NoOrganisation) => return Ok(()),
        Err(error) => return Err(error),
    };
    let id = head.organisation_id;
    let member = one(tx, vault, id, Find::Customer(who)).await?;
    let tenant = tx.tenant().0;
    let people: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM trade.member WHERE tenant_id = $1 AND organisation_id = $2",
    )
    .bind(tenant)
    .bind(id)
    .fetch_one(tx.conn())
    .await?;
    if people > 1 {
        keep_an_admin(tx, id, member.id).await?;
    } else {
        if ledger::owed_by(tx, id, head.currency()?).await?.minor() > 0 {
            return Err(TradeError::MoneyOwed);
        }
        sqlx::query(
            "UPDATE trade.organisation
             SET state = 'suspended', phone_sealed = NULL, gstin_sealed = NULL
             WHERE tenant_id = $1 AND organisation_id = $2",
        )
        .bind(tenant)
        .bind(id)
        .execute(tx.conn())
        .await?;
    }
    delete(tx, id, member.id).await
}
