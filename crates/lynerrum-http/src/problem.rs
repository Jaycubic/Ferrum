// SPDX-License-Identifier: AGPL-3.0-only
// Some parts wait for the module that uses them.
#![allow(dead_code)]

use std::any::Any;
use std::time::Duration;

use axum::body::Body;
use axum::http::header::{CONTENT_TYPE, RETRY_AFTER, WWW_AUTHENTICATE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use lynerrum_db::DbError;
use lynerrum_kernel::VariantId;
use lynerrum_pricing::Quote;
use lynerrum_stock::{MAX_LINES, StockError};
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

/// An error, as RFC 9457 describes. `code` never changes meaning, so programs can
/// rely on it; `detail` is for people.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Problem {
    title: &'static str,
    status: u16,
    code: &'static str,
    #[schema(value_type = String)]
    detail: Box<str>,
    /// The product that the problem is about, such as one that is out of stock.
    #[serde(skip_serializing_if = "Option::is_none")]
    variant_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    location_id: Option<Uuid>,
    /// With `price_changed`: what the order costs now.
    #[serde(skip_serializing_if = "Option::is_none")]
    quote: Option<Box<Quote>>,
    /// Quote this when asking for help.
    #[schema(required)]
    request_id: Option<Uuid>,
    /// Seconds, for the `Retry-After` header.
    #[serde(skip)]
    retry_after: Option<u32>,
}

/// Marks a response, such as a page that says "not found", whose body must stay.
#[derive(Clone, Copy)]
pub struct Page;

impl Problem {
    fn new(status: StatusCode, code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            title: status.canonical_reason().unwrap_or("Error"),
            status: status.as_u16(),
            code,
            detail: detail.into().into_boxed_str(),
            variant_id: None,
            location_id: None,
            quote: None,
            request_id: None,
            retry_after: None,
        }
    }

    pub fn bad_request(code: &'static str, detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, detail)
    }

    /// The request is understood, but the state of things forbids it.
    pub fn conflict(code: &'static str, detail: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, code, detail)
    }

    /// The request fits its shape, but a rule refuses it.
    pub fn refused(code: &'static str, detail: impl Into<String>) -> Self {
        Self::new(StatusCode::UNPROCESSABLE_ENTITY, code, detail)
    }

    /// Names the product that the problem is about.
    pub fn about(self, variant: VariantId) -> Self {
        Self {
            variant_id: Some(variant.0),
            ..self
        }
    }

    /// The buyer agreed to another total. The new quote is in the answer.
    pub fn price_changed(quote: Quote) -> Self {
        Self {
            quote: Some(Box::new(quote)),
            ..Self::conflict(
                "price_changed",
                "The total has changed. Show the buyer the new one, and then order again.",
            )
        }
    }

    pub fn gateway_unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "gateway_unavailable",
            "The order is placed, but the payment gateway does not answer. Repeat the \
             request with the same `Idempotency-Key` to pay.",
        )
    }

    pub fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Sign in, or send a valid key in the header `Authorization: Bearer <key>`.",
        )
    }

    pub fn forbidden(permission: &str) -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            format!("This needs the permission `{permission}`, which you do not have."),
        )
    }

    /// Signed in, but this person may not do this.
    pub fn not_allowed(code: &'static str, detail: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, code, detail)
    }

    /// Signed in, but too long ago for something this serious.
    pub fn fresh_required() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "fresh_sign_in_required",
            "Show your password again with `POST /v1/session/fresh`, and then repeat this.",
        )
    }

    /// The same for an operator, who has no shorter way than to sign in again.
    pub fn fresh_operator_required() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "fresh_sign_in_required",
            "Sign in again with `POST /console/session`, and then repeat this.",
        )
    }

    pub fn operator_sign_in() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Sign in with `POST /console/session`.",
        )
    }

    pub fn staff_only() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "staff_only",
            "A key cannot do this. A member of staff must sign in.",
        )
    }

    pub fn not_delivered() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "not_delivered",
            "You can review a product once an order of yours with it was delivered.",
        )
    }

    /// `what` is `products`, `staff`, `orders`, `storage` or `api_requests`.
    pub fn plan_limit(what: &str) -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "plan_limit",
            format!("The shop's plan has no room for more: {what}. Ask the operator for another."),
        )
    }

    /// `what` is a module of `lynerrum_tenancy::plan`.
    pub fn not_in_plan(what: &str) -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "not_in_plan",
            format!("The shop's plan does not include this: {what}. Ask the operator for another."),
        )
    }

    pub fn wrong_sign_in() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "wrong_credentials",
            "The email address or the password is not right.",
        )
    }

    pub fn code_required(detail: &str) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "code_required", detail)
    }

    pub fn wrong_code() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "wrong_code",
            "This code is not right, too old, or was used before.",
        )
    }

    pub fn host_token() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "host_token",
            "This token is not for this shop, too old, or was used. Get a new one from the host's server.",
        )
    }

    /// What began at Google cannot be finished: too old, used, or another browser's.
    pub fn google_sign_in() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "google_sign_in",
            "This sign-in with Google has ended or does not belong to this browser. Begin again.",
        )
    }

    /// The same for everybody who may not, so that nobody learns who works here.
    pub fn google_not_accepted() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "google_not_accepted",
            "This Google account cannot sign in here. Use your email address and password.",
        )
    }

    pub fn google_unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "google_unavailable",
            "Google does not answer. Try again in a moment, or sign in another way.",
        )
    }

    pub fn cross_site() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "cross_site",
            "This came from another website, or your browser did not say where it came from.",
        )
    }

    pub fn too_many_requests(wait: Duration) -> Self {
        let seconds = wait.as_millis().div_ceil(1_000).max(1);
        Self {
            retry_after: Some(u32::try_from(seconds).unwrap_or(u32::MAX)),
            ..Self::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_requests",
                format!("Too many requests. Try again in {seconds} seconds."),
            )
        }
    }

    pub fn busy() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "busy",
            "Too many requests want the same data. Nothing was changed. \
             Repeat the request in a moment, with the same `Idempotency-Key`.",
        )
    }

    pub fn embed_token() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "embed_token",
            "The token in `X-Lynerrum-Embed` has ended, or was made for another shop or site. \
             Ask your server for a new one.",
        )
    }

    pub fn not_found() -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "Nothing here. Check the path and the ids in it.",
        )
    }

    pub fn method_not_allowed() -> Self {
        Self::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "This path does not take this method. The `Allow` header lists those it does.",
        )
    }

    pub fn idempotency_key_required() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "idempotency_key_required",
            "Send an `Idempotency-Key` header of 8 to 128 visible ASCII characters. \
             Use a new one for each action, and the same one to repeat it.",
        )
    }

    pub fn idempotency_mismatch() -> Self {
        Self::new(
            StatusCode::CONFLICT,
            "idempotency_mismatch",
            "This `Idempotency-Key` was used for a request with a different body. \
             Use a new key for a new action.",
        )
    }

    pub fn body_too_large() -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "body_too_large",
            "The body is larger than this path takes: 64 KB, or more where the \
             documentation says so.",
        )
    }

    pub fn unreadable_body() -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "unreadable_body",
            "The body did not arrive in full.",
        )
    }

    pub fn invalid_json(error: &serde_json::Error) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "invalid_json",
            format!("The body is not valid JSON: {error}."),
        )
    }

    pub fn invalid_body(reason: impl std::fmt::Display) -> Self {
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_body",
            format!("The body does not fit this request: {reason}."),
        )
    }

    pub fn not_ready() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "not_ready",
            "A service that Lynerrum needs does not answer.",
        )
    }

    fn timeout() -> Self {
        Self::new(
            StatusCode::REQUEST_TIMEOUT,
            "timeout",
            "The request took too long. It is safe to repeat it with the same \
             `Idempotency-Key`.",
        )
    }

    /// `reason` is for the log only.
    pub fn internal(reason: &dyn std::fmt::Display) -> Self {
        tracing::error!(%reason, "internal error");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "Something went wrong in Lynerrum. The log has more under this request id.",
        )
    }

    /// Adds the request id, and gives a problem to errors that have none, such as
    /// a timeout.
    pub fn finish(mut response: Response, id: Uuid) -> Response {
        let status = response.status();
        let problem = match response.extensions_mut().remove::<Self>() {
            Some(problem) => problem,
            None if response.extensions().get::<Page>().is_some() => return response,
            None if status == StatusCode::REQUEST_TIMEOUT => Self::timeout(),
            None if status.is_client_error() || status.is_server_error() => {
                Self::new(status, "error", "The request could not be handled.")
            }
            None => return response,
        };
        let problem = Self {
            request_id: Some(id),
            ..problem
        };
        let Ok(body) = serde_json::to_vec(&problem) else {
            return response;
        };
        let headers = response.headers_mut();
        headers.remove(axum::http::header::CONTENT_LENGTH);
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        *response.body_mut() = Body::from(body);
        response
    }
}

