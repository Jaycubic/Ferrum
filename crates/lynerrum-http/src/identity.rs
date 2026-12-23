// SPDX-License-Identifier: AGPL-3.0-only
//! Staff, customers, sessions and API keys.
//!
//! Routes that take a password, a code or an invitation need no `Idempotency-Key`:
//! their answer sets a cookie, and a stored copy of it would be a second key.

pub(crate) mod google;

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::header::SET_COOKIE;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use lynerrum_db::{TenantScope, TenantTx, directory};
use lynerrum_identity::staff::{self, HashedPassword, Login};
use lynerrum_identity::{
    Address, CustomerId, Email, IdentityError, NewPassword, Phone, StaffId, Token, customer, host,
    name, queue_mail,
};
use lynerrum_kernel::Money;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::OffsetDateTime;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::auth::{
    Auth, CUSTOMERS_READ, CUSTOMERS_WRITE, PERMISSIONS, SETTINGS_READ, SETTINGS_WRITE, STAFF_MANAGE,
};
use crate::body::{Page, idempotency_key, ids, limit, once_private, parse, query, read};
use crate::cookie::{self, SessionCookie};
use crate::limit as limits;
use crate::links::{self, Organisation};
use crate::problem::Problem;
use crate::shop::{Customer, Shop, base_url};
use crate::state::AppState;

#[derive(OpenApi)]
#[openapi(paths(
    sign_in,
    who_am_i,
    sign_out,
    refresh,
    change_password,
    begin_two_factor,
    confirm_two_factor,
    list_staff,
    add_staff,
    change_staff,
    invite_again,
    accept_invite,
    list_keys,
    add_key,
    revoke_key,
    send_code,
    customer_sign_in,
    host_sign_in,
    get_host_setting,
    put_host_setting,
    google::start,
    google::sign_in,
    google::options,
    google::staff_start,
    google::staff_sign_in,
    google::get_setting,
    google::put_setting,
    customer_sign_out,
    me,
    change_me,
    my_addresses,
    put_address,
    delete_address,
    export_me,
    erase_me,
    list_customers,
    get_customer,
    erase_customer,
))]
pub struct Api;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/session", post(sign_in).get(who_am_i).delete(sign_out))
        .route("/v1/session/options", get(google::options))
        .route("/v1/session/google/start", post(google::staff_start))
        .route("/v1/session/google", post(google::staff_sign_in))
        .route("/v1/session/fresh", post(refresh))
        .route("/v1/session/password", post(change_password))
        .route("/v1/session/two-factor", post(begin_two_factor))
        .route("/v1/session/two-factor/confirm", post(confirm_two_factor))
        .route("/v1/staff", get(list_staff).post(add_staff))
        .route("/v1/staff/{id}", put(change_staff))
        .route("/v1/staff/{id}/invite", post(invite_again))
        .route("/v1/invites/{token}", post(accept_invite))
        .route("/v1/api-keys", get(list_keys).post(add_key))
        .route("/v1/api-keys/{id}", delete(revoke_key))
        .route("/v1/customers", get(list_customers))
        .route(
            "/v1/customers/{id}",
            get(get_customer).delete(erase_customer),
        )
        .route("/shop/session/code", post(send_code))
        .route(
            "/shop/session",
            post(customer_sign_in).delete(customer_sign_out),
        )
        .route("/shop/session/host", post(host_sign_in))
        .route(
            "/v1/settings/host-sign-in",
            get(get_host_setting).put(put_host_setting),
        )
        .route("/shop/session/google/start", post(google::start))
        .route("/shop/session/google", post(google::sign_in))
        .route(
            "/v1/settings/google-sign-in",
            get(google::get_setting).put(google::put_setting),
        )
        .route("/shop/me", get(me).put(change_me).delete(erase_me))
        .route("/shop/me/addresses", get(my_addresses))
        .route(
            "/shop/me/addresses/{id}",
            put(put_address).delete(delete_address),
        )
        .route("/shop/me/export", get(export_me))
}

impl From<IdentityError> for Problem {
    fn from(error: IdentityError) -> Self {
        match error {
            IdentityError::Invalid(rule) => Self::invalid_body(rule),
            IdentityError::WeakPassword(advice) => Self::refused("weak_password", advice),
            IdentityError::WrongSignIn => Self::wrong_sign_in(),
            IdentityError::CodeRequired => Self::code_required(
                "The password is right. Send the code from your authenticator in `code` too.",
            ),
            // Only somebody who gave the right password gets here.
            IdentityError::WrongCode => Self::wrong_code(),
            IdentityError::Unknown => Self::not_found(),
            IdentityError::EmailTaken => {
                Self::conflict("email_taken", "This person already works here.")
            }
            IdentityError::LastManager => Self::conflict(
                "last_manager",
                "Nobody else could manage staff any more. Give somebody else that permission first.",
            ),
            IdentityError::Beyond(permission) => Self::forbidden(&permission),
            IdentityError::TooManyAddresses => {
                Self::conflict("too_many_addresses", "Delete an address first.")
            }
            IdentityError::Overloaded => Self::busy(),
            IdentityError::Hash | IdentityError::Vault(_) => Self::internal(&error),
            IdentityError::Db(error) => error.into(),
        }
    }
}

/// Answers `body` and hands the browser a new session, or takes the old one away.
fn with_cookie(
    state: &AppState,
    cookie: &SessionCookie,
    token: Option<&Token>,
    body: impl IntoResponse,
) -> Result<Response, Problem> {
    let value = match token {
        Some(token) => cookie.set(state, token)?,
        None => cookie.clear(state)?,
    };
    let mut response = body.into_response();
    response.headers_mut().insert(SET_COOKIE, value);
    Ok(response)
}

