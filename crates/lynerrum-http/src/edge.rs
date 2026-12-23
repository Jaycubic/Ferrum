// SPDX-License-Identifier: AGPL-3.0-only
//! What every request passes before a handler sees it: whose address it comes from,
//! how often that address may ask, and whether another website sent it.

use std::fmt;
use std::net::{IpAddr, Ipv6Addr};
use std::str::FromStr;

use axum::extract::{MatchedPath, Request, State};
use axum::http::header::{
    AUTHORIZATION, CONTENT_SECURITY_POLICY, COOKIE, HOST, ORIGIN, REFERRER_POLICY,
    STRICT_TRANSPORT_SECURITY, X_FRAME_OPTIONS,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method};
use axum::middleware::Next;
use axum::response::Response;

use crate::limit;
use crate::problem::Problem;
use crate::state::AppState;

/// The other end of the connection. The server adds it to each request.
#[derive(Clone, Copy, Debug)]
pub struct Peer(pub IpAddr);

/// The visitor's address, which is not the peer's if a trusted proxy is between.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientAddress(pub IpAddr);

/// Another website sent this request, so its cookies say nothing about what the
/// visitor wants.
#[derive(Clone, Copy, Debug)]
pub struct CrossSite;

/// Addresses that share their first `bits`, such as 10.0.0.0/8.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Network {
    first: IpAddr,
    bits: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BadNetwork;

impl fmt::Display for BadNetwork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("write an address, such as 127.0.0.1, or a network, such as 10.0.0.0/8")
    }
}

impl std::error::Error for BadNetwork {}

impl FromStr for Network {
    type Err = BadNetwork;

    fn from_str(text: &str) -> Result<Self, BadNetwork> {
        let (address, bits) = match text.split_once('/') {
            Some((address, bits)) => (address, Some(bits)),
            None => (text, None),
        };
        let first: IpAddr = address.parse().map_err(|_| BadNetwork)?;
        let most = if first.is_ipv4() { 32 } else { 128 };
        let bits = match bits {
            Some(bits) => bits.parse().map_err(|_| BadNetwork)?,
            None => most,
        };
        if bits > most {
            return Err(BadNetwork);
        }
        Ok(Self { first, bits })
    }
}

impl Network {
    #[must_use]
    pub fn contains(&self, address: IpAddr) -> bool {
        match (self.first, address) {
            (IpAddr::V4(a), IpAddr::V4(b)) => {
                let differ = a.to_bits() ^ b.to_bits();
                differ.checked_shr(32 - self.bits).unwrap_or(0) == 0
            }
            (IpAddr::V6(a), IpAddr::V6(b)) => {
                let differ = a.to_bits() ^ b.to_bits();
                differ.checked_shr(128 - self.bits).unwrap_or(0) == 0
            }
            _ => false,
        }
    }
}

/// Anybody can write `X-Forwarded-For`, but each proxy adds the address it saw at
/// the end. So read it from the end, and stop at the first address that is not one
/// of our own proxies.
fn client_address(peer: IpAddr, headers: &HeaderMap, trusted: &[Network]) -> IpAddr {
    let ours = |address: IpAddr| trusted.iter().any(|network| network.contains(address));
    let mut client = peer.to_canonical();
    let mut hops = headers
        .get_all("x-forwarded-for")
        .iter()
        .rev()
        .flat_map(|value| value.to_str().unwrap_or("?").rsplit(','));
    while ours(client) {
        let Some(Ok(next)) = hops.next().map(|hop| hop.trim().parse::<IpAddr>()) else {
            break;
        };
        client = next.to_canonical();
    }
    client
}

/// One home or office gets a whole IPv6 /64, so all of it counts as one visitor.
pub(crate) fn visitor(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V4(_) => address,
        IpAddr::V6(address) => IpAddr::V6(Ipv6Addr::from_bits(address.to_bits() >> 64 << 64)),
    }
}

