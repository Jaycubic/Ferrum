// SPDX-License-Identifier: AGPL-3.0-only
//! Rules that a tenant adds: discounts, delivery costs and checks of an order.
//!
//! An extension is a WebAssembly module that reads JSON and answers JSON. See
//! `docs/extensions.md` for its interface. It only proposes, and this crate checks
//! every answer: known products, no discount above what a line costs, a label on
//! each one, and no delivery cost above the one the shop promised.
//!
//! A failing extension proposes nothing and never stops a sale. `validate` is the
//! exception. Such rules are often legal ones, such as a limit on a quantity, so
//! by default an order is refused when its check fails. The tenant may choose
//! [`OnError::Allow`] for rules that matter less than a lost sale.

mod hook;
mod sandbox;
mod store;

use std::time::{Duration, Instant};

use ferrum_db::{DbError, TenantTx};
use uuid::Uuid;

pub use hook::{Cart, CartLine, Discount, Hook, MAX_LINES, Refusal, Shipping};
pub use sandbox::{Fault, MAX_WASM};
pub use store::{
    Checked, Extension, Loaded, NewExtension, OnError, check, create, delete, get, list, load,
    update,
};

/// All extensions of one hook together. After it, the rest count as failed.
const HOOK_TIME: Duration = Duration::from_secs(1);

#[derive(Debug, thiserror::Error)]
pub enum ExtensionError {
    /// The input breaks a rule. The text says which, for the caller.
    #[error("{0}")]
    Invalid(String),
    #[error("the module was refused: {0}")]
    Refused(#[from] Fault),
    #[error("no such extension")]
    NotFound,
    #[error("an extension with this name exists")]
    NameTaken,
    #[error("there are already {0} extensions of this kind")]
    TooMany(i64),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for ExtensionError {
    fn from(error: sqlx::Error) -> Self {
        if error
            .as_database_error()
            .is_some_and(|e| e.is_unique_violation())
        {
            Self::NameTaken
        } else {
            Self::Db(error.into())
        }
    }
}

/// The result of one trial run.
#[derive(Clone, Debug)]
pub struct Trial {
    /// What the extension answered, if it was JSON.
    pub output: Option<serde_json::Value>,
    pub fuel_used: u64,
    /// Why Ferrum would not use the answer.
    pub error: Option<Fault>,
}

/// Runs one extension without using its answer. It needs no transaction.
pub async fn try_out(extension: &Loaded, cart: &Cart) -> Result<Trial, ExtensionError> {
    cart.check()
        .map_err(|reason| ExtensionError::Invalid(reason.into()))?;
    let ran = match answer(extension, cart).await {
        Ok(ran) => ran,
        Err(error) => {
            return Ok(Trial {
                output: None,
                fuel_used: 0,
                error: Some(error),
            });
        }
    };
    let id = extension.id;
    let checked = match extension.hook {
        Hook::Discount => hook::discounts(id, &ran.output, cart, &mut cart.totals()).map(|_| ()),
        Hook::Shipping => hook::shipping(id, &ran.output, cart).map(|_| ()),
        Hook::Validate => hook::refusals(id, &ran.output, cart).map(|_| ()),
    };
    Ok(Trial {
        output: serde_json::from_slice(&ran.output).ok(),
        fuel_used: ran.fuel_used,
        error: checked.err(),
    })
}

async fn answer(extension: &Loaded, cart: &Cart) -> Result<sandbox::Ran, Fault> {
    let input = cart.input(extension.hook).map_err(|_| Fault::System)?;
    let module = extension.module.clone()?;
    sandbox::run(module, input).await
}

/// Asks every active extension of a hook, in the order they were added. `accept`
/// reads and checks an answer. Failures are recorded and given back.
async fn ask<T>(
    tx: &mut TenantTx,
    cart: &Cart,
    hook: Hook,
    mut accept: impl FnMut(Uuid, &[u8]) -> Result<Vec<T>, Fault>,
) -> Result<(Vec<T>, Vec<Loaded>), ExtensionError> {
    cart.check()
        .map_err(|reason| ExtensionError::Invalid(reason.into()))?;
    let (mut answers, mut failed) = (Vec::new(), Vec::new());
    let until = Instant::now() + HOOK_TIME;
    for extension in store::active(tx, hook).await? {
        let answer = if Instant::now() > until {
            Err(Fault::Time)
        } else {
            answer(&extension, cart).await
        };
        match answer.and_then(|ran| accept(extension.id, &ran.output)) {
            Ok(more) => answers.extend(more),
            Err(fault) => {
                store::record_error(tx, extension.id, &fault).await?;
                failed.push(extension);
            }
        }
    }
    Ok((answers, failed))
}

/// The discounts that the tenant's extensions propose for this cart. An extension
/// that fails proposes nothing.
///
/// Code of the tenant runs while the transaction is open, for a second at most, so
/// call this before taking locks that others wait for.
pub async fn proposed_discounts(
    tx: &mut TenantTx,
    cart: &Cart,
) -> Result<Vec<Discount>, ExtensionError> {
    let mut left = cart.totals();
    let (discounts, _) = ask(tx, cart, Hook::Discount, |id, bytes| {
        hook::discounts(id, bytes, cart, &mut left)
    })
    .await?;
    Ok(discounts)
}

/// The lowest delivery cost that an extension proposes, if any does. `cart.shipping`
/// must hold the shop's own cost.
pub async fn proposed_shipping(
    tx: &mut TenantTx,
    cart: &Cart,
) -> Result<Option<Shipping>, ExtensionError> {
    let (costs, _) = ask(tx, cart, Hook::Shipping, |id, bytes| {
        hook::shipping(id, bytes, cart).map(|one| one.into_iter().collect())
    })
    .await?;
    Ok(costs.into_iter().min_by_key(|one| one.cost.minor()))
}

/// Why this order must not be placed. Empty when nothing speaks against it.
pub async fn validate_cart(tx: &mut TenantTx, cart: &Cart) -> Result<Vec<Refusal>, ExtensionError> {
    let (mut refusals, failed) = ask(tx, cart, Hook::Validate, |id, bytes| {
        hook::refusals(id, bytes, cart)
    })
    .await?;
    refusals.extend(
        failed
            .into_iter()
            .filter(|extension| extension.on_error == OnError::Refuse)
            .map(|extension| Refusal {
                extension: extension.id,
                variant: None,
                message: "A check of this order did not work. Try again, or ask the shop."
                    .to_owned(),
            }),
    );
    Ok(refusals)
}