/// Sets one of the customer's two cookies and takes the other away, or both.
fn customer_cookies(
    state: &AppState,
    session: Option<(&SessionCookie, &Token)>,
    body: impl IntoResponse,
) -> Result<Response, Problem> {
    let mut response = body.into_response();
    for cookie in [&cookie::CUSTOMER, &cookie::HOST_CUSTOMER] {
        let value = match session {
            Some((set, token)) if set.secure == cookie.secure => cookie.set(state, token)?,
            _ => cookie.clear(state)?,
        };
        response.headers_mut().append(SET_COOKIE, value);
    }
    Ok(response)
}

/// The session cookie as a handler's argument.
pub struct StaffToken(Option<Token>);
pub struct CustomerToken(Option<Token>);

impl axum::extract::FromRequestParts<AppState> for StaffToken {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self(cookie::STAFF.token(parts, state)))
    }
}

impl axum::extract::FromRequestParts<AppState> for CustomerToken {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self(cookie::customer(parts, state)))
    }
}

// --------------------------------------------------------------- staff sessions

/// A member of staff.
#[derive(Serialize, ToSchema)]
pub struct Staff {
    id: Uuid,
    email: String,
    name: String,
    permissions: Vec<String>,
    two_factor: bool,
    active: bool,
    #[serde(serialize_with = "time::serde::rfc3339::option::serialize")]
    #[schema(value_type = Option<String>, format = DateTime, required)]
    last_seen_at: Option<OffsetDateTime>,
}

