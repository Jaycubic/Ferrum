// SPDX-License-Identifier: AGPL-3.0-only
//! Showing parts of a shop inside another site.
//!
//! A browser lets another site read an answer only if the answer names that site.
//! This happens here and nowhere else: for the routes of an embed token, for the
//! one origin the token was made for, and only while the shop still lists it.

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{FromRequestParts as _, Request, State};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_CREDENTIALS, ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS,
    ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_EXPOSE_HEADERS, ACCESS_CONTROL_MAX_AGE,
    ACCESS_CONTROL_REQUEST_METHOD, AUTHORIZATION, COOKIE, ORIGIN, SET_COOKIE, VARY,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use lynerrum_db::Db;
use lynerrum_storefront::{CART, CATALOG, EMBED_LIFETIME, EmbedToken, HostUser};
use lynerrum_vault::Vault;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;

use super::changed;
use crate::auth::{Auth, CUSTOMERS_WRITE, SETTINGS_READ, SETTINGS_WRITE};
use crate::body::{idempotency_key, once, parse, read};
use crate::problem::Problem;
use crate::shop::Shop;
use crate::state::AppState;

const HEADER: &str = "x-lynerrum-embed";
/// The cookie of the cart. Over HTTPS its name starts with `__Host-`.
const CART_COOKIE: &str = "lynerrum_cart";

/// The scope a path needs. `None` for everything that no embed token opens.
fn scope(path: &str) -> Option<&'static str> {
    let under = |root: &str| {
        path.strip_prefix(root)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    if under("/shop/cart") {
        Some(CART)
    } else if path == "/shop/info" || path == "/shop/delivery" || under("/shop/products") {
        Some(CATALOG)
    } else {
        None
    }
}

fn is_cart(cookie: &str) -> bool {
    let name = cookie.split('=').next().unwrap_or_default().trim();
    name.strip_prefix("__Host-").unwrap_or(name) == CART_COOKIE
}

/// Leaves only the cart. A page of another site must not learn who is signed in,
/// even when the browser sends that cookie along.
fn only_the_cart(headers: &mut HeaderMap) {
    headers.remove(AUTHORIZATION);
    let kept: Vec<String> = headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .map(str::trim)
        .filter(|cookie| is_cart(cookie))
        .map(str::to_owned)
        .collect();
    headers.remove(COOKIE);
    if let Ok(value) = HeaderValue::from_str(&kept.join("; "))
        && !kept.is_empty()
    {
        headers.insert(COOKIE, value);
    }
}

/// Inside another site a browser keeps a cookie only with these attributes, and
/// then apart for each site.
fn for_another_site(cookie: &str) -> Option<HeaderValue> {
    if !is_cart(cookie) {
        return None;
    }
    let mut parts: Vec<&str> = cookie.split(';').map(str::trim).collect();
    parts.retain(|part| {
        let name = part.split('=').next().unwrap_or_default();
        !["samesite", "secure", "partitioned"]
            .iter()
            .any(|known| name.eq_ignore_ascii_case(known))
    });
    parts.extend(["SameSite=None", "Secure", "Partitioned"]);
    HeaderValue::from_str(&parts.join("; ")).ok()
}

fn allow(headers: &mut HeaderMap, origin: &HeaderValue) {
    headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone());
    headers.insert(
        ACCESS_CONTROL_ALLOW_CREDENTIALS,
        HeaderValue::from_static("true"),
    );
}

