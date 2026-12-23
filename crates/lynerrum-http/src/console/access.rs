// SPDX-License-Identifier: AGPL-3.0-only
//! How operators sign in. Always with a password and a code from an authenticator.

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection};
use axum::extract::{FromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, SET_COOKIE};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use lynerrum_identity::staff::HashedPassword;
use lynerrum_identity::{Email, NewPassword, Token};
use lynerrum_tenancy::operator::{self, OperatorId};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{AtConsole, Operator};
use crate::body::{ids, parse, read};
use crate::cookie;
use crate::limit;
use crate::problem::Problem;
use crate::state::AppState;

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = OperatorSignIn)]
pub struct SignIn {
    email: String,
    password: String,
    /// Six digits from the authenticator. Each code works once.
    code: String,
}

#[derive(Serialize, ToSchema)]
pub struct OperatorSession {
    #[schema(value_type = uuid::Uuid)]
    id: OperatorId,
    email: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct OperatorPassword {
    password: String,
}

/// Put `secret` into an authenticator, or show `uri` as a QR code.
#[derive(Serialize, ToSchema)]
pub struct OperatorTotp {
    secret: String,
    uri: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct OperatorCode {
    code: String,
}

fn with_cookie(
    state: &AppState,
    token: Option<&Token>,
    body: impl IntoResponse,
) -> Result<Response, Problem> {
    let cookie = match token {
        Some(token) => cookie::OPERATOR.set(state, token)?,
        None => cookie::OPERATOR.clear(state)?,
    };
    let mut response = body.into_response();
    response.headers_mut().insert(SET_COOKIE, cookie);
    Ok(response)
}

/// Signs an operator in and sets the session cookie. The session ends after 30
/// minutes without a request, and after 4 hours in any case.
#[utoipa::path(post, path = "/console/session", tag = "console",
    request_body = SignIn,
    responses(
        (status = 200, description = "Signed in", body = OperatorSession),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn sign_in(
    State(state): State<AppState>,
    AtConsole(console): AtConsole,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let input: SignIn = parse(&read(body)?)?;
    let email = Email::parse(&input.email).map_err(|_| Problem::wrong_sign_in())?;
    state
        .limits
        .check(limit::ACCOUNT_SIGN_IN, ("operator", email.as_str()))?;
    let mut tx = console.db.begin().await?;
    let login = operator::login(&mut tx, &state.vault, &email).await?;
    // Checking takes a tenth of a second, so it must not hold a connection.
    drop(tx);
    let checked = login.check(input.password).await?;
    let mut tx = console.db.begin().await?;
    let token = operator::finish_login(&mut tx, &state.vault, &checked, &input.code).await?;
    let session = operator::session(&mut tx, &state.vault, &token).await?;
    let id = session.ok_or_else(Problem::operator_sign_in)?.operator;
    tx.commit().await?;
    let email = email.as_str().to_owned();
    with_cookie(&state, Some(&token), Json(OperatorSession { id, email }))
}

/// Who is signed in.
#[utoipa::path(get, path = "/console/session", tag = "console",
    responses(
        (status = 200, description = "The session", body = OperatorSession),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("operator" = [])))]
pub async fn who_am_i(
    State(state): State<AppState>,
    operator: Operator,
) -> Result<Json<OperatorSession>, Problem> {
    let mut tx = operator.console.db.begin().await?;
    let email = operator::email(&mut tx, &state.vault, operator.id).await?;
    Ok(Json(OperatorSession {
        id: operator.id,
        email,
    }))
}

/// The session cookie as a handler's argument. It may be missing or have ended.
pub struct OperatorToken(Option<Token>);

impl FromRequestParts<AppState> for OperatorToken {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self(cookie::OPERATOR.token(parts, state)))
    }
}

/// Ends the session. It is no error if there is none.
#[utoipa::path(delete, path = "/console/session", tag = "console",
    responses(
        (status = 204, description = "Signed out"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("operator" = [])))]
pub async fn sign_out(
    State(state): State<AppState>,
    AtConsole(console): AtConsole,
    OperatorToken(token): OperatorToken,
) -> Result<Response, Problem> {
    if let Some(token) = token {
        let mut tx = console.db.begin().await?;
        operator::end_session(&mut tx, &state.vault, &token).await?;
        tx.commit().await?;
    }
    with_cookie(&state, None, StatusCode::NO_CONTENT)
}

fn token(state: &AppState, path: Result<Path<String>, PathRejection>) -> Result<Token, Problem> {
    let token = Token::parse(&ids(path)?).ok_or_else(Problem::not_found)?;
    state
        .limits
        .check(limit::ACCOUNT_SIGN_IN, ("operator invite", token.as_str()))?;
    Ok(token)
}

/// Accepts an invitation from `lynerrum operator create`: takes the password and gives
/// the secret for an authenticator. The account opens with the first right code.
#[utoipa::path(post, path = "/console/invites/{token}", tag = "console",
    request_body = OperatorPassword,
    params(("token" = String, Path)),
    responses(
        (status = 200, description = "Put this into an authenticator", body = OperatorTotp),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn accept(
    State(state): State<AppState>,
    AtConsole(console): AtConsole,
    path: Result<Path<String>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let token = token(&state, path)?;
    let input: OperatorPassword = parse(&read(body)?)?;
    let mut tx = console.db.begin().await?;
    let email = operator::invited(&mut tx, &state.vault, &token).await?;
    drop(tx);
    let password = HashedPassword::new(NewPassword::new(input.password, &email)?).await?;
    let mut tx = console.db.begin().await?;
    let totp = operator::accept(&mut tx, &state.vault, &token, &password).await?;
    tx.commit().await?;
    let body = Json(OperatorTotp {
        secret: totp.secret,
        uri: totp.uri,
    });
    Ok(([(CACHE_CONTROL, "no-store")], body).into_response())
}

/// Shows that the authenticator works. This uses the invitation up and signs in.
#[utoipa::path(post, path = "/console/invites/{token}/confirm", tag = "console",
    request_body = OperatorCode,
    params(("token" = String, Path)),
    responses(
        (status = 204, description = "Signed in"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn confirm(
    State(state): State<AppState>,
    AtConsole(console): AtConsole,
    path: Result<Path<String>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let token = token(&state, path)?;
    let input: OperatorCode = parse(&read(body)?)?;
    let mut tx = console.db.begin().await?;
    let session = operator::confirm(&mut tx, &state.vault, &token, &input.code).await?;
    tx.commit().await?;
    with_cookie(&state, Some(&session), StatusCode::NO_CONTENT)
}
