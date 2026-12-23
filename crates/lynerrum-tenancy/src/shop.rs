// SPDX-License-Identifier: AGPL-3.0-only
//! Shops as the operator sees them: names, addresses, plans and sizes.

use lynerrum_db::{DbError, PlatformTx, TenantScope};
use lynerrum_vault::Vault;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::dns::{Lookup, RECORD};
use crate::{OperatorId, TenancyError, trail};

const ANSWER: &str = "tenancy.request";
const MAX_CLAIMS: i64 = 20;
/// Short names that would mislead people as part of an address.
const RESERVED: [&str; 14] = [
    "admin", "api", "app", "billing", "console", "lynerrum", "ftp", "mail", "ns1", "ns2",
    "operator", "status", "support", "www",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ShopState {
    Active,
    Suspended,
    /// Out of the public's sight. Its staff can take their data until it is deleted.
    Closing,
}

impl ShopState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Suspended => "suspended",
            Self::Closing => "closing",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct Usage {
    pub orders_30_days: i64,
    pub products: i64,
    pub staff: i64,
    pub storage_bytes: i64,
    pub api_requests_today: i64,
}

/// A host that waits for its DNS record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct Claim {
    pub host: String,
    /// True once the shop answers at this host. Then no record is needed.
    pub verified: bool,
    /// Where to put the TXT record, and what it must say.
    pub txt_name: String,
    pub txt_value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = Tenant)]
pub struct ShopInfo {
    pub id: Uuid,
    pub slug: String,
    pub name: String,
    pub plan: String,
    pub cell: String,
    pub state: String,
    pub domains: Vec<String>,
    /// Null in lists.
    #[schema(required)]
    pub pending_domains: Option<Vec<Claim>>,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub created_at: OffsetDateTime,
    /// When a closing shop is deleted.
    #[serde(serialize_with = "time::serde::rfc3339::option::serialize")]
    #[schema(value_type = Option<String>, format = DateTime, required)]
    pub delete_after: Option<OffsetDateTime>,
    pub usage: Usage,
}

/// Up to `max` lower-case letters, digits and hyphens, with no hyphen at an end.
pub(crate) fn is_label(text: &str, max: usize) -> bool {
    !text.is_empty()
        && text.len() <= max
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !text.starts_with('-')
        && !text.ends_with('-')
}

pub(crate) fn check_name(name: &str) -> Result<(), TenancyError> {
    if name.trim() != name || name.is_empty() || name.chars().count() > 100 {
        return Err(TenancyError::Invalid(
            "`name` must be 1 to 100 characters, with no space at its ends",
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(TenancyError::Invalid("`name` must be one line of text"));
    }
    Ok(())
}

fn check_slug(slug: &str) -> Result<(), TenancyError> {
    if !is_label(slug, 40) || slug.starts_with("xn--") {
        return Err(TenancyError::Invalid(
            "`slug` must be 1 to 40 lower-case letters, digits and hyphens",
        ));
    }
    if RESERVED.contains(&slug) {
        return Err(TenancyError::Invalid("this short name is reserved"));
    }
    Ok(())
}

/// The host in the form the directory uses.
fn check_host(host: &str) -> Result<String, TenancyError> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let labels = host.split('.').count();
    // The longest name of the record must still fit in 253 characters.
    let fits = host.len() < 253 - RECORD.len() && host.split('.').all(|l| is_label(l, 63));
    let numbers = host
        .rsplit('.')
        .next()
        .is_some_and(|last| last.bytes().all(|b| b.is_ascii_digit()));
    if !fits || labels < 2 || numbers {
        return Err(TenancyError::Invalid(
            "`host` must be a name such as shop.example.test, without a port",
        ));
    }
    Ok(host)
}

/// Names of the installation itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct Names<'a> {
    /// Shops get `<slug>.<this>` without proof, because it is the operator's.
    pub shop_domain: Option<&'a str>,
    /// Hosts of the console, which no shop may have.
    pub reserved: &'a [String],
}

impl Names<'_> {
    fn own(&self, slug: &str) -> Option<String> {
        self.shop_domain.map(|domain| format!("{slug}.{domain}"))
    }

    fn refuse_ours(&self, host: &str) -> Result<(), TenancyError> {
        let below = |domain: &str| {
            host == domain
                || host
                    .strip_suffix(domain)
                    .is_some_and(|start| start.ends_with('.'))
        };
        if self.shop_domain.is_some_and(below) || self.reserved.iter().any(|name| name == host) {
            return Err(TenancyError::Invalid(
                "this host belongs to the installation itself",
            ));
        }
        Ok(())
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    slug: String,
    name: String,
    plan: String,
    cell: String,
    state: String,
    close_after: Option<OffsetDateTime>,
    created_at: OffsetDateTime,
    hosts: Vec<String>,
    orders_30_days: i64,
    products: i64,
    staff: i64,
    storage_bytes: i64,
    api_requests_today: i64,
}

