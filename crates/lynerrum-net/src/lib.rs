// SPDX-License-Identifier: AGPL-3.0-only
//! HTTPS calls to addresses that others choose.
//!
//! A shop's staff decide where webhooks go, so an address may be aimed at systems
//! that only this server can reach. A [`Client`] therefore speaks HTTPS only, on
//! port 443 only, looks the name up itself, refuses the call if *any* address it
//! finds is not on the public internet, and connects to an address it has checked,
//! so a name that changes between the check and the call gains nothing. It follows
//! no redirects, uses no proxy, and limits both the time and the size of an answer.
//!
//! Never call it inside a database transaction.

mod address;

use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::header::{CONTENT_LENGTH, HOST, HeaderName, HeaderValue};
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, RootCertStore};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;
use tokio_rustls::TlsConnector;
use url::{Host, Url};

pub use address::is_public;

const HTTPS_PORT: u16 = 443;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// For the whole call, from the name lookup to the last byte.
const TOTAL_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_URL: usize = 2_048;

/// None of these say what was found inside a network, so they may be shown to staff.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NetError {
    #[error("the address {0}")]
    BadUrl(&'static str),
    #[error("the address does not lead to the public internet")]
    NotPublic,
    #[error("nothing answers at the address")]
    Unreachable,
    #[error("the answer took too long")]
    Timeout,
    #[error("the certificate was not accepted")]
    Tls,
    #[error("the answer was cut off or malformed")]
    Broken,
    #[error("the answer was too large")]
    TooLarge,
}

impl NetError {
    /// A short, stable name for a log or a table.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::BadUrl(_) => "bad_url",
            Self::NotPublic => "not_public",
            Self::Unreachable => "unreachable",
            Self::Timeout => "timeout",
            Self::Tls => "tls",
            Self::Broken => "broken",
            Self::TooLarge => "too_large",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

/// One request. It has no `Debug`, because its headers may hold a secret.
pub struct Call<'a> {
    pub method: Method,
    pub url: &'a Url,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
    /// The largest answer to read. With 0 the body is not read at all.
    pub max_answer: usize,
}

pub struct Answer {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Makes the calls. Cloning it is cheap.
#[derive(Clone, Debug, Default)]
pub struct Client {
    extra_ports: Vec<u16>,
    #[cfg(feature = "test-support")]
    local: bool,
}

impl Client {
    /// Also allows these ports, for an installation whose partners need them.
    #[must_use]
    pub fn with_ports(extra_ports: Vec<u16>) -> Self {
        Self {
            extra_ports,
            #[cfg(feature = "test-support")]
            local: false,
        }
    }

    /// Also allows plain HTTP to this machine. For tests only.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn for_tests() -> Self {
        Self {
            extra_ports: Vec::new(),
            local: true,
        }
    }

    #[cfg(feature = "test-support")]
    fn local(&self) -> bool {
        self.local
    }

    #[cfg(not(feature = "test-support"))]
    #[allow(clippy::unused_self)]
    fn local(&self) -> bool {
        false
    }

    /// Reads an address and checks all that can be checked without a name lookup.
    pub fn check_url(&self, text: &str) -> Result<Url, NetError> {
        if text.len() > MAX_URL {
            return Err(NetError::BadUrl("is too long"));
        }
        let url = Url::parse(text).map_err(|_| NetError::BadUrl("cannot be read"))?;
        self.check(&url)?;
        Ok(url)
    }

    fn check(&self, url: &Url) -> Result<(), NetError> {
        if !url.username().is_empty() || url.password().is_some() {
            return Err(NetError::BadUrl("must not contain a user name"));
        }
        let host = url.host().ok_or(NetError::BadUrl("has no host"))?;
        if self.local() && is_loopback(&host) {
            return Ok(());
        }
        if url.scheme() != "https" {
            return Err(NetError::BadUrl("must begin with https://"));
        }
        let port = url.port_or_known_default().unwrap_or(HTTPS_PORT);
        if port != HTTPS_PORT && !self.extra_ports.contains(&port) {
            return Err(NetError::BadUrl("must use port 443"));
        }
        let public = match host {
            Host::Ipv4(ip) => is_public(ip.into()),
            Host::Ipv6(ip) => is_public(ip.into()),
            Host::Domain(_) => true,
        };
        if public {
            Ok(())
        } else {
            Err(NetError::NotPublic)
        }
    }

    pub async fn send(&self, call: Call<'_>) -> Result<Answer, NetError> {
        tokio::time::timeout(TOTAL_TIMEOUT, self.attempt(call))
            .await
            .map_err(|_| NetError::Timeout)?
    }

