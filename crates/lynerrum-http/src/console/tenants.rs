// SPDX-License-Identifier: AGPL-3.0-only
//! Shops, plans, health and the trail.

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lynerrum_db::TenantScope;
use lynerrum_identity::{Email, queue_mail, staff};
use lynerrum_kernel::Money;
use lynerrum_tenancy::health::{self, Health};
use lynerrum_tenancy::plan::{self, Limits, Plan};
use lynerrum_tenancy::shop::{self, Claim, Making, NewShop, ShopInfo, ShopState};
use lynerrum_tenancy::trail::{self, Line};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{AtConsole, Console, Operator};
use crate::auth::PERMISSIONS;
use crate::body::{Page, idempotency_key, ids, limit, parse, query, read};
use crate::limit as limits;
use crate::problem::Problem;
use crate::state::AppState;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    q: Option<String>,
    after: Option<Uuid>,
    limit: Option<u32>,
}

/// The shops, the newest first. Numbers only: nothing of what a shop holds.
#[utoipa::path(get, path = "/console/tenants", tag = "console",
    params(("q" = Option<String>, Query, description = "Part of the short name, the name or a host"),
           ("after" = Option<String>, Query), ("limit" = Option<u32>, Query)),
    responses(
        (status = 200, description = "Shops", body = Page<ShopInfo>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("operator" = [])))]
pub async fn list(
    operator: Operator,
    search: Result<Query<Search>, QueryRejection>,
) -> Result<Json<Page<ShopInfo>>, Problem> {
    let search = query(search)?;
    let limit = limit(search.limit)?;
    let q = search.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    if q.is_some_and(|q| q.len() > 200) {
        return Err(Problem::refused("invalid_query", "`q` is too long."));
    }
    let mut tx = operator.console.db.begin().await?;
    let mut items = shop::shops(&mut tx, q, search.after, limit + 1).await?;
    let more = items.len() as i64 > limit;
    items.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    let next = items
        .last()
        .filter(|_| more)
        .map(|last| last.id.to_string());
    Ok(Json(Page { items, next }))
}