/// Answers and checks requests from other sites. Runs before every handler.
pub async fn embedded(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Result<Response, Problem> {
    let Some(needed) = scope(request.uri().path()) else {
        return Ok(next.run(request).await);
    };
    let mut response = answer(&state, needed, request, next)
        .await
        .unwrap_or_else(IntoResponse::into_response);
    response
        .headers_mut()
        .append(VARY, HeaderValue::from_static("origin"));
    Ok(response)
}

async fn answer(
    state: &AppState,
    needed: &'static str,
    request: Request,
    next: Next,
) -> Result<Response, Problem> {
    let origin = request.headers().get(ORIGIN).cloned();
    let token = request.headers().get(HEADER).cloned();
    let asks_first = request.method() == Method::OPTIONS
        && request
            .headers()
            .contains_key(ACCESS_CONTROL_REQUEST_METHOD);
    if token.is_none() && !asks_first {
        return Ok(next.run(request).await);
    }
    let origin = origin.ok_or_else(Problem::embed_token)?;

    let (mut parts, body) = request.into_parts();
    let shop = Shop::from_request_parts(&mut parts, state).await?;
    let listed = {
        let mut tx = state.db.tenant_tx(&shop.scope, "embed.check").await?;
        lynerrum_storefront::origins(&mut tx).await?
    };
    if !listed.iter().any(|one| one.as_bytes() == origin.as_bytes()) {
        return Err(Problem::embed_token());
    }
    let Some(token) = token else {
        return Ok(preflight(needed, &origin));
    };

    let vault = state.vault.tenant(shop.scope.tenant());
    let token = token
        .to_str()
        .ok()
        .and_then(|text| lynerrum_storefront::open_embed(&vault, text, OffsetDateTime::now_utc()))
        .filter(|token| token.origin.as_bytes() == origin.as_bytes())
        .ok_or_else(Problem::embed_token)?;
    let reads = matches!(parts.method, Method::GET | Method::HEAD);
    let may = token.scopes.iter().any(|scope| scope == needed) && (reads || needed == CART);
    let mut response = if may {
        only_the_cart(&mut parts.headers);
        next.run(Request::from_parts(parts, body)).await
    } else {
        Problem::forbidden(needed).into_response()
    };

    let headers = response.headers_mut();
    let cookies: Vec<HeaderValue> = headers
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|value| for_another_site(value.to_str().ok()?))
        .collect();
    headers.remove(SET_COOKIE);
    for cookie in cookies {
        headers.append(SET_COOKIE, cookie);
    }
    allow(headers, &origin);
    headers.insert(
        ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("retry-after, x-request-id"),
    );
    Ok(response)
}

/// The browser asks before it sends a token. The token itself is not here yet, so
/// the shop's list decides.
fn preflight(needed: &str, origin: &HeaderValue) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    let headers = response.headers_mut();
    allow(headers, origin);
    let methods = if needed == CART { "GET, PUT" } else { "GET" };
    headers.insert(
        ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static(methods),
    );
    headers.insert(
        ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("content-type, x-lynerrum-embed"),
    );
    headers.insert(ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("600"));
    response
}

/// Sites that may embed the shop, such as `https://www.example.test`.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Embedding {
    #[schema(max_items = 20)]
    origins: Vec<String>,
}

#[utoipa::path(get, path = "/v1/settings/embedding", tag = "embedding",
    responses(
        (status = 200, description = "The list", body = Embedding),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:read"])))]
pub async fn get_origins(State(db): State<Db>, auth: Auth) -> Result<Json<Embedding>, Problem> {
    let scope = auth.require(SETTINGS_READ)?;
    let mut tx = db.tenant_tx(scope, "settings.embedding").await?;
    let origins = lynerrum_storefront::origins(&mut tx).await?;
    Ok(Json(Embedding { origins }))
}

/// Replaces the list. Tokens for a site that is no longer in it stop working. Staff
/// need a sign-in of the last ten minutes.
#[utoipa::path(put, path = "/v1/settings/embedding", tag = "embedding",
    request_body = Embedding,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The list as stored", body = Embedding),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:write"])))]
