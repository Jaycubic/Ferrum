// SPDX-License-Identifier: AGPL-3.0-only
//! Signing in with Google, for customers and for staff, and the shop's setting for it.
//!
//! The rules are in [`lynerrum_identity::google`]. No route here needs an
//! `Idempotency-Key`: the answers set a cookie, and the setting is replaced as a whole.

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{FromRequestParts, State};
use axum::http::header::{ORIGIN, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use lynerrum_db::{TenantScope, TenantTx, directory};
use lynerrum_identity::google::{self, Audience, Claim, Flow, GoogleError, Received, Shopper};
use lynerrum_identity::{IdentityError, Token, customer};
use lynerrum_journal::{Data, Kind, append};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{CustomerToken, Me, StaffSession, StaffToken, customer_cookies, describe, describe_me};
use crate::auth::{Auth, SETTINGS_READ, SETTINGS_WRITE};
use crate::body::{parse, read};
use crate::cookie;
use crate::limit;
use crate::links;
use crate::problem::Problem;
use crate::shop::{Shop, base_url};
use crate::state::AppState;

/// The pages that Google returns to.
const STORE_PAGE: &str = "/sign-in/google";
const DESK_PAGE: &str = "/desk/sign-in/google";

impl From<GoogleError> for Problem {
    fn from(error: GoogleError) -> Self {
        match error {
            GoogleError::Off => Self::not_found(),
            GoogleError::Refused(reason) => {
                tracing::info!(reason, "a sign-in with Google was refused");
                Self::google_sign_in()
            }
            GoogleError::Unavailable(reason) => {
                tracing::warn!(reason, "Google did not answer");
                Self::google_unavailable()
            }
            GoogleError::Identity(error) => error.into(),
        }
    }
}

/// Ways to sign in besides the usual one.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct SignInOptions {
    pub google: bool,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct GoogleStart {
    /// A path on this website, such as `/account`.
    #[schema(max_length = 500)]
    return_to: String,
}

#[derive(Serialize, ToSchema)]
pub struct GoogleAddress {
    /// Send the browser there.
    url: String,
}

/// The cookies of sign-ins that are under way, as a handler's argument.
pub struct Browser {
    shopper: Option<Token>,
    staff: Option<Token>,
}

impl FromRequestParts<AppState> for Browser {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self {
            shopper: cookie::GOOGLE_SHOPPER.token(parts, state),
            staff: cookie::GOOGLE_STAFF.token(parts, state),
        })
    }
}

fn no_address() -> Problem {
    Problem::conflict(
        "no_address",
        "This shop has no web address yet, so there is nowhere to sign in.",
    )
}

/// Where Google returns customers to. A shop behind another website names the address
/// itself. Only somebody who is on the shop's own pages comes back to those.
///
/// `Origin` only chooses between two addresses that are both the shop's.
fn shop_return(own: &str, other: Option<String>, headers: &HeaderMap) -> String {
    let origin = headers.get(ORIGIN).and_then(|value| value.to_str().ok());
    match other {
        Some(other) if origin != Some(own) => other,
        _ => format!("{own}{STORE_PAGE}"),
    }
}

async fn own_address(
    tx: &mut TenantTx,
    state: &AppState,
    headers: &HeaderMap,
) -> Result<String, Problem> {
    let hosts = directory::own_shop(tx).await?.hosts;
    base_url(headers, &hosts, state.settings.secure_cookies).ok_or_else(no_address)
}

/// Asks Google who it is, unless it has said so already. No transaction is open meanwhile.
async fn identify(
    state: &AppState,
    scope: &TenantScope,
    audience: Audience,
    browser: Option<&Token>,
    (given_state, code): (&str, &str),
) -> Result<(Flow, Claim), Problem> {
    let mut tx = state.db.tenant_tx(scope, "google.receive").await?;
    let received = google::receive(&mut tx, &state.vault, audience, browser, given_state, code);
    let received = received.await;
    tx.commit().await?;
    let (flow, received) = received?;
    let claim = match received {
        Received::Known(claim) => claim,
        Received::Ask(exchange) => state.settings.google.claim(&exchange, code).await?,
    };
    Ok((flow, claim))
}

// ------------------------------------------------------------------- customers