impl From<staff::Staff> for Staff {
    fn from(staff: staff::Staff) -> Self {
        Self {
            id: staff.id.0,
            email: staff.email,
            name: staff.name,
            permissions: staff.permissions,
            two_factor: staff.two_factor,
            active: staff.active,
            last_seen_at: staff.last_seen_at,
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct ShopName {
    name: String,
}

#[derive(Serialize, ToSchema)]
pub struct StaffSession {
    staff: Staff,
    shop: ShopName,
    /// Until then refunds, exports and changes to staff and keys are allowed.
    #[serde(serialize_with = "time::serde::rfc3339::option::serialize")]
    #[schema(value_type = Option<String>, format = DateTime, required)]
    fresh_until: Option<OffsetDateTime>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SignIn {
    email: String,
    password: String,
    /// From the authenticator, or a recovery code.
    code: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Password {
    password: String,
    code: Option<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PasswordChange {
    password: String,
    code: Option<String>,
    #[schema(min_length = 12)]
    new_password: String,
}

#[derive(Serialize, ToSchema)]
pub struct NewTwoFactor {
    /// To type into an authenticator that cannot scan.
    secret: String,
    /// To show as a QR code.
    uri: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Code {
    code: String,
}

#[derive(Serialize, ToSchema)]
pub struct RecoveryCodes {
    /// Each signs in once instead of the authenticator. They cannot be shown again.
    recovery_codes: Vec<String>,
}

async fn describe(
    tx: &mut TenantTx,
    state: &AppState,
    token: &Token,
) -> Result<StaffSession, Problem> {
    let session = staff::session(tx, &state.vault, token).await?;
    let session = session.ok_or_else(Problem::unauthorized)?;
    Ok(StaffSession {
        staff: staff::get(tx, &state.vault, session.staff).await?.into(),
        shop: ShopName {
            name: links::shop_name(tx).await?,
        },
        fresh_until: session.fresh.then_some(session.fresh_until),
    })
}

/// Signs a member of staff in and sets the session cookie.
#[utoipa::path(post, path = "/v1/session", tag = "staff",
    request_body = SignIn,
    responses(
        (status = 200, description = "Signed in", body = StaffSession),
        (status = "4XX", description = "`wrong_credentials`, or `code_required` or `wrong_code` when the password is right", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn sign_in(
    State(state): State<AppState>,
    shop: Shop,
    StaffToken(old): StaffToken,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let input: SignIn = parse(&read(body)?)?;
    let email = Email::parse(&input.email).map_err(|_| Problem::wrong_sign_in())?;
    state.limits.check(
        limits::ACCOUNT_SIGN_IN,
        (shop.scope.tenant(), email.as_str()),
    )?;
    let mut tx = state.db.tenant_tx(&shop.scope, "staff.login").await?;
    let login = staff::login(&mut tx, &state.vault, &email).await?;
    // Checking takes a tenth of a second, so it must not hold a connection.
    drop(tx);
    let checked = login.check(input.password).await?;
    let mut tx = state.db.tenant_tx(&shop.scope, "staff.sign_in").await?;
    let token = staff::open_session(
        &mut tx,
        &state.vault,
        &checked,
        input.code.as_deref(),
        old.as_ref(),
    )
    .await?;
    let session = describe(&mut tx, &state, &token).await?;
    tx.commit().await?;
    with_cookie(&state, &cookie::STAFF, Some(&token), Json(session))
}

/// Who is signed in, and what they may do.
#[utoipa::path(get, path = "/v1/session", tag = "staff",
    responses(
        (status = 200, description = "The session", body = StaffSession),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("staff" = [])))]
pub async fn who_am_i(
    State(state): State<AppState>,
    shop: Shop,
    StaffToken(token): StaffToken,
) -> Result<Json<StaffSession>, Problem> {
    let token = token.ok_or_else(Problem::unauthorized)?;
    let mut tx = state.db.tenant_tx(&shop.scope, "staff.who_am_i").await?;
    let session = describe(&mut tx, &state, &token).await?;
    tx.commit().await?;
    Ok(Json(session))
}

/// Ends the session. It is no error if there is none.
#[utoipa::path(delete, path = "/v1/session", tag = "staff",
    responses(
        (status = 204, description = "Signed out"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("staff" = [])))]
pub async fn sign_out(
    State(state): State<AppState>,
    shop: Shop,
    StaffToken(token): StaffToken,
) -> Result<Response, Problem> {
    if let Some(token) = token {
        let mut tx = state.db.tenant_tx(&shop.scope, "staff.sign_out").await?;
        staff::close_session(&mut tx, &state.vault, &token).await?;
        tx.commit().await?;
    }
    with_cookie(&state, &cookie::STAFF, None, StatusCode::NO_CONTENT)
}

/// Checks the password of somebody who is signed in, with the same limit as signing
/// in, because a stolen session must not become a way to guess it.
async fn check_again(
    state: &AppState,
    scope: &TenantScope,
    id: StaffId,
    password: String,
) -> Result<staff::Checked, Problem> {
    state
        .limits
        .check(limits::ACCOUNT_SIGN_IN, (scope.tenant(), id))?;
    let mut tx = state.db.tenant_tx(scope, "staff.login_again").await?;
    let login: Login = staff::login_again(&mut tx, &state.vault, id).await?;
    drop(tx);
    Ok(login.check(password).await?)
}

/// The member of staff behind a session. A key has no password to show.
fn signed_in(auth: &Auth, token: Option<Token>) -> Result<(StaffId, Token), Problem> {
    auth.staff().zip(token).ok_or_else(Problem::unauthorized)
}

/// Allows refunds, exports and changes to staff and keys for 10 minutes.
#[utoipa::path(post, path = "/v1/session/fresh", tag = "staff",
    request_body = Password,
    responses(
        (status = 200, description = "The session", body = StaffSession),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("staff" = [])))]
pub async fn refresh(
    State(state): State<AppState>,
    auth: Auth,
    StaffToken(token): StaffToken,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<StaffSession>, Problem> {
    let (id, token) = signed_in(&auth, token)?;
    let input: Password = parse(&read(body)?)?;
    let checked = check_again(&state, auth.scope(), id, input.password).await?;
    let mut tx = state.db.tenant_tx(auth.scope(), "staff.refresh").await?;
    staff::refresh(
        &mut tx,
        &state.vault,
        &checked,
        input.code.as_deref(),
        &token,
    )
    .await?;
    let session = describe(&mut tx, &state, &token).await?;
    tx.commit().await?;
    Ok(Json(session))
}

/// Sets a new password and signs out everywhere else.
#[utoipa::path(post, path = "/v1/session/password", tag = "staff",
    request_body = PasswordChange,
    responses(
        (status = 200, description = "The new session", body = StaffSession),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("staff" = [])))]
pub async fn change_password(
    State(state): State<AppState>,
    auth: Auth,
    StaffToken(token): StaffToken,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let (id, _) = signed_in(&auth, token)?;
    let input: PasswordChange = parse(&read(body)?)?;
    let checked = check_again(&state, auth.scope(), id, input.password).await?;
    let mut tx = state.db.tenant_tx(auth.scope(), "staff.get").await?;
    let person = staff::get(&mut tx, &state.vault, id).await?;
    drop(tx);
    let new = NewPassword::new(input.new_password, &Email::parse(&person.email)?)?;
    let new = HashedPassword::new(new).await?;
    let mut tx = state.db.tenant_tx(auth.scope(), "staff.password").await?;
    let token =
        staff::change_password(&mut tx, &state.vault, &checked, input.code.as_deref(), new).await?;
    let session = describe(&mut tx, &state, &token).await?;
    tx.commit().await?;
    with_cookie(&state, &cookie::STAFF, Some(&token), Json(session))
}

/// Makes a secret for an authenticator. It counts once a code from it is confirmed.
#[utoipa::path(post, path = "/v1/session/two-factor", tag = "staff",
    request_body = Password,
    responses(
        (status = 200, description = "The secret, shown only now", body = NewTwoFactor),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("staff" = [])))]
pub async fn begin_two_factor(
    State(state): State<AppState>,
    auth: Auth,
    StaffToken(token): StaffToken,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<NewTwoFactor>, Problem> {
    let (id, _) = signed_in(&auth, token)?;
    let input: Password = parse(&read(body)?)?;
    let checked = check_again(&state, auth.scope(), id, input.password).await?;
    let mut tx = state.db.tenant_tx(auth.scope(), "staff.two_factor").await?;
    let shop = links::shop_name(&mut tx).await?;
    let new = staff::begin_totp(
        &mut tx,
        &state.vault,
        &checked,
        input.code.as_deref(),
        &shop,
    )
    .await?;
    tx.commit().await?;
    Ok(Json(NewTwoFactor {
        secret: new.secret,
        uri: new.uri,
    }))
}

/// Turns the authenticator on, and signs out everywhere else.
#[utoipa::path(post, path = "/v1/session/two-factor/confirm", tag = "staff",
    request_body = Code,
    responses(
        (status = 200, description = "Codes for the day the authenticator is lost", body = RecoveryCodes),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("staff" = [])))]
