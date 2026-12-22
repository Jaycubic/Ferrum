// SPDX-License-Identifier: AGPL-3.0-only
//! What every handler needs to read a request and to answer it once.
// Some parts wait for the module that uses them.
#![allow(dead_code)]

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use lynerrum_db::TenantTx;
use lynerrum_db::idempotency::{self, Begin, IdempotencyKey, Stored};
use lynerrum_vault::Vault;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use utoipa::ToSchema;

use crate::problem::Problem;

pub fn parse<T: DeserializeOwned>(body: &[u8]) -> Result<T, Problem> {
    serde_json::from_slice(body).map_err(|error| {
        if error.is_data() {
            Problem::invalid_body(error)
        } else {
            Problem::invalid_json(&error)
        }
    })
}

pub fn read(body: Result<Bytes, BytesRejection>) -> Result<Bytes, Problem> {
    body.map_err(|rejection| {
        if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
            Problem::body_too_large()
        } else {
            Problem::unreadable_body()
        }
    })
}

/// A path with something other than ids in it names nothing.
pub fn ids<T>(path: Result<Path<T>, PathRejection>) -> Result<T, Problem> {
    path.map(|Path(ids)| ids).map_err(|_| Problem::not_found())
}

pub fn idempotency_key(headers: &HeaderMap) -> Result<IdempotencyKey, Problem> {
    headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .and_then(IdempotencyKey::parse)
        .ok_or_else(Problem::idempotency_key_required)
}

/// Does `work` once for each key. A repeat gets the first answer again. If the
/// work fails, nothing is recorded and the key can be used again.
///
/// The answer is stored as it is. If it names a person or holds a secret, use
/// [`once_private`].
pub async fn once<T: Serialize>(
    tx: TenantTx,
    op: &'static str,
    key: &IdempotencyKey,
    request: &[u8],
    work: impl AsyncFnOnce(&mut TenantTx) -> Result<T, Problem>,
) -> Result<Response, Problem> {
    once_with(tx, op, key, request, StatusCode::CREATED, work, Ok, Ok).await
}

/// Like [`once`], but the stored answer is sealed, and the request is stored as a
/// keyed hash. `actor` is who asks: somebody else who sends the same key does not
/// get the answer.
#[allow(clippy::too_many_arguments)]
pub async fn once_private<T: Serialize>(
    tx: TenantTx,
    vault: &Vault,
    op: &'static str,
    key: &IdempotencyKey,
    actor: &str,
    request: &[u8],
    status: StatusCode,
    work: impl AsyncFnOnce(&mut TenantTx) -> Result<T, Problem>,
) -> Result<Response, Problem> {
    const PURPOSE: &str = "http.answer";
    let vault = vault.tenant(tx.tenant());
    let mut asked = actor.as_bytes().to_vec();
    asked.push(0);
    asked.extend_from_slice(request);
    let asked = vault
        .index(PURPOSE, &asked)
        .map_err(|error| Problem::internal(&error))?;
    let seal = |body: Value| -> Result<Value, Problem> {
        let sealed = vault
            .seal(PURPOSE, body.to_string().as_bytes())
            .map_err(|error| Problem::internal(&error))?;
        Ok(Value::String(STANDARD.encode(sealed)))
    };
    let open = |stored: Value| -> Result<Value, Problem> {
        let sealed = stored.as_str().and_then(|text| STANDARD.decode(text).ok());
        let plain = vault
            .open(PURPOSE, &sealed.unwrap_or_default())
            .map_err(|error| Problem::internal(&error))?;
        serde_json::from_slice(&plain).map_err(|error| Problem::internal(&error))
    };
    once_with(tx, op, key, &asked, status, work, seal, open).await
}

#[allow(clippy::too_many_arguments)]
async fn once_with<T: Serialize>(
    mut tx: TenantTx,
    op: &'static str,
    key: &IdempotencyKey,
    request: &[u8],
    status: StatusCode,
    work: impl AsyncFnOnce(&mut TenantTx) -> Result<T, Problem>,
    store: impl FnOnce(Value) -> Result<Value, Problem>,
    restore: impl FnOnce(Value) -> Result<Value, Problem>,
) -> Result<Response, Problem> {
    let (status, body) = match idempotency::begin(&mut tx, op, key, request).await? {
        Begin::Replay(stored) => {
            let status =
                StatusCode::from_u16(stored.status).map_err(|error| Problem::internal(&error))?;
            (status, restore(stored.body)?)
        }
        Begin::Mismatch => return Err(Problem::idempotency_mismatch()),
        Begin::Fresh => {
            let done = work(&mut tx).await?;
            let body = serde_json::to_value(done).map_err(|error| Problem::internal(&error))?;
            let stored = Stored {
                status: status.as_u16(),
                body: store(body.clone())?,
            };
            idempotency::finish(&mut tx, op, key, &stored).await?;
            tx.commit().await?;
            (status, body)
        }
    };
    Ok((status, Json(body)).into_response())
}

/// One part of a long list. `next` goes into `?after=` to get the part that follows.
#[derive(Debug, Serialize, ToSchema)]
pub struct Page<T> {
    pub items: Vec<T>,
    #[schema(required)]
    pub next: Option<String>,
}

/// The limit of a list: 50 unless the caller asks for 1 to 100.
pub fn limit(asked: Option<u32>) -> Result<i64, Problem> {
    match asked.unwrap_or(50) {
        limit @ 1..=100 => Ok(i64::from(limit)),
        _ => Err(Problem::refused(
            "invalid_query",
            "`limit` must be from 1 to 100.",
        )),
    }
}

pub fn query<T>(query: Result<Query<T>, QueryRejection>) -> Result<T, Problem> {
    query
        .map(|Query(query)| query)
        .map_err(|_| Problem::refused("invalid_query", "The part after `?` does not fit."))
}
