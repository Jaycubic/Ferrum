// SPDX-License-Identifier: AGPL-3.0-only
//! Who people are: staff, customers, their sessions, and the mail that proves an
//! address is theirs.
//!
//! What identifies a person is sealed with the tenant's key, and found again by a
//! keyed hash. Passwords, codes and tokens are kept only as hashes.
//!
//! **Lock order.** A staff or customer row first, staff rows by id, then that
//! person's sessions, invitations and codes.

mod contact;
pub mod customer;
pub mod google;
pub mod host;
pub mod mail;
mod password;
pub mod staff;
mod token;
pub mod totp;

use lynerrum_db::DbError;
use lynerrum_vault::VaultError;
use uuid::Uuid;

pub use contact::{Address, Email, Phone, name};
pub use mail::queue_mail;
pub use password::{NewPassword, matches as password_matches};
pub use token::Token;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StaffId(pub Uuid);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CustomerId(pub Uuid);

#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    /// Says which rule the input breaks, never the input.
    #[error("{0}")]
    Invalid(&'static str),
    #[error("{0}")]
    WeakPassword(&'static str),
    /// The address, the password, or both. Which one stays unsaid.
    #[error("the sign-in details are not right")]
    WrongSignIn,
    /// The password is right, and an authenticator code is needed too.
    #[error("a code from the authenticator is needed")]
    CodeRequired,
    #[error("the code is not right")]
    WrongCode,
    #[error("no such person, invitation or address")]
    Unknown,
    #[error("this address already belongs to a member of staff")]
    EmailTaken,
    #[error("somebody must be left who can manage staff")]
    LastManager,
    /// Nobody can give, or take from a colleague, what they do not have.
    #[error("this needs the permission {0}")]
    Beyond(String),
    #[error("too many addresses")]
    TooManyAddresses,
    /// Too many passwords are being checked at once.
    #[error("too many sign-ins at once")]
    Overloaded,
    #[error("a password could not be hashed")]
    Hash,
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for IdentityError {
    fn from(error: sqlx::Error) -> Self {
        Self::Db(error.into())
    }
}

/// Sealed columns that hold a person's details and no secret, with the purpose each
/// is sealed for. A shop that takes its data with it gets these in plain text.
pub const READABLE: [(&str, &str, &str); 6] = [
    ("identity.staff", "sealed_email", staff::EMAIL),
    ("identity.staff", "sealed_name", staff::NAME),
    ("identity.customer", "sealed_email", customer::EMAIL),
    ("identity.customer", "sealed_name", customer::NAME),
    ("identity.customer", "sealed_phone", customer::PHONE),
    ("identity.address", "sealed_address", customer::ADDRESS),
];

/// Opens a sealed value that was text.
fn open_text(
    vault: &lynerrum_vault::TenantVault,
    purpose: &str,
    sealed: &[u8],
) -> Result<String, IdentityError> {
    String::from_utf8(vault.open(purpose, sealed)?).map_err(|_| VaultError::CannotOpen.into())
}
