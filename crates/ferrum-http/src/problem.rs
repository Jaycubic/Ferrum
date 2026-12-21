// SPDX-License-Identifier: AGPL-3.0-only

use std::any::Any;

use axum::body::Body;
use axum::http::header::{CONTENT_TYPE, RETRY_AFTER, WWW_AUTHENTICATE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use ferrum_db::DbError;
use ferrum_stock::{MAX_LINES, StockError};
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
    detail: String,
    /// The product that ran out, when `code` is `out_of_stock`.
    #[serde(skip_serializing_if = "Option::is_none")]
    variant_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    location_id: Option<Uuid>,
    /// Quote this when asking for help.
    #[schema(required)]
    request_id: Option<Uuid>,
}

impl Problem {
    fn new(status: StatusCode, code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            title: status.canonical_reason().unwrap_or("Error"),
            status: status.as_u16(),
            code,
            detail: detail.into(),
            variant_id: None,
            location_id: None,
            request_id: None,
        }
    }

    pub fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Send a valid key in the header `Authorization: Bearer <key>`.",
        )
    }

    pub fn forbidden(permission: &str) -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            format!("This key does not have the permission `{permission}`."),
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
            "The body may have at most 64 KB.",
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
            "A service that Ferrum needs does not answer.",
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
            "Something went wrong in Ferrum. The log has more under this request id.",
        )
    }

    /// Adds the request id, and gives a problem to errors that have none, such as
    /// a timeout.
    pub fn finish(mut response: Response, id: Uuid) -> Response {
        let status = response.status();
        let problem = match response.extensions_mut().remove::<Self>() {
            Some(problem) => problem,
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
        response.extensions_mut().insert(self);
        response
    }
}

impl From<DbError> for Problem {
    fn from(error: DbError) -> Self {
        match error {
            DbError::Busy => {
                tracing::warn!("gave up waiting for the database");
                Self::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "busy",
                    "Too many requests want the same data. Nothing was changed. \
                     Repeat the request in a moment, with the same `Idempotency-Key`.",
                )
            }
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