    async fn attempt(&self, call: Call<'_>) -> Result<Answer, NetError> {
        self.check(call.url)?;
        let host = call.url.host().ok_or(NetError::BadUrl("has no host"))?;
        let port = call
            .url
            .port_or_known_default()
            .ok_or(NetError::BadUrl("has no port"))?;
        let allow_local = self.local() && is_loopback(&host);
        let found = match host {
            Host::Ipv4(ip) => vec![SocketAddr::new(ip.into(), port)],
            Host::Ipv6(ip) => vec![SocketAddr::new(ip.into(), port)],
            Host::Domain(name) => tokio::net::lookup_host((name, port))
                .await
                .map_err(|_| NetError::Unreachable)?
                .collect(),
        };
        let stream = connect(&checked(found, allow_local)?).await?;
        if call.url.scheme() == "http" {
            return exchange(stream, call).await;
        }
        let name = match host {
            Host::Domain(name) => ServerName::try_from(name.to_owned())
                .map_err(|_| NetError::BadUrl("has an unusable host"))?,
            Host::Ipv4(ip) => ServerName::from(std::net::IpAddr::from(ip)),
            Host::Ipv6(ip) => ServerName::from(std::net::IpAddr::from(ip)),
        };
        let stream = TlsConnector::from(tls()?)
            .connect(name, stream)
            .await
            .map_err(|_| NetError::Tls)?;
        exchange(stream, call).await
    }
}

fn is_loopback(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(name) => *name == "localhost",
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.is_loopback(),
    }
}

/// All or none: a name with one public and one internal address is an attack or a
/// mistake, and either way not one to guess about.
fn checked(found: Vec<SocketAddr>, allow_local: bool) -> Result<Vec<SocketAddr>, NetError> {
    if found.is_empty() {
        return Err(NetError::Unreachable);
    }
    let fine = |address: &SocketAddr| {
        is_public(address.ip()) || (allow_local && address.ip().is_loopback())
    };
    if found.iter().all(fine) {
        Ok(found)
    } else {
        Err(NetError::NotPublic)
    }
}

async fn connect(addresses: &[SocketAddr]) -> Result<TcpStream, NetError> {
    for address in addresses {
        if let Ok(Ok(stream)) =
            tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await
        {
            return Ok(stream);
        }
    }
    Err(NetError::Unreachable)
}

/// The certificates this machine trusts, read once.
fn tls() -> Result<Arc<ClientConfig>, NetError> {
    static CONFIG: OnceLock<Option<Arc<ClientConfig>>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let mut roots = RootCertStore::empty();
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            // Deprecated upstream only because ring has no post-quantum key exchange.
            // The other provider needs a C toolchain and a second crypto library.
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let config = ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .ok()?
                .with_root_certificates(roots)
                .with_no_client_auth();
            Some(Arc::new(config))
        })
        .clone()
        .ok_or(NetError::Tls)
}

/// Ends the connection's task when the call ends for any reason.
struct Connection(JoinHandle<()>);

impl Drop for Connection {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn exchange<S>(stream: S, call: Call<'_>) -> Result<Answer, NetError>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| NetError::Broken)?;
    let _connection = Connection(tokio::spawn(async move {
        let _ = connection.await;
    }));

    let mut target = call.url.path().to_owned();
    if let Some(query) = call.url.query() {
        target.push('?');
        target.push_str(query);
    }
    let mut host = call.url.host_str().unwrap_or_default().to_owned();
    if let Some(port) = call.url.port() {
        host.push_str(&format!(":{port}"));
    }
    let method = match call.method {
        Method::Get => hyper::Method::GET,
        Method::Post => hyper::Method::POST,
    };
    let mut request = hyper::Request::builder()
        .method(method)
        .uri(target)
        .header(HOST, host)
        .header("user-agent", "Lynerrum")
        .header(CONTENT_LENGTH, call.body.len());
    for (name, value) in call.headers {
        let mut value =
            HeaderValue::try_from(value).map_err(|_| NetError::BadUrl("has a bad header"))?;
        value.set_sensitive(true);
        request = request.header(HeaderName::from_static(name), value);
    }
    let request = request
        .body(Full::new(Bytes::from(call.body)))
        .map_err(|_| NetError::BadUrl("cannot be used"))?;
    let answer = sender
        .send_request(request)
        .await
        .map_err(|_| NetError::Broken)?;
    let status = answer.status().as_u16();
    let body = if call.max_answer == 0 {
        Vec::new()
    } else {
        Limited::new(answer.into_body(), call.max_answer)
            .collect()
            .await
            .map_err(|error| {
                if error.is::<http_body_util::LengthLimitError>() {
                    NetError::TooLarge
                } else {
                    NetError::Broken
                }
            })?
            .to_bytes()
            .to_vec()
    };
    Ok(Answer { status, body })
}