impl From<Row> for ShopInfo {
    fn from(row: Row) -> Self {
        Self {
            id: row.id,
            slug: row.slug,
            name: row.name,
            plan: row.plan,
            cell: row.cell,
            state: row.state,
            domains: row.hosts,
            pending_domains: None,
            created_at: row.created_at,
            delete_after: row.close_after,
            usage: Usage {
                orders_30_days: row.orders_30_days,
                products: row.products,
                staff: row.staff,
                storage_bytes: row.storage_bytes,
                api_requests_today: row.api_requests_today,
            },
        }
    }
}

/// The newest first. `search` looks in the short name, the name and the hosts.
pub async fn shops(
    tx: &mut PlatformTx,
    search: Option<&str>,
    after: Option<Uuid>,
    limit: i64,
) -> Result<Vec<ShopInfo>, TenancyError> {
    let rows: Vec<Row> = sqlx::query_as("SELECT * FROM tenancy.shops($1, NULL, $2, $3)")
        .bind(search)
        .bind(after)
        .bind(i32::try_from(limit).unwrap_or(i32::MAX))
        .fetch_all(tx.conn())
        .await?;
    Ok(rows.into_iter().map(ShopInfo::from).collect())
}

pub async fn shop(tx: &mut PlatformTx, id: Uuid) -> Result<ShopInfo, TenancyError> {
    let row: Option<Row> = sqlx::query_as("SELECT * FROM tenancy.shops(NULL, $1, NULL, 1)")
        .bind(id)
        .fetch_optional(tx.conn())
        .await?;
    let mut shop = ShopInfo::from(row.ok_or(TenancyError::Unknown)?);
    let claims: Vec<(String, String)> = sqlx::query_as(
        "SELECT host, token FROM tenancy.domain_claim WHERE tenant_id = $1 ORDER BY created_at, host",
    )
    .bind(id)
    .fetch_all(tx.conn())
    .await?;
    shop.pending_domains = Some(
        claims
            .into_iter()
            .map(|(host, token)| claim_of(host, &token))
            .collect(),
    );
    Ok(shop)
}

fn claim_of(host: String, token: &str) -> Claim {
    Claim {
        txt_name: format!("{RECORD}.{host}"),
        txt_value: format!("lynerrum-verify={token}"),
        verified: false,
        host,
    }
}

/// Which unique rule a statement broke, if that is why it failed.
fn broken_rule(error: &DbError) -> Option<&str> {
    match error {
        DbError::Sql(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            error.constraint()
        }
        _ => None,
    }
}

/// What a new shop needs.
#[derive(Clone, Copy, Debug)]
pub struct NewShop<'a> {
    pub slug: &'a str,
    pub name: &'a str,
    pub plan: &'a str,
}

/// Where the making of a shop stands.
pub enum Making {
    /// Put the owner in charge with this scope, and then call [`finish`].
    Open(TenantScope),
    /// This key was answered before.
    Done(Value),
}

