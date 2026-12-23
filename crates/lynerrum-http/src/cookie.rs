// SPDX-License-Identifier: AGPL-3.0-only

use axum::http::header::COOKIE;
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue};
use lynerrum_identity::{Token, customer, google, host, staff};

use crate::edge::CrossSite;
use crate::problem::Problem;
use crate::state::AppState;

/// One kind of session cookie.
pub struct SessionCookie {
    /// A browser accepts a `__Host-` cookie only over HTTPS, for the whole site and
    /// from this host itself, so a sister domain cannot plant one.
    pub secure: &'static str,
    plain: &'static str,
    same_site: &'static str,
    /// For a frame inside another site. Browsers allow it over HTTPS only.
    framed: bool,
    seconds: i32,
}

pub const STAFF: SessionCookie = SessionCookie {
    secure: "__Host-lynerrum_staff",
    plain: "lynerrum_staff",
    same_site: "Strict",
    framed: false,
    seconds: staff::SESSION_HOURS * 3_600,
};

/// `Lax`, so that a customer who follows a link from a mail is still signed in.
pub const CUSTOMER: SessionCookie = SessionCookie {
    secure: "__Host-lynerrum_customer",
    plain: "lynerrum_customer",
    same_site: "Lax",
    framed: false,
    seconds: customer::SESSION_DAYS * 86_400,
};

/// A customer whom another application signed in. The panel stands in a frame on that
/// application's pages, where a browser keeps a cookie only with these attributes,
/// and then apart for each site around it. Other websites gain nothing from it: the
/// guard refuses their changes, and they cannot read an answer.
pub const HOST_CUSTOMER: SessionCookie = SessionCookie {
    secure: "__Host-lynerrum_host_customer",
    plain: "lynerrum_host_customer",
    same_site: "Lax",
    framed: true,
    seconds: host::SESSION_HOURS * 3_600,
};

/// The customer's session, however they signed in. A browser never holds both: each
/// way of signing in takes the other's cookie away.
pub fn customer(parts: &Parts, state: &AppState) -> Option<Token> {
    CUSTOMER
        .token(parts, state)
        .or_else(|| HOST_CUSTOMER.token(parts, state))
}

pub const OPERATOR: SessionCookie = SessionCookie {
    secure: "__Host-lynerrum_operator",
    plain: "lynerrum_operator",
    same_site: "Strict",
    framed: false,
    seconds: lynerrum_tenancy::operator::SESSION_HOURS * 3_600,
};

/// Bind a sign-in with Google to the browser that began it, one kind for each audience.
/// Our own page sends them after the return, so they can be `Strict`.
pub const GOOGLE_SHOPPER: SessionCookie = SessionCookie {
    secure: "__Host-lynerrum_google",
    plain: "lynerrum_google",
    same_site: "Strict",
    framed: false,
    seconds: google::FLOW_SECONDS,
};
pub const GOOGLE_STAFF: SessionCookie = SessionCookie {
    secure: "__Host-lynerrum_desk_google",
    plain: "lynerrum_desk_google",
    same_site: "Strict",
    framed: false,
    seconds: google::FLOW_SECONDS,
};

impl SessionCookie {
    fn name(&self, state: &AppState) -> &'static str {
        if state.settings.secure_cookies {
            self.secure
        } else {
            self.plain
        }
    }

    /// The token of this request, unless another website sent it.
    pub fn token(&self, parts: &Parts, state: &AppState) -> Option<Token> {
        if parts.extensions.get::<CrossSite>().is_some() {
            return None;
        }
        find(&parts.headers, self.name(state)).and_then(Token::parse)
    }

    pub fn set(&self, state: &AppState, token: &Token) -> Result<HeaderValue, Problem> {
        self.header(state, token.as_str(), self.seconds)
    }

    pub fn clear(&self, state: &AppState) -> Result<HeaderValue, Problem> {
        self.header(state, "", 0)
    }

    fn header(&self, state: &AppState, value: &str, seconds: i32) -> Result<HeaderValue, Problem> {
        let (same_site, more) = match (state.settings.secure_cookies, self.framed) {
            (true, true) => ("None", "; Partitioned; Secure"),
            (true, false) => (self.same_site, "; Secure"),
            (false, _) => (self.same_site, ""),
        };
        let name = self.name(state);
        let text = format!(
            "{name}={value}; Path=/; Max-Age={seconds}; HttpOnly; SameSite={same_site}{more}"
        );
        let mut header = HeaderValue::from_str(&text).map_err(|error| Problem::internal(&error))?;
        header.set_sensitive(true);
        Ok(header)
    }
}

/// The value of a cookie.
pub fn find<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(found, _)| *found == name)
        .map(|(_, value)| value)
}