/// The strict limit for a route, besides the general one.
fn strict(method: &Method, route: &str) -> Option<limit::Rule> {
    if method == Method::PUT && route == "/shop/cart/coupon" {
        return Some(limit::ADDRESS_COUPON);
    }
    if method != Method::POST {
        return None;
    }
    Some(match route {
        "/v1/session"
        | "/v1/session/fresh"
        | "/v1/session/password"
        | "/v1/session/two-factor"
        | "/v1/session/two-factor/confirm"
        | "/v1/session/google"
        | "/v1/session/google/start"
        | "/v1/invites/{token}"
        | "/shop/session"
        | "/shop/session/google"
        | "/shop/session/google/start"
        | "/shop/session/code"
        | "/console/session"
        | "/console/invites/{token}"
        | "/console/invites/{token}/confirm"
        | "/console/signup" => limit::ADDRESS_SIGN_IN,
        "/v1/quotes" | "/trade/quote" => limit::ADDRESS_QUOTE,
        "/shop/checkout" | "/trade/orders" => limit::ADDRESS_CHECKOUT,
        _ => return None,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Sender {
    /// Our own page, a program with a key, or a visitor's own click.
    Allowed,
    /// Another website, but nothing it may not do: the cookies are ignored.
    Stranger,
    Refused,
}

/// Decides whether another website made the visitor's browser send this.
///
/// Browsers say where a request comes from in `Sec-Fetch-Site`, and older ones in
/// `Origin`; a page cannot change either. Another shop on a sister domain is
/// `same-site`, and is a stranger too.
fn sender(method: &Method, headers: &HeaderMap) -> Sender {
    if method.is_safe() {
        return Sender::Allowed;
    }
    let text = |name: &HeaderName| headers.get(name).and_then(|value| value.to_str().ok());
    let same = match text(&HeaderName::from_static("sec-fetch-site")) {
        Some("same-origin" | "none") => Some(true),
        Some(_) => Some(false),
        None => headers.get(ORIGIN).map(|_| {
            let origin = text(&ORIGIN).and_then(|origin| origin.split_once("://"));
            match (origin, text(&HOST)) {
                (Some((_, origin)), Some(host)) => origin.eq_ignore_ascii_case(host),
                _ => false,
            }
        }),
    };
    // A page of another website can set these headers only if we agreed beforehand.
    let agreed = headers.contains_key(AUTHORIZATION) || headers.contains_key("x-lynerrum-embed");
    match same {
        Some(true) => Sender::Allowed,
        Some(false) if agreed => Sender::Stranger,
        Some(false) => Sender::Refused,
        // Neither header: no browser of today. Without cookies it is a program.
        None if agreed || !headers.contains_key(COOKIE) => Sender::Allowed,
        None => Sender::Refused,
    }
}

/// Runs before every handler.
pub async fn guard(
    State(state): State<AppState>,
    mut request: Request,
    next: Next,
) -> Result<Response, Problem> {
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or("", MatchedPath::as_str);
    // Without a peer the request never crossed a network: a test, or a program that
    // holds the router itself.
    if let Some(Peer(peer)) = request.extensions().get().copied() {
        let client = client_address(peer, request.headers(), &state.settings.trusted_proxies);
        if route != "/health/live" {
            state.limits.check(limit::ADDRESS, visitor(client))?;
        }
        if let Some(rule) = strict(request.method(), route) {
            state.limits.check(rule, visitor(client))?;
        }
        request.extensions_mut().insert(ClientAddress(client));
    }
    match sender(request.method(), request.headers()) {
        Sender::Allowed => {}
        Sender::Stranger => {
            request.extensions_mut().insert(CrossSite);
        }
        Sender::Refused => return Err(Problem::cross_site()),
    }
    Ok(next.run(request).await)
}

/// Adds the headers that tell browsers to be careful. A handler that has set one
/// itself, for a page that may be framed or a public picture, keeps its own.
pub async fn headers(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    if state.settings.secure_cookies {
        headers
            .entry(STRICT_TRANSPORT_SECURITY)
            .or_insert(HeaderValue::from_static("max-age=63072000"));
    }
    // Receipt and invitation links hold a token, so no other site may see them.
    headers
        .entry(REFERRER_POLICY)
        .or_insert(HeaderValue::from_static("same-origin"));
    headers
        .entry(HeaderName::from_static("permissions-policy"))
        .or_insert(HeaderValue::from_static(
            "camera=(), geolocation=(), microphone=(), usb=()",
        ));
    headers
        .entry(HeaderName::from_static("cross-origin-resource-policy"))
        .or_insert(HeaderValue::from_static("same-origin"));
    let says_who_may_frame = headers
        .get_all(CONTENT_SECURITY_POLICY)
        .iter()
        .any(|value| {
            value
                .to_str()
                .is_ok_and(|value| value.contains("frame-ancestors"))
        });
    if !says_who_may_frame {
        // A second policy only adds to a first one.
        headers.append(
            CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("frame-ancestors 'none'"),
        );
        headers.insert(X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(*name, HeaderValue::from_static(value));
        }
        headers
    }

    #[test]
    fn a_forged_forwarding_header_is_ignored() {
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        let trusted = ["127.0.0.1".parse().unwrap(), "10.0.0.0/8".parse().unwrap()];
        for (peer, header, client) in [
            // A stranger who connects directly cannot claim another address.
            ("203.0.113.9", "198.51.100.1", "203.0.113.9"),
            ("127.0.0.1", "198.51.100.1", "198.51.100.1"),
            // What the visitor wrote stays in front of what the proxy added.
            ("127.0.0.1", "1.1.1.1, 198.51.100.1", "198.51.100.1"),
            (
                "127.0.0.1",
                "1.1.1.1, 198.51.100.1, 10.2.3.4",
                "198.51.100.1",
            ),
            ("127.0.0.1", "nonsense", "127.0.0.1"),
            ("::ffff:127.0.0.1", "198.51.100.1", "198.51.100.1"),
        ] {
            let headers = map(&[("x-forwarded-for", header)]);
            assert_eq!(
                client_address(ip(peer), &headers, &trusted),
                ip(client),
                "{peer} {header}"
            );
        }
        let two = map(&[
            ("x-forwarded-for", "1.1.1.1"),
            ("x-forwarded-for", "198.51.100.1"),
        ]);
        assert_eq!(
            client_address(ip("127.0.0.1"), &two, &trusted),
            ip("198.51.100.1")
        );
    }

    #[test]
    fn guessing_is_limited_where_it_pays() {
        for (method, route, rule) in [
            (Method::POST, "/v1/session", Some("address sign-in")),
            (Method::GET, "/v1/session", None),
            (Method::POST, "/v1/session/google", Some("address sign-in")),
            (
                Method::POST,
                "/v1/session/google/start",
                Some("address sign-in"),
            ),
            (
                Method::POST,
                "/shop/session/google",
                Some("address sign-in"),
            ),
            (
                Method::POST,
                "/shop/session/google/start",
                Some("address sign-in"),
            ),
            (Method::PUT, "/shop/cart/coupon", Some("address coupon")),
            (Method::POST, "/v1/quotes", Some("address quote")),
            (Method::POST, "/shop/checkout", Some("address checkout")),
            (Method::GET, "/shop/products", None),
        ] {
            assert_eq!(
                strict(&method, route).map(|rule| rule.name),
                rule,
                "{route}"
            );
        }
    }

    #[test]
    fn networks() {
        let network = |text: &str| text.parse::<Network>();
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        assert!(network("10.0.0.0/8").unwrap().contains(ip("10.9.9.9")));
        assert!(!network("10.0.0.0/8").unwrap().contains(ip("11.0.0.0")));
        assert!(network("0.0.0.0/0").unwrap().contains(ip("11.0.0.0")));
        assert!(!network("0.0.0.0/0").unwrap().contains(ip("::1")));
        assert!(network("fd00::/8").unwrap().contains(ip("fd12::1")));
        assert!(!network("::1").unwrap().contains(ip("::2")));
        for bad in ["", "x", "10.0.0.0/33", "10.0.0.0/-1", "10.0.0.0/"] {
            assert!(network(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn one_ipv6_home_is_one_visitor() {
        let ip = |text: &str| visitor(text.parse().unwrap());
        assert_eq!(ip("2001:db8:1:2::1"), ip("2001:db8:1:2:ffff::9"));
        assert_ne!(ip("2001:db8:1:2::1"), ip("2001:db8:1:3::1"));
    }

    #[test]
    fn other_websites_cannot_change_anything() {
        const COOKIES: (&str, &str) = ("cookie", "x=1");
        const HOST: (&str, &str) = ("host", "a.test");
        for (headers, expected) in [
            (
                vec![COOKIES, ("sec-fetch-site", "same-origin")],
                Sender::Allowed,
            ),
            (
                vec![COOKIES, ("sec-fetch-site", "cross-site")],
                Sender::Refused,
            ),
            (
                vec![COOKIES, ("sec-fetch-site", "same-site")],
                Sender::Refused,
            ),
            (
                vec![COOKIES, HOST, ("origin", "https://a.test")],
                Sender::Allowed,
            ),
            (
                vec![COOKIES, HOST, ("origin", "https://b.test")],
                Sender::Refused,
            ),
            (
                vec![COOKIES, HOST, ("origin", "https://a.test.b.test")],
                Sender::Refused,
            ),
            (vec![COOKIES, HOST, ("origin", "null")], Sender::Refused),
            (vec![COOKIES], Sender::Refused),
            // Signing a visitor in to somebody else's account needs no cookie.
            (vec![HOST, ("origin", "https://b.test")], Sender::Refused),
            // Programs: a key, or a signed message from a payment gateway.
            (vec![], Sender::Allowed),
            (vec![("authorization", "Bearer x")], Sender::Allowed),
            // An element on a host's page: never with the visitor's cookies.
            (
                vec![
                    COOKIES,
                    ("sec-fetch-site", "cross-site"),
                    ("x-lynerrum-embed", "t"),
                ],
                Sender::Stranger,
            ),
        ] {
            assert_eq!(
                sender(&Method::POST, &map(&headers)),
                expected,
                "{headers:?}"
            );
            assert_eq!(sender(&Method::GET, &map(&headers)), Sender::Allowed);
        }
    }
}