#[utoipa::path(get, path = "/console/tenants/{id}", tag = "console",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "The shop", body = ShopInfo),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("operator" = [])))]
pub async fn get_one(
    operator: Operator,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<ShopInfo>, Problem> {
    let id = ids(path)?;
    let mut tx = operator.console.db.begin().await?;
    Ok(Json(shop::shop(&mut tx, id).await?))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewTenant {
    slug: String,
    name: String,
    plan: String,
    /// Gets every permission in the shop, by an invitation.
    owner_email: String,
    /// A host of the shop's own. It waits for its DNS record.
    host: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct CreatedTenant {
    tenant: ShopInfo,
    /// Send this to the owner. It works once.
    invite_url: String,
}

fn url(state: &AppState, host: &str) -> String {
    let scheme = if state.settings.secure_cookies {
        "https"
    } else {
        "http"
    };
    format!("{scheme}://{host}")
}

/// Puts the owner in charge of a new shop, with a mail if `mail` says so. This runs as
/// the server's usual role: the console's cannot write into a shop.
async fn invite_owner(
    state: &AppState,
    scope: &TenantScope,
    email: &Email,
    host: &str,
    mail: Option<&str>,
) -> Result<String, Problem> {
    let mut tx = state.db.tenant_tx(scope, "tenancy.invite_owner").await?;
    let permissions = PERMISSIONS.map(str::to_owned);
    let token = staff::invite_owner(&mut tx, &state.vault, email, &permissions).await?;
    // A repeat of a request that was cut off may find the owner in charge already. A new
    // invitation would then be a way for the operator to take the shop. This is
    // asked last, when an owner who accepts at this moment has to wait or is seen.
    if staff::anybody_in_charge(&mut tx).await? {
        return Err(lynerrum_tenancy::TenancyError::TooLate.into());
    }
    let invite = staff::invite_url(&url(state, host), &token);
    if let Some(name) = mail {
        let text = format!(
            "Your shop {name} is ready. Open this link and choose a password:\n\n{invite}\n\n\
             It works once, for {} days. If you did not ask for a shop, ignore this mail.\n",
            staff::INVITE_DAYS
        );
        queue_mail(
            &mut tx,
            &state.vault,
            email.as_str(),
            "Your new shop",
            &text,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(invite)
}

/// Makes a shop and an invitation for its owner. If the answer never came, send the
/// same request with the same key again within an hour.
#[utoipa::path(post, path = "/console/tenants", tag = "console",
    request_body = NewTenant,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The new shop", body = CreatedTenant),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("operator" = [])))]
pub async fn create(
    State(state): State<AppState>,
    operator: Operator,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: NewTenant = parse(&body)?;
    let email = Email::parse(&input.owner_email)?;
    let console = &operator.console;
    let own = console
        .shop_domain
        .as_ref()
        .map(|domain| format!("{}.{domain}", input.slug));
    let wanted = input
        .host
        .as_ref()
        .filter(|host| own.as_ref() != Some(host));
    let Some(address) = own.as_ref().or(wanted).cloned() else {
        return Err(Problem::invalid_body(
            "`host` is needed, because this installation has no domain for shops",
        ));
    };
    let new = NewShop {
        slug: &input.slug,
        name: &input.name,
        plan: &input.plan,
    };
    let mut tx = console.db.begin().await?;
    let made = shop::start(
        &mut tx,
        &state.vault,
        operator.id,
        key.as_str(),
        &body,
        new,
        console.names(),
    )
    .await;
    let scope = match made {
        Ok(Making::Done(answer)) => {
            return Ok((StatusCode::CREATED, Json(answer)).into_response());
        }
        Ok(Making::Open(scope)) => scope,
        // Here "unknown" can only be the plan.
        Err(lynerrum_tenancy::TenancyError::Unknown) => {
            return Err(Problem::invalid_body("there is no such plan"));
        }
        Err(error) => return Err(error.into()),
    };
    if let Some(host) = wanted {
        let id = scope.tenant().0;
        shop::claim(&mut tx, operator.id, id, host, console.names()).await?;
    }
    tx.commit().await?;

    let invite_url = invite_owner(&state, &scope, &email, &address, None).await?;
    let mut tx = console.db.begin().await?;
    let answer = CreatedTenant {
        tenant: shop::shop(&mut tx, scope.tenant().0).await?,
        invite_url,
    };
    let answer = serde_json::to_value(answer).map_err(|error| Problem::internal(&error))?;
    shop::finish(
        &mut tx,
        &state.vault,
        operator.id,
        key.as_str(),
        &scope,
        &answer,
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(answer)).into_response())
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct TenantChange {
    name: String,
    plan: String,
    state: ShopState,
}

/// Changes a shop. `closing` starts the time after which everything of the shop is
/// deleted; any other state stops that. Needs a sign-in of the last ten minutes.
#[utoipa::path(put, path = "/console/tenants/{id}", tag = "console",
    request_body = TenantChange,
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "Changed", body = ShopInfo),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("operator" = [])))]
pub async fn change(
    operator: Operator,
    path: Result<Path<Uuid>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<ShopInfo>, Problem> {
    operator.require_fresh()?;
    let id = ids(path)?;
    let input: TenantChange = parse(&read(body)?)?;
    let console = &operator.console;
    let mut tx = console.db.begin().await?;
    let known = plan::plans(&mut tx).await?;
    if !known.iter().any(|plan| plan.code == input.plan) {
        return Err(Problem::invalid_body("there is no such plan"));
    }
    let shop = shop::update(
        &mut tx,
        operator.id,
        id,
        &input.name,
        &input.plan,
        input.state,
        console.grace_days,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(shop))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewDomain {
    host: String,
}

/// Gives a shop a host. The first answer says which TXT record proves that the shop
/// owns it. Send the request again when the record is there.
#[utoipa::path(post, path = "/console/tenants/{id}/domains", tag = "console",
    request_body = NewDomain,
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "`verified` says whether the shop answers there now", body = Claim),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("operator" = [])))]
pub async fn add_domain(
    operator: Operator,
    path: Result<Path<Uuid>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Claim>, Problem> {
    let id = ids(path)?;
    let input: NewDomain = parse(&read(body)?)?;
    let console = &operator.console;
    let mut tx = console.db.begin().await?;
    let mut claim = shop::claim(&mut tx, operator.id, id, &input.host, console.names()).await?;
    tx.commit().await?;
    // The DNS may be slow, so no transaction is open meanwhile.
    if !claim.verified && shop::is_proved(&claim, &console.dns).await {
        let mut tx = console.db.begin().await?;
        shop::attach(&mut tx, operator.id, id, &claim).await?;
        tx.commit().await?;
        claim.verified = true;
    }
    Ok(Json(claim))
}

#[utoipa::path(delete, path = "/console/tenants/{id}/domains/{host}", tag = "console",
    params(("id" = Uuid, Path), ("host" = String, Path)),
    responses(
        (status = 204, description = "The shop no longer answers there"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("operator" = [])))]
pub async fn remove_domain(
    operator: Operator,
    path: Result<Path<(Uuid, String)>, PathRejection>,
) -> Result<StatusCode, Problem> {
    operator.require_fresh()?;
    let (id, host) = ids(path)?;
    let mut tx = operator.console.db.begin().await?;
    shop::detach(&mut tx, operator.id, id, &host).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The plans, the cheapest first. Lynerrum charges nobody: `monthly` is for show.
#[utoipa::path(get, path = "/console/plans", tag = "console",
    responses(
        (status = 200, description = "Plans", body = Vec<Plan>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("operator" = [])))]