/// Makes a shop, once for each `key`. If a request was cut off in the middle, its
/// repeat goes on with the same shop, for an hour.
pub async fn start(
    tx: &mut PlatformTx,
    vault: &Vault,
    who: OperatorId,
    key: &str,
    request: &[u8],
    new: NewShop<'_>,
    names: Names<'_>,
) -> Result<Making, TenancyError> {
    let keys = vault.platform();
    let hash = keys.index(ANSWER, request)?;
    // Two requests with one key take turns.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 80))")
        .bind(format!("{} {key}", who.0))
        .execute(tx.conn())
        .await?;
    let before: Option<(Vec<u8>, Uuid, Option<Vec<u8>>)> = sqlx::query_as(
        "SELECT request_hash, tenant_id, sealed_answer FROM tenancy.request
         WHERE operator_id = $1 AND key = $2",
    )
    .bind(who.0)
    .bind(key)
    .fetch_optional(tx.conn())
    .await?;
    if let Some((asked, tenant, answer)) = before {
        if asked != hash {
            return Err(TenancyError::KeyReused);
        }
        if let Some(sealed) = answer {
            let plain = keys.open(ANSWER, &sealed)?;
            return serde_json::from_slice(&plain)
                .map(Making::Done)
                .map_err(|_| lynerrum_vault::VaultError::CannotOpen.into());
        }
        let scope = tx.unfinished_tenant(tenant).await?;
        return scope.map(Making::Open).ok_or(TenancyError::TooLate);
    }
    let scope = make(tx, Some(who), new, names).await?;
    sqlx::query(
        "INSERT INTO tenancy.request (operator_id, key, request_hash, tenant_id)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(who.0)
    .bind(key)
    .bind(hash.as_slice())
    .bind(scope.tenant().0)
    .execute(tx.conn())
    .await?;
    Ok(Making::Open(scope))
}

/// Makes a shop. The caller puts its owner in charge and then calls `hand_over`.
pub async fn make(
    tx: &mut PlatformTx,
    who: Option<OperatorId>,
    new: NewShop<'_>,
    names: Names<'_>,
) -> Result<TenantScope, TenancyError> {
    check_slug(new.slug)?;
    check_name(new.name)?;
    let host = names.own(new.slug);
    let made = tx.new_tenant(new.slug, host.as_deref()).await;
    let scope = made.map_err(|error| match broken_rule(&error) {
        Some("tenant_slug_key") => TenancyError::SlugTaken,
        Some("domain_pkey") => TenancyError::HostTaken,
        _ => error.into(),
    })?;
    let tenant = scope.tenant().0;
    set_details(tx, tenant, new.name, new.plan).await?;
    let detail = json!({ "plan": new.plan });
    trail::note(tx, who, "tenant.created", Some(tenant), detail).await?;
    Ok(scope)
}

/// Ends the making of a shop. From now on the console has no way into it.
pub async fn finish(
    tx: &mut PlatformTx,
    vault: &Vault,
    who: OperatorId,
    key: &str,
    scope: &TenantScope,
    answer: &Value,
) -> Result<(), TenancyError> {
    tx.hand_over(scope).await?;
    sqlx::query(
        "UPDATE tenancy.request SET sealed_answer = $3 WHERE operator_id = $1 AND key = $2",
    )
    .bind(who.0)
    .bind(key)
    .bind(
        vault
            .platform()
            .seal(ANSWER, answer.to_string().as_bytes())?,
    )
    .execute(tx.conn())
    .await?;
    Ok(())
}

async fn set_details(
    tx: &mut PlatformTx,
    tenant: Uuid,
    name: &str,
    plan: &str,
) -> Result<(), TenancyError> {
    let changed = sqlx::query(
        "UPDATE tenancy.shop SET name = $2, plan = $3
         WHERE tenant_id = $1 AND EXISTS (SELECT FROM tenancy.plan WHERE code = $3)",
    )
    .bind(tenant)
    .bind(name)
    .bind(plan)
    .execute(tx.conn())
    .await?;
    if changed.rows_affected() == 0 {
        return Err(TenancyError::Unknown);
    }
    Ok(())
}

/// Changes a shop. Closing starts the time after which it is deleted, and any other
/// state stops that, until the deletion itself has begun.
pub async fn update(
    tx: &mut PlatformTx,
    who: OperatorId,
    id: Uuid,
    name: &str,
    plan: &str,
    state: ShopState,
    grace_days: i32,
) -> Result<ShopInfo, TenancyError> {
    check_name(name)?;
    let old = shop(tx, id).await?;
    let before: Option<String> = sqlx::query_scalar("SELECT tenancy.set_state($1, $2, $3)")
        .bind(id)
        .bind(state.as_str())
        .bind(grace_days)
        .fetch_one(tx.conn())
        .await?;
    let before = before.ok_or(TenancyError::Erasing)?;
    set_details(tx, id, name, plan).await?;
    if before != state.as_str() {
        let action = match (before.as_str(), state) {
            ("closing", _) => "tenant.kept",
            (_, ShopState::Active) => "tenant.activated",
            (_, ShopState::Suspended) => "tenant.suspended",
            (_, ShopState::Closing) => "tenant.closed",
        };
        let detail = json!({ "from": before, "to": state.as_str() });
        trail::note(tx, Some(who), action, Some(id), detail).await?;
    }
    if old.plan != plan || old.name != name {
        let detail = json!({
            "from_plan": old.plan, "to_plan": plan, "renamed": old.name != name,
        });
        trail::note(tx, Some(who), "tenant.changed", Some(id), detail).await?;
    }
    shop(tx, id).await
}

// -------------------------------------------------------------------- domains

/// Notes that a shop wants to answer at `host`, and says which DNS record proves that
/// it may. Asking again gives the same record.
pub async fn claim(
    tx: &mut PlatformTx,
    who: OperatorId,
    id: Uuid,
    host: &str,
    names: Names<'_>,
) -> Result<Claim, TenancyError> {
    let host = check_host(host)?;
    names.refuse_ours(&host)?;
    let shop = shop(tx, id).await?;
    if shop.domains.contains(&host) {
        return Ok(Claim {
            host,
            verified: true,
            txt_name: String::new(),
            txt_value: String::new(),
        });
    }
    let claims = shop.pending_domains.unwrap_or_default();
    if let Some(known) = claims.iter().find(|claim| claim.host == host) {
        return Ok(known.clone());
    }
    if i64::try_from(claims.len()).unwrap_or(i64::MAX) >= MAX_CLAIMS {
        return Err(TenancyError::Invalid(
            "too many hosts of this shop wait for their DNS record",
        ));
    }
    let token = lynerrum_identity::Token::generate()?;
    // Two requests at once must agree on one token.
    sqlx::query(
        "INSERT INTO tenancy.domain_claim (tenant_id, host, token) VALUES ($1, $2, $3)
         ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(&host)
    .bind(token.as_str())
    .execute(tx.conn())
    .await?;
    let token: String = sqlx::query_scalar(
        "SELECT token FROM tenancy.domain_claim WHERE tenant_id = $1 AND host = $2",
    )
    .bind(id)
    .bind(&host)
    .fetch_one(tx.conn())
    .await?;
    trail::note(tx, Some(who), "domain.claimed", Some(id), json!({})).await?;
    Ok(claim_of(host, &token))
}

/// Asks the DNS whether the record is there. Call it outside any transaction.
pub async fn is_proved(claim: &Claim, lookup: &Lookup) -> bool {
    match lookup.txt(&claim.txt_name).await {
        Ok(texts) => texts.iter().any(|text| text.trim() == claim.txt_value),
        Err(error) => {
            tracing::info!(%error, "a DNS record could not be read");
            false
        }
    }
}

/// Gives a proved host to the shop. Several shops may claim one host; the first that
/// proves it gets it.
pub async fn attach(
    tx: &mut PlatformTx,
    who: OperatorId,
    id: Uuid,
    claim: &Claim,
) -> Result<(), TenancyError> {
    let token = claim.txt_value.trim_start_matches("lynerrum-verify=");
    let attached: bool = sqlx::query_scalar("SELECT tenancy.attach($1, $2, $3)")
        .bind(id)
        .bind(&claim.host)
        .bind(token)
        .fetch_one(tx.conn())
        .await?;
    if !attached {
        return Err(TenancyError::HostTaken);
    }
    trail::note(tx, Some(who), "domain.added", Some(id), json!({})).await?;
    Ok(())
}

/// Takes a host, or a claim to one, away from a shop.
pub async fn detach(
    tx: &mut PlatformTx,
    who: OperatorId,
    id: Uuid,
    host: &str,
) -> Result<(), TenancyError> {
    let host = host.to_ascii_lowercase();
    let detached: bool = sqlx::query_scalar("SELECT tenancy.detach($1, $2)")
        .bind(id)
        .bind(&host)
        .fetch_one(tx.conn())
        .await?;
    let claims = sqlx::query("DELETE FROM tenancy.domain_claim WHERE tenant_id = $1 AND host = $2")
        .bind(id)
        .bind(&host)
        .execute(tx.conn())
        .await?;
    if !detached && claims.rows_affected() == 0 {
        return Err(TenancyError::Unknown);
    }
    trail::note(tx, Some(who), "domain.removed", Some(id), json!({})).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        assert_eq!(
            check_host("Shop.Example.Test.").unwrap(),
            "shop.example.test"
        );
        for bad in [
            "",
            "shop",
            "shop.example.test:80",
            "10.0.0.1",
            "-a.test",
            "a..test",
            "a b.test",
            "*.example.test",
        ] {
            assert!(check_host(bad).is_err(), "{bad}");
        }
        assert!(check_host(&format!("{}.test", "a.".repeat(120))).is_err());
    }

    #[test]
    fn hosts_of_the_installation_are_not_for_shops() {
        let reserved = ["console.example.test".to_owned()];
        let names = Names {
            shop_domain: Some("shops.test"),
            reserved: &reserved,
        };
        for ours in ["shops.test", "a.shops.test", "console.example.test"] {
            assert!(names.refuse_ours(ours).is_err(), "{ours}");
        }
        for theirs in ["myshops.test", "a.example.test"] {
            assert!(names.refuse_ours(theirs).is_ok(), "{theirs}");
        }
    }

    #[test]
    fn short_names() {
        for good in ["a", "north-1", "9lives"] {
            assert!(check_slug(good).is_ok(), "{good}");
        }
        for bad in ["", "-a", "a-", "A", "a.b", "www", "console", "xn--a"] {
            assert!(check_slug(bad).is_err(), "{bad}");
        }
    }
}