/// The body is written by [`Problem::finish`], which knows the request id.
impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut response = status.into_response();
        let header = match self.code {
            "unauthorized" => Some((WWW_AUTHENTICATE, "Bearer")),
            "busy" => Some((RETRY_AFTER, "1")),
            _ => None,
        };
        if let Some((name, value)) = header {
            response
                .headers_mut()
                .insert(name, HeaderValue::from_static(value));
        }
        if let Some(seconds) = self.retry_after {
            response
                .headers_mut()
                .insert(RETRY_AFTER, HeaderValue::from(seconds));
        }
        response.extensions_mut().insert(self);
        response
    }
}

impl From<DbError> for Problem {
    fn from(error: DbError) -> Self {
        match error {
            DbError::Busy => Self::busy(),
            other => Self::internal(&other),
        }
    }
}

impl From<StockError> for Problem {
    fn from(error: StockError) -> Self {
        match error {
            StockError::OutOfStock { variant, location } => Self {
                variant_id: Some(variant.0),
                location_id: Some(location.0),
                ..Self::new(
                    StatusCode::CONFLICT,
                    "out_of_stock",
                    "There is not enough of this product at this location. Nothing was held.",
                )
            },
            StockError::EmptyCart => Self::invalid_body("`lines` is empty"),
            StockError::TooManyLines => {
                Self::invalid_body(format!("`lines` has more than {MAX_LINES} entries"))
            }
            StockError::UnknownHold => Self::not_found(),
            StockError::HoldExpired | StockError::HoldClosed => Self::new(
                StatusCode::CONFLICT,
                "hold_closed",
                "This hold has already ended or been paid for.",
            ),
            StockError::UnknownLocation => Self::not_found(),
            StockError::NameTaken => {
                Self::conflict("name_taken", "Another location has this name.")
            }
            StockError::BadLocation(reason) => Self::invalid_body(reason),
            StockError::Db(error) => error.into(),
        }
    }
}

pub fn from_panic(reason: Box<dyn Any + Send>) -> Response {
    let reason = reason
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| reason.downcast_ref::<&str>().copied())
        .unwrap_or("unknown");
    Problem::internal(&format_args!("panic: {reason}")).into_response()
}