/// Starts a sign-in with Google. 404 when the shop does not offer it.
#[utoipa::path(post, path = "/shop/session/google/start", tag = "customer",
    request_body = GoogleStart,
    responses(
        (status = 200, description = "Where to go. The cookie that comes along is needed to return", body = GoogleAddress),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn start(
    State(state): State<AppState>,
    shop: Shop,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let input: GoogleStart = parse(&read(body)?)?;
    let mut tx = state.db.tenant_tx(&shop.scope, "google.start").await?;
    let own = own_address(&mut tx, &state, &headers).await?;
    let setting = google::setting(&mut tx).await?.ok_or(GoogleError::Off)?;
    let back = shop_return(&own, setting.shop_redirect_uri, &headers);
    let audience = Audience::Shopper;
    let begun = google::begin(&mut tx, &state.vault, audience, back, &input.return_to).await?;
    tx.commit().await?;
    let cookie = cookie::GOOGLE_SHOPPER.set(&state, &begun.browser)?;
    Ok((
        [(SET_COOKIE, cookie)],
        Json(GoogleAddress { url: begun.url }),
    )
        .into_response())
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct GoogleSignIn {
    /// Both come from the address that Google returned to.
    code: String,
    state: String,
    /// The six digits mailed to the address, after 409 `code_required`.
    email_code: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct GoogleCustomer {
    customer: Me,
    return_to: String,
}

/// Signs a customer in with what Google returned, and makes the account the first time.
///
/// Google knows whose an address is only for gmail.com and Google Workspace. The first
/// sign-in with any other address gets 409 `code_required`, and a code is mailed to it. Send
/// the same request again with it in `email_code`. The same request without it mails
/// another code.
#[utoipa::path(post, path = "/shop/session/google", tag = "customer",
    request_body = GoogleSignIn,
    responses(
        (status = 200, description = "Signed in", body = GoogleCustomer),
        (status = "4XX", description = "401 `google_sign_in`: begin again. 409 `code_required`, 401 `wrong_code`", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "503 `google_unavailable`: begin again later", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn sign_in(
    State(state): State<AppState>,
    shop: Shop,
    browser: Browser,
    CustomerToken(old): CustomerToken,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let input: GoogleSignIn = parse(&read(body)?)?;
    let given = (input.state.as_str(), input.code.as_str());
    let browser = browser.shopper.as_ref();
    let (flow, claim) = identify(&state, &shop.scope, Audience::Shopper, browser, given).await?;
    let mut tx = state.db.tenant_tx(&shop.scope, "google.sign_in").await?;
    let code = input.email_code.as_deref();
    let done = google::shopper(&mut tx, &state.vault, &flow, &claim, code, old.as_ref()).await?;
    let (id, token) = match done {
        Shopper::Done(id, token) => (id, token),
        Shopper::WrongCode => {
            google::wait(&mut tx, &state.vault, &flow, &claim).await?;
            tx.commit().await?;
            return Err(Problem::wrong_code());
        }
        Shopper::CodeRequired => {
            google::wait(&mut tx, &state.vault, &flow, &claim).await?;
            tx.commit().await?;
            mail_code(&state, &shop.scope, &claim).await?;
            return Err(Problem::conflict(
                "code_required",
                "A code is on its way to the address of this Google account. Send the same \
                 request again with it in `email_code`.",
            ));
        }
    };
    let customer = customer::get(&mut tx, &state.vault, id).await?;
    let customer = describe_me(&mut tx, customer).await?;
    tx.commit().await?;
    let return_to = flow.return_to;
    let mut response = customer_cookies(
        &state,
        Some((&cookie::CUSTOMER, &token)),
        Json(GoogleCustomer {
            customer,
            return_to,
        }),
    )?;
    let used = cookie::GOOGLE_SHOPPER.clear(&state)?;
    response.headers_mut().append(SET_COOKIE, used);
    Ok(response)
}

async fn mail_code(state: &AppState, scope: &TenantScope, claim: &Claim) -> Result<(), Problem> {
    let email = claim.address()?;
    state
        .limits
        .check(limit::ACCOUNT_CODE, (scope.tenant(), email.as_str()))?;
    let mut tx = state.db.tenant_tx(scope, "customer.code").await?;
    let name = links::shop_name(&mut tx).await?;
    customer::send_code(&mut tx, &state.vault, &email, &name).await?;
    tx.commit().await?;
    Ok(())
}

// ----------------------------------------------------------------------- staff

/// Ways for staff to sign in at this shop, besides the password.
#[utoipa::path(get, path = "/v1/session/options", tag = "staff",
    responses(
        (status = 200, description = "What the shop offers", body = SignInOptions),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn options(
    State(state): State<AppState>,
    shop: Shop,
) -> Result<Json<SignInOptions>, Problem> {
    let mut tx = state.db.tenant_tx(&shop.scope, "google.options").await?;
    let google = google::enabled(&mut tx).await?;
    Ok(Json(SignInOptions { google }))
}

/// Starts a sign-in of staff with Google. 404 when the shop does not offer it.
#[utoipa::path(post, path = "/v1/session/google/start", tag = "staff",
    request_body = GoogleStart,
    responses(
        (status = 200, description = "Where to go. The cookie that comes along is needed to return", body = GoogleAddress),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn staff_start(
    State(state): State<AppState>,
    shop: Shop,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let input: GoogleStart = parse(&read(body)?)?;
    let mut tx = state.db.tenant_tx(&shop.scope, "google.start").await?;
    let back = own_address(&mut tx, &state, &headers).await? + DESK_PAGE;
    let audience = Audience::Staff;
    let begun = google::begin(&mut tx, &state.vault, audience, back, &input.return_to).await?;
    tx.commit().await?;
    let cookie = cookie::GOOGLE_STAFF.set(&state, &begun.browser)?;
    Ok((
        [(SET_COOKIE, cookie)],
        Json(GoogleAddress { url: begun.url }),
    )
        .into_response())
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct GoogleStaffSignIn {
    /// Both come from the address that Google returned to.
    code: String,
    state: String,
    /// From the authenticator, or a recovery code, after 401 `code_required`.
    two_factor_code: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct GoogleStaff {
    session: StaffSession,
    return_to: String,
}

/// Signs a member of staff in with what Google returned. Only somebody who works here
/// already, is active and has chosen a password can use it.
///
/// Whoever has an authenticator gets 401 `code_required`, and sends the same request again
/// with a code in `two_factor_code`. The session is not fresh: refunds, exports and changes
/// to staff and keys still ask for the password.
#[utoipa::path(post, path = "/v1/session/google", tag = "staff",
    request_body = GoogleStaffSignIn,
    responses(
        (status = 200, description = "Signed in", body = GoogleStaff),
        (status = "4XX", description = "401 `google_sign_in`: begin again. 401 `google_not_accepted`: use the password. 401 `code_required` or `wrong_code`", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "503 `google_unavailable`: begin again later", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn staff_sign_in(
    State(state): State<AppState>,
    shop: Shop,
    browser: Browser,
    StaffToken(old): StaffToken,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let input: GoogleStaffSignIn = parse(&read(body)?)?;
    let given = (input.state.as_str(), input.code.as_str());
    let browser = browser.staff.as_ref();
    let (flow, claim) = identify(&state, &shop.scope, Audience::Staff, browser, given).await?;
    // The same count as for the password, so that Google gives no more guesses at the
    // authenticator.
    state.limits.check(
        limit::ACCOUNT_SIGN_IN,
        (shop.scope.tenant(), claim.address()?.as_str()),
    )?;
    let mut tx = state
        .db
        .tenant_tx(&shop.scope, "google.staff_sign_in")
        .await?;
    let code = input.two_factor_code.as_deref();
    let done = google::staff(&mut tx, &state.vault, &flow, &claim, code, old.as_ref()).await;
    let token = match done {
        Ok(token) => token,
        Err(GoogleError::Identity(
            error @ (IdentityError::CodeRequired | IdentityError::WrongCode),
        )) => {
            google::wait(&mut tx, &state.vault, &flow, &claim).await?;
            tx.commit().await?;
            return Err(match error {
                IdentityError::CodeRequired => Problem::code_required(
                    "Send the same request again with the code from your authenticator in \
                     `two_factor_code`.",
                ),
                _ => Problem::wrong_code(),
            });
        }
        Err(GoogleError::Identity(IdentityError::WrongSignIn)) => {
            return Err(Problem::google_not_accepted());
        }
        Err(error) => return Err(error.into()),
    };
    let session = describe(&mut tx, &state, &token).await?;
    tx.commit().await?;
    let return_to = flow.return_to;
    let mut response = (StatusCode::OK, Json(GoogleStaff { session, return_to })).into_response();
    let headers = response.headers_mut();
    headers.append(SET_COOKIE, cookie::STAFF.set(&state, &token)?);
    headers.append(SET_COOKIE, cookie::GOOGLE_STAFF.clear(&state)?);
    Ok(response)
}

// -------------------------------------------------------------------- settings

/// The shop's own client at Google. The secret goes in and never comes out.
#[derive(Serialize, ToSchema)]
pub struct GoogleSetting {
    enabled: bool,
    #[schema(required)]
    client_id: Option<String>,
    secret_set: bool,
    /// Register this address at Google: customers come back to it.
    shop_redirect_uri: String,
    /// Whether staff typed it, because another website stands in front of the shop.
    shop_redirect_uri_set: bool,
    /// Register this one too: staff come back to it.
    desk_redirect_uri: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct GoogleSettingInput {
    enabled: bool,
    #[schema(max_length = 200)]
    client_id: String,
    /// Leave it out to keep the one that is stored.
    #[schema(min_length = 8, max_length = 256)]
    client_secret: Option<String>,
    /// Only for a shop behind another website: the full address there.
    #[schema(max_length = 500)]
    shop_redirect_uri: Option<String>,
}

fn described(own: &str, setting: Option<google::Setting>) -> GoogleSetting {
    let (enabled, client_id, other) = match setting {
        Some(setting) => (
            setting.enabled,
            Some(setting.client_id),
            setting.shop_redirect_uri,
        ),
        None => (false, None, None),
    };
    GoogleSetting {
        enabled,
        secret_set: client_id.is_some(),
        client_id,
        shop_redirect_uri_set: other.is_some(),
        shop_redirect_uri: other.unwrap_or_else(|| format!("{own}{STORE_PAGE}")),
        desk_redirect_uri: format!("{own}{DESK_PAGE}"),
    }
}

/// The setting for signing in with Google, and the addresses to register there.
#[utoipa::path(get, path = "/v1/settings/google-sign-in", tag = "settings",
    responses(
        (status = 200, description = "The setting", body = GoogleSetting),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:read"]), ("staff" = ["settings:read"])))]
pub async fn get_setting(
    State(state): State<AppState>,
    auth: Auth,
    headers: HeaderMap,
) -> Result<Json<GoogleSetting>, Problem> {
    let scope = auth.require(SETTINGS_READ)?;
    let mut tx = state.db.tenant_tx(scope, "settings.google").await?;
    let own = own_address(&mut tx, &state, &headers).await?;
    let setting = google::setting(&mut tx).await?;
    Ok(Json(described(&own, setting)))
}

/// Replaces the setting. Staff must have signed in just now.
#[utoipa::path(put, path = "/v1/settings/google-sign-in", tag = "settings",
    request_body = GoogleSettingInput,
    responses(
        (status = 200, description = "Changed", body = GoogleSetting),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:write"]), ("staff" = ["settings:write"])))]
pub async fn put_setting(
    State(state): State<AppState>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<GoogleSetting>, Problem> {
    let scope = auth.require_fresh(SETTINGS_WRITE)?;
    let input: GoogleSettingInput = parse(&read(body)?)?;
    let mut tx = state.db.tenant_tx(scope, "settings.google").await?;
    let own = own_address(&mut tx, &state, &headers).await?;
    let own_page = format!("{own}{STORE_PAGE}");
    let new = google::NewSetting {
        enabled: input.enabled,
        client_id: input.client_id,
        client_secret: input.client_secret.filter(|secret| !secret.is_empty()),
        // A form may send back the address that it was shown.
        shop_redirect_uri: input
            .shop_redirect_uri
            .filter(|address| !address.is_empty() && *address != own_page),
    };
    let setting = google::save(&mut tx, &state.vault, &new).await?;
    let data = Data::new()
        .actor(&auth.actor())
        .word("setting", "google_sign_in")
        .flag("enabled", new.enabled)
        .flag("new_keys", new.client_secret.is_some());
    append(&mut tx, Kind::SettingsChanged, scope.tenant().0, data)
        .await
        .map_err(|error| Problem::internal(&error))?;
    tx.commit().await?;
    Ok(Json(described(&own, Some(setting))))
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    #[test]
    fn customers_return_to_the_website_they_came_from() {
        const OWN: &str = "https://a.test";
        const OTHER: &str = "https://www.example.test/shop/google";
        let from = |origin: &'static str| {
            HeaderMap::from_iter([(ORIGIN, HeaderValue::from_static(origin))])
        };
        let back = |other: Option<&str>, headers| shop_return(OWN, other.map(Into::into), &headers);
        assert_eq!(
            back(None, from("https://evil.test")),
            "https://a.test/sign-in/google"
        );
        assert_eq!(
            back(Some(OTHER), from(OWN)),
            "https://a.test/sign-in/google"
        );
        for origin in ["https://www.example.test", "https://evil.test", "null"] {
            assert_eq!(back(Some(OTHER), from(origin)), OTHER);
        }
        assert_eq!(back(Some(OTHER), HeaderMap::new()), OTHER);
    }
}
