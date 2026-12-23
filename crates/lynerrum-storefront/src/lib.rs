// SPDX-License-Identifier: AGPL-3.0-only
//! What a shop decides about itself: its name, look, home page, delivery and the
//! sites that may embed it. Also the pages that carry this to a browser.
//!
//! Everything a tenant writes is typed. There is no HTML and no CSS to clean,
//! because none is accepted.

mod check;
mod claims;
mod delivery;
mod embed;
mod page;
mod settings;
mod store;
mod theme;
mod zone;

use lynerrum_db::DbError;
use lynerrum_vault::VaultError;

pub use check::gstin as check_gstin;
pub use delivery::{Delivery, DeliveryRules, Zone, delivery};
pub use embed::{
    CART, CATALOG, EMBED_LIFETIME, EmbedToken, HOST_LIFETIME, HostUser, check_origin, open_embed,
    open_host_user, seal_embed, seal_host_user,
};
pub use page::{
    Crumb, Head, Offer, ProductHead, Template, attributes, data_script, escape, style_tag,
    theme_rules,
};
pub use settings::{Block, HomeSection, Legal, PaymentMethod, ShopSettings};
pub use store::{
    delivery_rules, origins, public_address, save_delivery, save_origins, save_public_address,
    save_settings, settings,
};
pub use theme::{Density, Font, Mode, Theme, ThemeCss, contrast};
pub use zone::{TIME_ZONE, day_start, local_date};

#[derive(Debug, thiserror::Error)]
pub enum StorefrontError {
    /// The input breaks a rule. The text says which, for the caller.
    #[error("{0}")]
    Invalid(String),
    /// Text promises something that Lynerrum must be able to prove.
    #[error(
        "`{field}` says \"{words}\". Lynerrum shows such claims itself, with the evidence: \
         discounts from the price history, low stock from a live count, and delivery dates \
         from your delivery rules"
    )]
    Claim { field: String, words: String },
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for StorefrontError {
    fn from(error: sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}

fn invalid(reason: impl Into<String>) -> StorefrontError {
    StorefrontError::Invalid(reason.into())
}
