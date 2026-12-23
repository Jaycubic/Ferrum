// SPDX-License-Identifier: AGPL-3.0-only
// Some parts wait for the module that uses them.
#![allow(dead_code)]

use std::sync::Arc;

use axum::extract::FromRef;
use lynerrum_db::Db;
use lynerrum_vault::Vault;

use crate::WebFiles;
use crate::console::{Console, Meter};
use crate::edge::Network;
use crate::limit::Limiter;

/// What handlers share. Cloning it is cheap.
#[derive(Clone, Debug)]
pub struct AppState {
    pub db: Db,
    pub vault: Vault,
    pub settings: Arc<Settings>,
    pub(crate) limits: Arc<Limiter>,
    pub(crate) meter: Arc<Meter>,
}

/// How this installation is set up.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Cookies are sent over HTTPS only. Off only for development on one machine.
    pub secure_cookies: bool,
    /// The built web interface. Without it, only the API is served.
    pub web: Option<Arc<WebFiles>>,
    /// Proxies whose `X-Forwarded-For` is believed.
    pub trusted_proxies: Vec<Network>,
    /// Off only for load tests.
    pub rate_limits: bool,
    /// The way to payment gateways.
    pub gateways: lynerrum_payments::Gateways,
    /// The way to Google, for signing in.
    pub google: lynerrum_identity::google::Google,
    /// Checks the addresses that staff give for webhooks.
    pub outbound: lynerrum_net::Client,
    /// The operator's console. Without it, its routes do not exist.
    pub console: Option<Arc<Console>>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            secure_cookies: true,
            web: None,
            trusted_proxies: Vec::new(),
            rate_limits: true,
            gateways: lynerrum_payments::Gateways::default(),
            google: lynerrum_identity::google::Google::default(),
            outbound: lynerrum_net::Client::default(),
            console: None,
        }
    }
}

impl AppState {
    #[must_use]
    pub fn new(db: Db, vault: Vault, settings: Settings) -> Self {
        Self {
            db,
            vault,
            meter: Arc::default(),
            limits: Arc::new(Limiter::new(settings.rate_limits)),
            settings: Arc::new(settings),
        }
    }
}

impl FromRef<AppState> for Db {
    fn from_ref(state: &AppState) -> Self {
        state.db.clone()
    }
}

impl FromRef<AppState> for Vault {
    fn from_ref(state: &AppState) -> Self {
        state.vault.clone()
    }
}