pub async fn put_origins(
    State(db): State<Db>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "settings.embedding.put";
    let scope = auth.require_fresh(SETTINGS_WRITE)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let wanted = parse::<Embedding>(&body)?.origins;
    let tx = db.tenant_tx(scope, OP).await?;
    let response = once(tx, OP, &key, &body, async move |tx| {
        let origins = lynerrum_storefront::save_origins(tx, &wanted).await?;
        Ok(Embedding { origins })
    })
    .await?;
    Ok(changed(response))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Catalog,
    Cart,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewEmbedToken {
    /// One of the shop's listed origins.
    origin: String,
    #[schema(min_items = 1, max_items = 2)]
    scopes: Vec<Scope>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Token {
    token: String,
    #[serde(serialize_with = "time::serde::rfc3339::serialize")]
    #[schema(value_type = String, format = DateTime)]
    expires_at: OffsetDateTime,
}

/// Makes a token for 15 minutes. It is signed, not stored.
#[utoipa::path(post, path = "/v1/embed-tokens", tag = "embedding",
    request_body = NewEmbedToken,
    responses(
        (status = 201, description = "The token", body = Token),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:write"])))]
pub async fn new_token(
    State(db): State<Db>,
    State(vault): State<Vault>,
    auth: Auth,
    body: Result<Bytes, BytesRejection>,
) -> Result<(StatusCode, Json<Token>), Problem> {
    let scope = auth.require(SETTINGS_WRITE)?;
    let NewEmbedToken { origin, mut scopes } = parse(&read(body)?)?;
    scopes.sort_unstable();
    scopes.dedup();
    if scopes.is_empty() {
        return Err(Problem::invalid_body("`scopes` is empty"));
    }
    let listed = {
        let mut tx = db.tenant_tx(scope, "embed.token").await?;
        lynerrum_storefront::origins(&mut tx).await?
    };
    if !listed.contains(&origin) {
        return Err(Problem::refused(
            "origin_not_listed",
            "Add this origin to the embedding settings first.",
        ));
    }
    let expires_at = OffsetDateTime::now_utc() + EMBED_LIFETIME;
    let scopes = scopes.into_iter().map(|scope| match scope {
        Scope::Catalog => CATALOG.to_owned(),
        Scope::Cart => CART.to_owned(),
    });
    let token = EmbedToken {
        origin,
        scopes: scopes.collect(),
        expires: expires_at.unix_timestamp(),
    };
    let token = lynerrum_storefront::seal_embed(&vault.tenant(scope.tenant()), &token)?;
    Ok((StatusCode::CREATED, Json(Token { token, expires_at })))
}

/// A user of the host application, as its server knows them.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewHostSession {
    /// The host's own id for this user. It must never change or be used again.
    subject: String,
    email: String,
    name: String,
}

/// Exchanges what the host's server says about its user for a token that signs the
/// user in as a customer, for 10 minutes. The token is sealed, not stored. Only for
/// API keys: a signed-in member of staff gets 403 `key_required`.
#[utoipa::path(post, path = "/v1/host-sessions", tag = "embedding",
    request_body = NewHostSession,
    responses(
        (status = 201, description = "The token", body = Token),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["customers:write"])))]
pub async fn new_host_session(
    State(vault): State<Vault>,
    auth: Auth,
    body: Result<Bytes, BytesRejection>,
) -> Result<(StatusCode, Json<Token>), Problem> {
    let scope = auth.require_key(CUSTOMERS_WRITE)?;
    let new: NewHostSession = parse(&read(body)?)?;
    let now = OffsetDateTime::now_utc();
    // `POST /shop/session/host` finds the customer when the token is used.
    let user = HostUser::new(new.subject, new.email, new.name, now)?;
    let token = lynerrum_storefront::seal_host_user(&vault.tenant(scope.tenant()), &user)?;
    let expires_at =
        OffsetDateTime::from_unix_timestamp(user.expires).map_err(|e| Problem::internal(&e))?;
    Ok((StatusCode::CREATED, Json(Token { token, expires_at })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_opens_only_the_routes_of_its_scopes() {
        for path in [
            "/shop/info",
            "/shop/delivery",
            "/shop/products",
            "/shop/products/a/reviews",
        ] {
            assert_eq!(scope(path), Some(CATALOG), "{path}");
        }
        for path in ["/shop/cart", "/shop/cart/coupon"] {
            assert_eq!(scope(path), Some(CART), "{path}");
        }
        for path in [
            "/shop/me",
            "/shop/checkout",
            "/shop/orders/1",
            "/shop/session",
            "/shop/cartoon",
            "/shop/productsx",
            "/shop/info/x",
            "/v1/products",
            "/trade/me",
            "/",
            "/shop",
        ] {
            assert_eq!(scope(path), None, "{path}");
        }
    }

    #[test]
    fn only_the_cart_cookie_passes_in_either_direction() {
        let mut headers = HeaderMap::new();
        let cookies = "__Host-lynerrum_customer=secret; lynerrum_cart=1; x=lynerrum_cart; \
                       __Host-lynerrum_cart=2";
        headers.insert(COOKIE, HeaderValue::from_static(cookies));
        headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer ly_x"));
        only_the_cart(&mut headers);
        assert_eq!(headers[COOKIE], "lynerrum_cart=1; __Host-lynerrum_cart=2");
        assert!(!headers.contains_key(AUTHORIZATION));

        let set = "__Host-lynerrum_cart=2; Path=/; HttpOnly; Secure; SameSite=Lax";
        assert_eq!(
            for_another_site(set).unwrap(),
            "__Host-lynerrum_cart=2; Path=/; HttpOnly; SameSite=None; Secure; Partitioned"
        );
        assert_eq!(for_another_site("lynerrum_customer=1; Path=/"), None);
    }
}
