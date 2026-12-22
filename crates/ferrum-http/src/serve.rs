// SPDX-License-Identifier: AGPL-3.0-only
//! Accepts connections, and limits what a slow or greedy visitor can hold.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::server::graceful::GracefulShutdown;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tower::ServiceExt as _;

use crate::edge::{Network, Peer};
use crate::state::AppState;

#[derive(Clone, Copy, Debug)]
pub struct Connections {
    /// Open at once. More wait in the system's queue.
    pub most: usize,
    /// Open at once from one address, unless it is a trusted proxy.
    pub most_per_address: usize,
    /// How long a visitor may take to send the headers of a request, and how long a
    /// connection may wait for its next one.
    pub header_time: Duration,
}

impl Default for Connections {
    fn default() -> Self {
        Self {
            most: 4_096,
            most_per_address: 128,
            header_time: Duration::from_secs(15),
        }
    }
}

/// Serves until `stop`, then finishes the requests that have begun. It sets no time
/// limit for that: whoever calls it does.
pub async fn serve(
    listener: TcpListener,
    state: AppState,
    connections: Connections,
    stop: impl Future<Output = ()>,
) {
    let trusted = state.settings.trusted_proxies.clone();
    let app = crate::router(state);
    let open = PerAddress::default();
    let slots = Arc::new(Semaphore::new(connections.most));
    let graceful = GracefulShutdown::new();
    tokio::pin!(stop);
    loop {
        let next = async {
            // The slot comes first, so that nobody is accepted and then left waiting.
            let slot = slots.clone().acquire_owned().await;
            (slot, listener.accept().await)
        };
        let (slot, accepted) = tokio::select! {
            () = &mut stop => break,
            next = next => next,
        };
        let (stream, peer) = match accepted {
            Ok(accepted) => accepted,
            Err(error) => {
                // Out of file handles, or a visitor who left already.
                tracing::warn!(%error, "could not accept a connection");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let peer = peer.ip().to_canonical();
        let most = if trusted
            .iter()
            .any(|network: &Network| network.contains(peer))
        {
            usize::MAX
        } else {
            connections.most_per_address
        };
        let Some(place) = open.enter(peer, most) else {
            tracing::warn!("too many connections from one address");
            continue;
        };
        // Answers are small, so waiting to fill a packet only delays them.
        let _ = stream.set_nodelay(true);
        let connection = http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(connections.header_time)
            .serve_connection(TokioIo::new(stream), service(app.clone(), peer));
        let connection = graceful.watch(connection);
        tokio::spawn(async move {
            let _held = (slot, place);
            if let Err(error) = connection.await {
                tracing::debug!(%error, "a connection ended early");
            }
        });
    }
    drop(listener);
    graceful.shutdown().await;
}

fn service(
    app: Router,
    peer: IpAddr,
) -> impl hyper::service::Service<
    Request<Incoming>,
    Response = axum::response::Response,
    Error = std::convert::Infallible,
    Future: Send,
> {
    service_fn(move |request: Request<Incoming>| {
        let mut request = request.map(Body::new);
        request.extensions_mut().insert(Peer(peer));
        app.clone().oneshot(request)
    })
}

/// How many connections each address has open.
#[derive(Clone, Default)]
struct PerAddress(Arc<Mutex<HashMap<IpAddr, usize>>>);

struct Place {
    all: PerAddress,
    address: IpAddr,
}

impl PerAddress {
    fn enter(&self, address: IpAddr, most: usize) -> Option<Place> {
        let mut open = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let count = open.get(&address).copied().unwrap_or(0);
        if count >= most {
            return None;
        }
        open.insert(address, count + 1);
        Some(Place {
            all: self.clone(),
            address,
        })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut open = self.all.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = open.get_mut(&self.address) {
            *count -= 1;
            if *count == 0 {
                open.remove(&self.address);
            }
        }
    }
}