pub async fn plans(operator: Operator) -> Result<Json<Vec<Plan>>, Problem> {
    let mut tx = operator.console.db.begin().await?;
    Ok(Json(plan::plans(&mut tx).await?))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanInput {
    /// May be left out. If it is there, it must be the code in the path.
    code: Option<String>,
    name: String,
    monthly: Money,
    limits: Limits,
    #[serde(default)]
    modules: Vec<String>,
}

/// Makes or replaces a plan. Limits hold at once for every shop on it. A shop that has
/// more already keeps it, and can add nothing.
#[utoipa::path(put, path = "/console/plans/{code}", tag = "console",
    request_body = PlanInput,
    params(("code" = String, Path)),
    responses(
        (status = 200, description = "The plan", body = Plan),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("operator" = [])))]
pub async fn put_plan(
    operator: Operator,
    path: Result<Path<String>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Plan>, Problem> {
    operator.require_fresh()?;
    let code = ids(path)?;
    let input: PlanInput = parse(&read(body)?)?;
    if input.code.is_some_and(|given| given != code) {
        return Err(Problem::invalid_body("`code` differs from the path"));
    }
    let plan = Plan {
        code,
        name: input.name,
        monthly: input.monthly,
        limits: input.limits,
        modules: input.modules,
    };
    let mut tx = operator.console.db.begin().await?;
    plan::save_plan(&mut tx, operator.id, &plan).await?;
    tx.commit().await?;
    Ok(Json(plan))
}

/// How the installation does: counts, and never what an error was about.
#[utoipa::path(get, path = "/console/health", tag = "console",
    responses(
        (status = 200, description = "Health", body = Health),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("operator" = [])))]
pub async fn health(operator: Operator) -> Result<Json<Health>, Problem> {
    let mut tx = operator.console.db.begin().await?;
    Ok(Json(health::health(&mut tx).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrailSearch {
    tenant_id: Option<Uuid>,
    after: Option<i64>,
    limit: Option<u32>,
}

/// What operators did, the newest first. Nobody can change or delete a line.
#[utoipa::path(get, path = "/console/trail", tag = "console",
    params(("tenant_id" = Option<Uuid>, Query), ("after" = Option<String>, Query),
           ("limit" = Option<u32>, Query)),
    responses(
        (status = 200, description = "Lines", body = Page<Line>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("operator" = [])))]
pub async fn trail(
    operator: Operator,
    search: Result<Query<TrailSearch>, QueryRejection>,
) -> Result<Json<Page<Line>>, Problem> {
    let search = query(search)?;
    let limit = limit(search.limit)?;
    let mut tx = operator.console.db.begin().await?;
    let mut items = trail::lines(&mut tx, search.tenant_id, search.after, limit + 1).await?;
    let more = items.len() as i64 > limit;
    items.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    let next = items
        .last()
        .filter(|_| more)
        .map(|last| last.id.to_string());
    Ok(Json(Page { items, next }))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SignUp {
    shop_name: String,
    slug: String,
    email: String,
}

#[derive(Serialize, ToSchema)]
pub struct SignedUp {
    /// Where the shop will answer.
    host: String,
}

fn open_for_all(console: &Console) -> Option<&str> {
    console.shop_domain.as_deref().filter(|_| console.sign_up)
}

/// Opens a shop on the plan `trial` and mails its owner an invitation. The operator
/// must have switched this on; otherwise the path does not exist.
#[utoipa::path(post, path = "/console/signup", tag = "console",
    request_body = SignUp,
    responses(
        (status = 202, description = "The invitation is on its way", body = SignedUp),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn sign_up(
    State(state): State<AppState>,
    AtConsole(console): AtConsole,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let domain = open_for_all(&console).ok_or_else(Problem::not_found)?;
    let input: SignUp = parse(&read(body)?)?;
    let email = Email::parse(&input.email)?;
    state
        .limits
        .check(limits::ACCOUNT_CODE, ("sign-up", email.as_str()))?;
    // From everywhere together, so that a crowd cannot fill the installation.
    state.limits.check(limits::SIGN_UPS, ())?;
    let host = format!("{}.{domain}", input.slug);
    let new = NewShop {
        slug: &input.slug,
        name: &input.shop_name,
        plan: "trial",
    };
    let mut tx = console.db.begin().await?;
    let scope = shop::make(&mut tx, None, new, console.names()).await?;
    tx.commit().await?;
    invite_owner(&state, &scope, &email, &host, Some(&input.shop_name)).await?;
    let mut tx = console.db.begin().await?;
    tx.hand_over(&scope).await?;
    tx.commit().await?;
    Ok((StatusCode::ACCEPTED, Json(SignedUp { host })).into_response())
}