pub async fn confirm_two_factor(
    State(state): State<AppState>,
    auth: Auth,
    StaffToken(token): StaffToken,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<RecoveryCodes>, Problem> {
    let (id, token) = signed_in(&auth, token)?;
    let input: Code = parse(&read(body)?)?;
    state
        .limits
        .check(limits::ACCOUNT_SIGN_IN, (auth.scope().tenant(), id))?;
    let mut tx = state
        .db
        .tenant_tx(auth.scope(), "staff.two_factor_confirm")
        .await?;
    let recovery_codes =
        staff::confirm_totp(&mut tx, &state.vault, id, &input.code, &token).await?;
    tx.commit().await?;
    Ok(Json(RecoveryCodes { recovery_codes }))
}

// ----------------------------------------------------------------------- staff

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewStaff {
    email: String,
    #[schema(min_length = 1, max_length = 100)]
    name: String,
    permissions: Vec<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct StaffChange {
    #[schema(min_length = 1, max_length = 100)]
    name: String,
    permissions: Vec<String>,
    active: bool,
}

#[derive(Serialize, ToSchema)]
pub struct Invited {
    staff: Staff,
    /// Also sent by mail. It works once, for three days.
    invite_url: String,
}

/// Each permission once, and only ones that exist.
fn known(mut permissions: Vec<String>) -> Result<Vec<String>, Problem> {
    if let Some(unknown) = permissions
        .iter()
        .find(|p| !PERMISSIONS.contains(&p.as_str()))
    {
        // Shortened, because it is the caller's text.
        let unknown: String = unknown.chars().take(40).collect();
        return Err(Problem::invalid_body(format!(
            "`{unknown}` is not a permission"
        )));
    }
    permissions.sort_unstable();
    permissions.dedup();
    Ok(permissions)
}

/// Everybody who works in this shop.
#[utoipa::path(get, path = "/v1/staff", tag = "staff",
    responses(
        (status = 200, description = "All staff, also those switched off", body = [Staff]),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["staff:manage"]), ("staff" = ["staff:manage"])))]
pub async fn list_staff(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<Vec<Staff>>, Problem> {
    let scope = auth.require(STAFF_MANAGE)?;
    let mut tx = state.db.tenant_tx(scope, "staff.list").await?;
    let all = staff::list(&mut tx, &state.vault).await?;
    Ok(Json(all.into_iter().map(Staff::from).collect()))
}

/// Mails the link to its owner, and returns it for whoever asked.
async fn hand_over(
    tx: &mut TenantTx,
    state: &AppState,
    headers: &HeaderMap,
    (staff, token): (staff::Staff, Token),
) -> Result<Invited, Problem> {
    let hosts = directory::own_shop(tx).await?.hosts;
    let base = base_url(headers, &hosts, state.settings.secure_cookies).ok_or_else(|| {
        Problem::conflict(
            "no_address",
            "This shop has no web address yet, so there is nowhere to sign in.",
        )
    })?;
    let shop = links::shop_name(tx).await?;
    let invite_url = staff::invite_url(&base, &token);
    let text = format!(
        "You can now work in {shop}. Open this link and choose a password:\n\n{invite_url}\n\n\
         It works once, for {} days.\n",
        staff::INVITE_DAYS
    );
    let subject = format!("Your access to {shop}");
    queue_mail(tx, &state.vault, &staff.email, &subject, &text).await?;
    Ok(Invited {
        staff: staff.into(),
        invite_url,
    })
}

/// Adds a member of staff. You can give only permissions that you have.
#[utoipa::path(post, path = "/v1/staff", tag = "staff",
    request_body = NewStaff,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "Invited", body = Invited),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["staff:manage"]), ("staff" = ["staff:manage"])))]
pub async fn add_staff(
    State(state): State<AppState>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "staff.add";
    let scope = auth.require_fresh(STAFF_MANAGE)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: NewStaff = parse(&body)?;
    let email = Email::parse(&input.email)?;
    let name = name(&input.name)?;
    let permissions = known(input.permissions)?;
    let tx = state.db.tenant_tx(scope, OP).await?;
    let (vault, actor) = (&state.vault, auth.actor());
    let created = StatusCode::CREATED;
    once_private(tx, vault, OP, &key, &actor, &body, created, async |tx| {
        let mine = auth.permissions();
        crate::console::room(tx, lynerrum_tenancy::limits::Resource::Staff, 1).await?;
        let new = staff::invite(tx, vault, mine, &email, &name, &permissions).await?;
        hand_over(tx, &state, &headers, new).await
    })
    .await
}

/// Changes a member of staff. New permissions end their sessions.
#[utoipa::path(put, path = "/v1/staff/{id}", tag = "staff",
    request_body = StaffChange,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "Changed", body = Staff),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["staff:manage"]), ("staff" = ["staff:manage"])))]
pub async fn change_staff(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "staff.change";
    let scope = auth.require_fresh(STAFF_MANAGE)?;
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: StaffChange = parse(&body)?;
    let name = name(&input.name)?;
    let permissions = known(input.permissions)?;
    let tx = state.db.tenant_tx(scope, OP).await?;
    let (vault, actor) = (&state.vault, format!("{} {id}", auth.actor()));
    let ok = StatusCode::OK;
    once_private(tx, vault, OP, &key, &actor, &body, ok, async |tx| {
        let mine = auth.permissions();
        let id = StaffId(id);
        let changed = staff::update(tx, vault, mine, id, &name, &permissions, input.active);
        Ok(Staff::from(changed.await?))
    })
    .await
}

