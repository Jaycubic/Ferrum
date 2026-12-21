// SPDX-License-Identifier: AGPL-3.0-only
//! Database access for Ferrum.
//!
//! Business crates receive a [`TenantTx`]. It can be opened only with a
//! [`TenantScope`], and only a verified credential gives one, so code cannot act
//! for a tenant it was not called by. Row security enforces the same rule again
//! inside PostgreSQL.

mod audit;
mod db;
mod directory;
pub mod idempotency;
mod tenant_tx;
#[cfg(feature = "test-support")]
pub mod test_support;

pub use audit::audit;
pub use db::{Db, DbError, Owner, WorkerDb};
pub use directory::{Caller, TenantScope};
pub use tenant_tx::TenantTx;
