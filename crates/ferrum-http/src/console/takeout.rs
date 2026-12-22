// SPDX-License-Identifier: AGPL-3.0-only
//! A shop takes all its data with it. This is for the shop's own staff, never for an
//! operator, and never for a program with a key.

use std::pin::Pin;
use std::task::{Context, Poll};

use axum::Json;
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use ferrum_db::TenantScope;
use ferrum_identity::StaffId;
use ferrum_journal::{Data, Kind};
use ferrum_tenancy::export::{self, Export};
use hyper::body::Frame;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::auth::{Auth, REPORTS_EXPORT, STAFF_MANAGE};
use crate::body::{idempotency_key, ids, once};
use crate::problem::Problem;
use crate::state::AppState;

/// Everything about everybody is in the file, so this asks for more than any other
/// route: a person, both permissions, and a password shown just now.
fn allowed(auth: &Auth) -> Result<(&TenantScope, StaffId), Problem> {
    auth.require(STAFF_MANAGE)?;
    let scope = auth.require_fresh(REPORTS_EXPORT)?;
    let staff = auth.staff().ok_or_else(Problem::staff_only)?;
    Ok((scope, staff))
}

/// The exports of all the shop's data, the newest first.
#[utoipa::path(get, path = "/v1/takeouts", tag = "takeout",
    responses(
        (status = 200, description = "At most 20", body = Vec<Export>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("staff" = ["reports:export", "staff:manage"])))]
pub async fn list(State(state): State<AppState>, auth: Auth) -> Result<Json<Vec<Export>>, Problem> {
    auth.require(STAFF_MANAGE)?;
    let scope = auth.require(REPORTS_EXPORT)?;
    let mut tx = state.db.tenant_tx(scope, "takeout.list").await?;
    Ok(Json(export::list(&mut tx).await?))
}

#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct Asked {
    id: Uuid,
}

/// Asks for an export of everything Ferrum knows about the shop. The worker makes it.
/// It can be fetched once, within two days.
#[utoipa::path(post, path = "/v1/takeouts", tag = "takeout",
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The worker will make it", body = Asked),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("staff" = ["reports:export", "staff:manage"])))]
pub async fn ask(
    State(state): State<AppState>,
    auth: Auth,
    headers: HeaderMap,
) -> Result<Response, Problem> {
    const OP: &str = "takeout.ask";
    let (scope, staff) = allowed(&auth)?;
    let key = idempotency_key(&headers)?;
    let tx = state.db.tenant_tx(scope, OP).await?;
    once(tx, OP, &key, b"", async |tx| {
        Ok(Asked {
            id: export::ask(tx, staff.0).await?,
        })
    })
    .await
}

/// Hands the file out, once: NDJSON with one row on each line. It is deleted while it
/// is sent, so if the connection breaks, ask for a new one.
#[utoipa::path(post, path = "/v1/takeouts/{id}/download", tag = "takeout",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "The file", body = String, content_type = "application/x-ndjson"),
        (status = "4XX", description = "Refused, or fetched before", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("staff" = ["reports:export", "staff:manage"])))]
pub async fn download(
    State(state): State<AppState>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Response, Problem> {
    let (scope, _) = allowed(&auth)?;
    let id = ids(path)?;
    let mut tx = state.db.tenant_tx(scope, "takeout.take").await?;
    let parts = export::take(&mut tx, id).await?;
    let data = Data::new()
        .word("what", "everything")
        .actor(&auth.actor());
    ferrum_journal::append(&mut tx, Kind::DataExported, id, data).await?;
    tx.commit().await?;

    // One part waits here while one is on its way, however slow the reader is.
    let (send, receive) = mpsc::channel(1);
    let scope = auth.into_scope();
    tokio::spawn(async move {
        for part in 0..parts {
            let plain = take_part(&state, &scope, id, part).await;
            let failed = plain.is_err();
            if send.send(plain).await.is_err() || failed {
                return;
            }
        }
    });
    let headers = [
        (CONTENT_TYPE, "application/x-ndjson"),
        (
            CONTENT_DISPOSITION,
            "attachment; filename=\"shop-export.ndjson\"",
        ),
        (CACHE_CONTROL, "no-store"),
    ];
    Ok((StatusCode::OK, headers, Body::new(Parts(receive))).into_response())
}

type Failed = Box<dyn std::error::Error + Send + Sync>;

async fn take_part(
    state: &AppState,
    scope: &TenantScope,
    id: Uuid,
    part: i64,
) -> Result<Bytes, Failed> {
    let mut tx = state.db.tenant_tx(scope, "takeout.part").await?;
    let plain = export::take_part(&mut tx, &state.vault, id, part).await?;
    tx.commit().await?;
    Ok(plain.into())
}

/// The parts as they arrive. An error ends the connection early, so that the reader
/// notices that something is missing.
struct Parts(mpsc::Receiver<Result<Bytes, Failed>>);

impl HttpBody for Parts {
    type Data = Bytes;
    type Error = Failed;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Failed>>> {
        self.0
            .poll_recv(cx)
            .map(|part| part.map(|part| part.map(Frame::data)))
    }
}