/// Makes a new link for somebody who lost the first one or forgot the password.
#[utoipa::path(post, path = "/v1/staff/{id}/invite", tag = "staff",
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "Invited again", body = Invited),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["staff:manage"]), ("staff" = ["staff:manage"])))]
pub async fn invite_again(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
) -> Result<Response, Problem> {
    const OP: &str = "staff.invite_again";
    let scope = auth.require_fresh(STAFF_MANAGE)?;
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let tx = state.db.tenant_tx(scope, OP).await?;
    let (vault, actor) = (&state.vault, format!("{} {id}", auth.actor()));
    let created = StatusCode::CREATED;
    once_private(tx, vault, OP, &key, &actor, &[], created, async |tx| {
        let new = staff::invite_again(tx, vault, auth.permissions(), StaffId(id)).await?;
        hand_over(tx, &state, &headers, new).await
    })
    .await
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ChosenPassword {
    #[schema(min_length = 12)]
    password: String,
}

/// Uses an invitation: sets the password and signs in. Whoever already has an
/// authenticator gets 401 `code_required`; the password is set, and they sign in.
#[utoipa::path(post, path = "/v1/invites/{token}", tag = "staff",
    request_body = ChosenPassword,
    params(("token" = String, Path)),
    responses(
        (status = 200, description = "Signed in", body = StaffSession),
        (status = "4XX", description = "Refused. 404 once the link is used or too old", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn accept_invite(
    State(state): State<AppState>,
    shop: Shop,
    path: Result<Path<String>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let token = Token::parse(&ids(path)?).ok_or_else(Problem::not_found)?;
    let input: ChosenPassword = parse(&read(body)?)?;
    let mut tx = state.db.tenant_tx(&shop.scope, "staff.invited").await?;
    let email = staff::invited(&mut tx, &state.vault, &token).await?;
    drop(tx);
    let password = HashedPassword::new(NewPassword::new(input.password, &email)?).await?;
    let mut tx = state.db.tenant_tx(&shop.scope, "staff.accept").await?;
    let (_, session) = staff::accept(&mut tx, &state.vault, &token, password).await?;
    let Some(session) = session else {
        tx.commit().await?;
        return Err(Problem::code_required(
            "Your password is set. Now sign in with it and a code from your authenticator.",
        ));
    };
    let described = describe(&mut tx, &state, &session).await?;
    tx.commit().await?;
    with_cookie(&state, &cookie::STAFF, Some(&session), Json(described))
}

// -------------------------------------------------------------------- API keys

#[derive(Serialize, ToSchema)]
pub struct ApiKey {
    id: Uuid,
    label: String,
    permissions: Vec<String>,
    #[serde(serialize_with = "time::serde::rfc3339::serialize")]
    #[schema(value_type = String, format = DateTime)]
    created_at: OffsetDateTime,
    last_four: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewApiKey {
    #[schema(min_length = 1, max_length = 100)]
    label: String,
    #[schema(min_items = 1)]
    permissions: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub struct CreatedKey {
    id: Uuid,
    /// This is the only time it is shown.
    key: String,
}

/// The keys that work now.
#[utoipa::path(get, path = "/v1/api-keys", tag = "keys",
    responses(
        (status = 200, description = "The keys, without their secret part", body = [ApiKey]),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:read"]), ("staff" = ["settings:read"])))]
pub async fn list_keys(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<Vec<ApiKey>>, Problem> {
    let scope = auth.require(SETTINGS_READ)?;
    let mut tx = state.db.tenant_tx(scope, "keys.list").await?;
    let keys = directory::keys(&mut tx).await?;
    Ok(Json(
        keys.into_iter()
            .map(|key| ApiKey {
                id: key.id,
                label: key.label,
                permissions: key.permissions,
                created_at: key.created_at,
                last_four: key.last_four,
            })
            .collect(),
    ))
}

/// Makes a key. You can give it only permissions that you have.
#[utoipa::path(post, path = "/v1/api-keys", tag = "keys",
    request_body = NewApiKey,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The new key", body = CreatedKey),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:write"]), ("staff" = ["settings:write"])))]
pub async fn add_key(
    State(state): State<AppState>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "keys.add";
    // A stolen session could otherwise make a key that needs no fresh sign-in.
    let scope = auth.require_fresh(SETTINGS_WRITE)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: NewApiKey = parse(&body)?;
    let label = name(&input.label)
        .map_err(|_| Problem::invalid_body("`label` must have 1 to 100 characters on one line"))?;
    let permissions = known(input.permissions)?;
    if permissions.is_empty() {
        return Err(Problem::invalid_body("`permissions` is empty"));
    }
    if let Some(missing) = permissions.iter().find(|p| !auth.permissions().contains(p)) {
        return Err(Problem::forbidden(missing));
    }
    let tx = state.db.tenant_tx(scope, OP).await?;
    let (vault, actor) = (&state.vault, auth.actor());
    let created = StatusCode::CREATED;
    once_private(tx, vault, OP, &key, &actor, &body, created, async |tx| {
        let (id, key) = directory::add_key(tx, &label, &permissions).await?;
        Ok(CreatedKey { id, key })
    })
    .await
}

/// Stops a key at once.
#[utoipa::path(delete, path = "/v1/api-keys/{id}", tag = "keys",
    params(("id" = Uuid, Path)),
    responses(
        (status = 204, description = "The key no longer works"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:write"]), ("staff" = ["settings:write"])))]
pub async fn revoke_key(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<StatusCode, Problem> {
    let scope = auth.require(SETTINGS_WRITE)?;
    let id = ids(path)?;
    let mut tx = state.db.tenant_tx(scope, "keys.revoke").await?;
    if !directory::revoke_key(&mut tx, id).await? {
        return Err(Problem::not_found());
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// ----------------------------------------------------------- customer sessions

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CodeRequest {
    email: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CodeSignIn {
    email: String,
    /// The six digits from the mail.
    code: String,
}

/// A customer, as they see themselves.
#[derive(Serialize, ToSchema)]
pub struct Me {
    id: Uuid,
    email: String,
    name: String,
    #[schema(required)]
    phone: Option<String>,
    marketing_consent: bool,
    #[schema(required)]
    organisation: Option<Organisation>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MeChange {
    #[schema(min_length = 1, max_length = 100)]
    name: String,
    phone: Option<String>,
    marketing_consent: bool,
}

#[derive(Serialize, ToSchema)]
pub struct SavedAddress {
    id: Uuid,
    #[serde(flatten)]
    address: Address,
}

async fn describe_me(tx: &mut TenantTx, customer: customer::Customer) -> Result<Me, Problem> {
    let organisation = links::organisations(tx, &[customer.id]).await?.pop();
    Ok(Me {
        id: customer.id.0,
        email: customer.email,
        name: customer.name,
        phone: customer.phone,
        marketing_consent: customer.marketing_consent,
        organisation: organisation.flatten(),
    })
}

/// Mails a sign-in code. The answer is the same for every address, known or not.
#[utoipa::path(post, path = "/shop/session/code", tag = "customer",
    request_body = CodeRequest,
    responses(
        (status = 204, description = "If the address exists, a code is on its way"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn send_code(
    State(state): State<AppState>,
    shop: Shop,
    body: Result<Bytes, BytesRejection>,
) -> Result<StatusCode, Problem> {
    let input: CodeRequest = parse(&read(body)?)?;
    let email = Email::parse(&input.email)?;
    state
        .limits
        .check(limits::ACCOUNT_CODE, (shop.scope.tenant(), email.as_str()))?;
    let mut tx = state.db.tenant_tx(&shop.scope, "customer.code").await?;
    let name = links::shop_name(&mut tx).await?;
    customer::send_code(&mut tx, &state.vault, &email, &name).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Signs a customer in with the code, and makes the account the first time.
#[utoipa::path(post, path = "/shop/session", tag = "customer",
    request_body = CodeSignIn,
    responses(
        (status = 200, description = "Signed in", body = Me),
        (status = "4XX", description = "`wrong_code`, also for one that is used or too old", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn customer_sign_in(
    State(state): State<AppState>,
    shop: Shop,
    CustomerToken(old): CustomerToken,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let input: CodeSignIn = parse(&read(body)?)?;
    let email = Email::parse(&input.email)?;
    let mut tx = state.db.tenant_tx(&shop.scope, "customer.sign_in").await?;
    let signed_in =
        customer::sign_in(&mut tx, &state.vault, &email, &input.code, old.as_ref()).await?;
    let Some((id, token)) = signed_in else {
        // Commits the count of attempts.
        tx.commit().await?;
        return Err(Problem::wrong_code());
    };
    let customer = customer::get(&mut tx, &state.vault, id).await?;
    let me = describe_me(&mut tx, customer).await?;
    tx.commit().await?;
    customer_cookies(&state, Some((&cookie::CUSTOMER, &token)), Json(me))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HostToken {
    /// From `POST /v1/host-sessions`.
    token: String,
    /// The six digits mailed to the address, after 409 `code_required`.
    code: Option<String>,
}

/// Signs in a user of a host application, with the token that its server got. Each
/// token works once.
///
/// If the address already has an account that this user never opened, the answer is
/// 409 `code_required`: ask for a code with `POST /shop/session/code`, and send the
/// same token again with it. This is needed once for each user.
#[utoipa::path(post, path = "/shop/session/host", tag = "customer",
    request_body = HostToken,
    responses(
        (status = 200, description = "Signed in for 12 hours", body = Me),
        (status = "4XX", description = "401 `host_token` for a wrong, old or used token, 409 `code_required`, or 401 `wrong_code`", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn host_sign_in(
    State(state): State<AppState>,
    shop: Shop,
    CustomerToken(old): CustomerToken,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let input: HostToken = parse(&read(body)?)?;
    let keys = state.vault.tenant(shop.scope.tenant());
    let user = lynerrum_storefront::open_host_user(&keys, &input.token, OffsetDateTime::now_utc())
        .ok_or_else(Problem::host_token)?;
    let expires_at = OffsetDateTime::from_unix_timestamp(user.expires)
        .map_err(|error| Problem::internal(&error))?;
    let email = Email::parse(&user.email)?;
    let name = name(&user.name)?;
    let claim = host::HostClaim {
        subject: &user.subject,
        email: &email,
        name: &name,
    };
    let voucher = host::Voucher {
        token: &input.token,
        expires_at,
    };
    let code = input.code.as_deref();
    let mut tx = state
        .db
        .tenant_tx(&shop.scope, "customer.host_sign_in")
        .await?;
    let done = host::sign_in(&mut tx, &state.vault, &claim, &voucher, code, old.as_ref()).await?;
    let (id, token) = match done {
        host::HostSignIn::Done(id, token) => (id, token),
        host::HostSignIn::Used => return Err(Problem::host_token()),
        host::HostSignIn::CodeRequired => {
            return Err(Problem::conflict(
                "code_required",
                "This address has an account here. Mail it a code with \
                 `POST /shop/session/code`, and send that with the same token.",
            ));
        }
        host::HostSignIn::WrongCode => {
            tx.commit().await?;
            return Err(Problem::wrong_code());
        }
    };
    let customer = customer::get(&mut tx, &state.vault, id).await?;
    let me = describe_me(&mut tx, customer).await?;
    tx.commit().await?;
    customer_cookies(&state, Some((&cookie::HOST_CUSTOMER, &token)), Json(me))
}

/// How far the shop trusts the application that signs its users in.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HostSetting {
    /// Whether an address that the host names may open an account that exists, without
    /// a code. Switch it on only if the host checks every address itself: otherwise
    /// its users can take over other people's accounts.
    trust_email: bool,
}

#[utoipa::path(get, path = "/v1/settings/host-sign-in", tag = "embedding",
    responses(
        (status = 200, description = "The setting", body = HostSetting),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:read"]), ("staff" = ["settings:read"])))]
pub async fn get_host_setting(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<HostSetting>, Problem> {
    let scope = auth.require(SETTINGS_READ)?;
    let mut tx = state.db.tenant_tx(scope, "settings.host").await?;
    let trust_email = host::trusts_email(&mut tx).await?;
    Ok(Json(HostSetting { trust_email }))
}

/// Changes the setting. Staff must have signed in just now.
#[utoipa::path(put, path = "/v1/settings/host-sign-in", tag = "embedding",
    request_body = HostSetting,
    responses(
        (status = 200, description = "Changed", body = HostSetting),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:write"]), ("staff" = ["settings:write"])))]
pub async fn put_host_setting(
    State(state): State<AppState>,
    auth: Auth,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<HostSetting>, Problem> {
    let scope = auth.require_fresh(SETTINGS_WRITE)?;
    let input: HostSetting = parse(&read(body)?)?;
    let mut tx = state.db.tenant_tx(scope, "settings.host").await?;
    host::set_trusts_email(&mut tx, input.trust_email).await?;
    tx.commit().await?;
    Ok(Json(input))
}

/// Ends the session. It is no error if there is none.
#[utoipa::path(delete, path = "/shop/session", tag = "customer",
    responses(
        (status = 204, description = "Signed out"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn customer_sign_out(
    State(state): State<AppState>,
    shop: Shop,
    CustomerToken(token): CustomerToken,
) -> Result<Response, Problem> {
    if let Some(token) = token {
        let mut tx = state.db.tenant_tx(&shop.scope, "customer.sign_out").await?;
        customer::close_session(&mut tx, &state.vault, &token).await?;
        tx.commit().await?;
    }
    customer_cookies(&state, None, StatusCode::NO_CONTENT)
}

// ------------------------------------------------------------ customer's pages

/// The signed-in customer.
#[utoipa::path(get, path = "/shop/me", tag = "customer",
    responses(
        (status = 200, description = "The customer", body = Me),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn me(State(state): State<AppState>, who: Customer) -> Result<Json<Me>, Problem> {
    let mut tx = state.db.tenant_tx(&who.scope, "customer.me").await?;
    let customer = customer::get(&mut tx, &state.vault, who.id).await?;
    Ok(Json(describe_me(&mut tx, customer).await?))
}

/// Changes the customer's details, and records what they agreed to.
#[utoipa::path(put, path = "/shop/me", tag = "customer",
    request_body = MeChange,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "Changed", body = Me),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn change_me(
    State(state): State<AppState>,
    who: Customer,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "customer.change";
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: MeChange = parse(&body)?;
    let name = name(&input.name)?;
    let phone = input
        .phone
        .as_deref()
        .map(str::trim)
        .filter(|phone| !phone.is_empty())
        .map(Phone::parse)
        .transpose()?;
    let tx = state.db.tenant_tx(&who.scope, OP).await?;
    let (vault, actor) = (&state.vault, who.actor());
    let ok = StatusCode::OK;
    once_private(tx, vault, OP, &key, &actor, &body, ok, async |tx| {
        let agreed = input.marketing_consent;
        let changed = customer::update(tx, vault, who.id, &name, phone.as_ref(), agreed).await?;
        describe_me(tx, changed).await
    })
    .await
}

/// The customer's saved addresses.
#[utoipa::path(get, path = "/shop/me/addresses", tag = "customer",
    responses(
        (status = 200, description = "The addresses", body = [SavedAddress]),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn my_addresses(
    State(state): State<AppState>,
    who: Customer,
) -> Result<Json<Vec<SavedAddress>>, Problem> {
    let mut tx = state.db.tenant_tx(&who.scope, "customer.addresses").await?;
    let all = customer::addresses(&mut tx, &state.vault, who.id).await?;
    Ok(Json(
        all.into_iter()
            .map(|(id, address)| SavedAddress { id, address })
            .collect(),
    ))
}

/// Saves an address under an id that the caller makes up.
#[utoipa::path(put, path = "/shop/me/addresses/{id}", tag = "customer",
    request_body = Address,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "Saved", body = SavedAddress),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn put_address(
    State(state): State<AppState>,
    who: Customer,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "customer.address";
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let address = parse::<Address>(&body)?.checked()?;
    let tx = state.db.tenant_tx(&who.scope, OP).await?;
    let (vault, actor) = (&state.vault, format!("{} {id}", who.actor()));
    let ok = StatusCode::OK;
    once_private(tx, vault, OP, &key, &actor, &body, ok, async |tx| {
        customer::put_address(tx, vault, who.id, id, &address).await?;
        Ok(SavedAddress {
            id,
            address: address.clone(),
        })
    })
    .await
}

/// Deletes a saved address.
#[utoipa::path(delete, path = "/shop/me/addresses/{id}", tag = "customer",
    params(("id" = Uuid, Path)),
    responses(
        (status = 204, description = "Deleted"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn delete_address(
    State(state): State<AppState>,
    who: Customer,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<StatusCode, Problem> {
    let id = ids(path)?;
    let mut tx = state.db.tenant_tx(&who.scope, "customer.address").await?;
    customer::delete_address(&mut tx, who.id, id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Everything held about the customer.
#[utoipa::path(get, path = "/shop/me/export", tag = "customer",
    responses(
        (status = 200, description = "One object, with a part for each kind of data"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn export_me(
    State(state): State<AppState>,
    who: Customer,
) -> Result<Json<Value>, Problem> {
    let mut tx = state.db.tenant_tx(&who.scope, "customer.export").await?;
    let mut all = match customer::export(&mut tx, &state.vault, who.id).await? {
        Value::Object(all) => all,
        _ => Map::new(),
    };
    links::export(&mut tx, &state.vault, who.id, &mut all).await?;
    Ok(Json(Value::Object(all)))
}

async fn erase(state: &AppState, scope: &TenantScope, id: CustomerId) -> Result<(), Problem> {
    let mut tx = state.db.tenant_tx(scope, "customer.erase").await?;
    links::erase(&mut tx, &state.vault, id).await?;
    customer::erase(&mut tx, &state.vault, id).await?;
    tx.commit().await?;
    tracing::info!("a customer was erased");
    Ok(())
}

/// Forgets the customer. Orders stay for as long as tax law asks, without contact
/// details.
#[utoipa::path(delete, path = "/shop/me", tag = "customer",
    responses(
        (status = 204, description = "Forgotten, and signed out"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("customer" = [])))]
pub async fn erase_me(State(state): State<AppState>, who: Customer) -> Result<Response, Problem> {
    erase(&state, &who.scope, who.id).await?;
    customer_cookies(&state, None, StatusCode::NO_CONTENT)
}

// --------------------------------------------------------- customers, for staff

/// A customer, as staff see them.
#[derive(Serialize, ToSchema)]
#[schema(as = Customer)]
pub struct CustomerRow {
    id: Uuid,
    email: String,
    name: String,
    #[schema(required)]
    phone: Option<String>,
    #[serde(serialize_with = "time::serde::rfc3339::serialize")]
    #[schema(value_type = String, format = DateTime)]
    created_at: OffsetDateTime,
    orders: i64,
    spent: Money,
    #[schema(required)]
    organisation_id: Option<Uuid>,
    marketing_consent: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomerSearch {
    q: Option<String>,
    after: Option<Uuid>,
    limit: Option<u32>,
}

async fn rows(
    tx: &mut TenantTx,
    customers: Vec<customer::Customer>,
) -> Result<Vec<CustomerRow>, Problem> {
    let ids: Vec<CustomerId> = customers.iter().map(|customer| customer.id).collect();
    let bought = links::bought(tx, &ids).await?;
    let organisations = links::organisations(tx, &ids).await?;
    Ok(customers
        .into_iter()
        .zip(bought)
        .zip(organisations)
        .map(|((customer, bought), organisation)| CustomerRow {
            id: customer.id.0,
            email: customer.email,
            name: customer.name,
            phone: customer.phone,
            created_at: customer.created_at,
            orders: bought.orders,
            spent: bought.spent,
            organisation_id: organisation.map(|organisation| organisation.id),
            marketing_consent: customer.marketing_consent,
        })
        .collect())
}

/// Customers, the newest first. `q` is a whole email address or telephone number:
/// both are encrypted, so a part of one cannot be searched.
#[utoipa::path(get, path = "/v1/customers", tag = "customers",
    params(("q" = Option<String>, Query), ("after" = Option<Uuid>, Query), ("limit" = Option<u32>, Query, minimum = 1, maximum = 100)),
    responses(
        (status = 200, description = "One page", body = Page<CustomerRow>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["customers:read"]), ("staff" = ["customers:read"])))]
pub async fn list_customers(
    State(state): State<AppState>,
    auth: Auth,
    search: Result<Query<CustomerSearch>, QueryRejection>,
) -> Result<Json<Page<CustomerRow>>, Problem> {
    let scope = auth.require(CUSTOMERS_READ)?;
    let search = query(search)?;
    let limit = limit(search.limit)?;
    let mut tx = state.db.tenant_tx(scope, "customers.list").await?;
    let (q, after) = (search.q.as_deref(), search.after);
    let found = customer::list(&mut tx, &state.vault, q, after, limit).await?;
    let full = i64::try_from(found.len()).is_ok_and(|count| count == limit);
    let next = found
        .last()
        .filter(|_| full)
        .map(|last| last.id.0.to_string());
    let items = rows(&mut tx, found).await?;
    Ok(Json(Page { items, next }))
}

/// One customer.
#[utoipa::path(get, path = "/v1/customers/{id}", tag = "customers",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "The customer", body = CustomerRow),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["customers:read"]), ("staff" = ["customers:read"])))]
pub async fn get_customer(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<CustomerRow>, Problem> {
    let scope = auth.require(CUSTOMERS_READ)?;
    let id = CustomerId(ids(path)?);
    let mut tx = state.db.tenant_tx(scope, "customers.get").await?;
    let found = customer::get(&mut tx, &state.vault, id).await?;
    let row = rows(&mut tx, vec![found]).await?.pop();
    row.map(Json).ok_or_else(Problem::not_found)
}

/// Forgets a customer who asked the shop to do so. Staff need a sign-in of the last
/// ten minutes.
#[utoipa::path(delete, path = "/v1/customers/{id}", tag = "customers",
    params(("id" = Uuid, Path)),
    responses(
        (status = 204, description = "Forgotten"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["customers:write"]), ("staff" = ["customers:write"])))]
pub async fn erase_customer(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<StatusCode, Problem> {
    let scope = auth.require_fresh(CUSTOMERS_WRITE)?;
    erase(&state, scope, CustomerId(ids(path)?)).await?;
    Ok(StatusCode::NO_CONTENT)
}
