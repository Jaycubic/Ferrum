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
//!
//! # One shop cannot stop the others
//!
//! The code of a shop may be slow on purpose, and a server has few database
//! connections and few threads for it. So [`prepare`] reads what is to run, the caller
//! ends the transaction, and only then [`Work::run`] runs it. A shop runs one hook at
//! a time: a second one gets [`ExtensionError::Busy`] at once. Waiting for a thread is
//! not counted as the extension's own time.

mod hook;
mod sandbox;
mod store;

use std::sync::Arc;
use std::time::Duration;

use lynerrum_db::{DbError, TenantTx};
use uuid::Uuid;

use sandbox::{Done, Turn};

pub use hook::{Cart, CartLine, Discount, Hook, MAX_LINES, Refusal, Shipping};
pub use sandbox::{Fault, MAX_WASM};
pub use store::{
    Checked, Extension, Loaded, NewExtension, OnError, check, create, delete, get, list, load,
    update,
};

/// All extensions of one hook together may run this long. After it, the rest count as
/// failed.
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
    /// The shop's extensions are running for somebody else. Nothing ran, and it is no
    /// failure of theirs.
    #[error("the shop's extensions are busy")]
    Busy,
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
    /// Why Lynerrum would not use the answer.
    pub error: Option<Fault>,
}

/// Runs one extension without using its answer. Hold no transaction meanwhile. It takes
/// the shop's turn like any other run.
pub async fn try_out(extension: &Loaded, cart: &Cart) -> Result<Trial, ExtensionError> {
    cart.check()
        .map_err(|reason| ExtensionError::Invalid(reason.into()))?;
    let turn = Turn::take(extension.tenant).ok_or(ExtensionError::Busy)?;
    let ran = match extension.run(&turn, cart).await?.answer {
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

impl Loaded {
    async fn run(&self, turn: &Arc<Turn>, cart: &Cart) -> Result<Done, ExtensionError> {
        let Ok(input) = cart.input(self.hook) else {
            return Ok(Done {
                answer: Err(Fault::System),
                took: Duration::ZERO,
            });
        };
        let code = self.code.clone();
        sandbox::run(turn, move || code.compile(), input)
            .await
            .ok_or(ExtensionError::Busy)
    }
}

/// The active extensions of one hook and the cart to ask them about.
pub struct Work {
    hook: Hook,
    cart: Cart,
    extensions: Vec<Loaded>,
}

/// An extension that did not give a usable answer.
#[derive(Clone, Debug)]
pub struct Failure {
    extension: Uuid,
    fault: Fault,
}

/// What the extensions of one hook answered. The parts of other hooks are empty.
#[derive(Clone, Debug, Default)]
pub struct Answers {
    /// An extension that fails proposes nothing.
    pub discounts: Vec<Discount>,
    /// The lowest delivery cost that an extension proposes, if any does.
    pub shipping: Option<Shipping>,
    /// Why this order must not be placed. Empty when nothing speaks against it.
    pub refusals: Vec<Refusal>,
    /// Give these to [`record`], so that the shop sees them.
    pub failures: Vec<Failure>,
}

/// Reads the active extensions of a hook. `None` if there are none, and then nothing
/// has to run. For the shipping hook, `cart.shipping` must hold the shop's own cost.
pub async fn prepare(
    tx: &mut TenantTx,
    hook: Hook,
    cart: &Cart,
) -> Result<Option<Work>, ExtensionError> {
    cart.check()
        .map_err(|reason| ExtensionError::Invalid(reason.into()))?;
    let extensions = store::active(tx, hook).await?;
    Ok((!extensions.is_empty()).then(|| Work {
        hook,
        cart: cart.clone(),
        extensions,
    }))
}

/// Remembers failures for the shop to see. It never waits for another transaction.
pub async fn record(tx: &mut TenantTx, failures: &[Failure]) -> Result<(), ExtensionError> {
    for failure in failures {
        store::record_error(tx, failure.extension, &failure.fault).await?;
    }
    Ok(())
}

impl Work {
    #[must_use]
    pub fn hook(&self) -> Hook {
        self.hook
    }

    #[must_use]
    pub fn cart(&self) -> &Cart {
        &self.cart
    }

    /// Asks every extension, in the order they were added, and checks each answer. End
    /// the transaction before: this may take seconds. [`ExtensionError::Busy`] is the
    /// only error, and means that nothing was decided: try again in a moment.
    pub async fn run(&self) -> Result<Answers, ExtensionError> {
        let mut answers = Answers::default();
        let Some(first) = self.extensions.first() else {
            return Ok(answers);
        };
        let turn = Turn::take(first.tenant).ok_or(ExtensionError::Busy)?;
        let mut left = self.cart.totals();
        let mut used = Duration::ZERO;
        let mut broken = Vec::new();
        for extension in &self.extensions {
            let answer = if used >= HOOK_TIME {
                Err(Fault::Time)
            } else {
                let done = extension.run(&turn, &self.cart).await?;
                used += done.took;
                done.answer
            };
            let id = extension.id;
            let accepted = answer.and_then(|ran| {
                let (bytes, cart) = (ran.output.as_slice(), &self.cart);
                match self.hook {
                    Hook::Discount => answers
                        .discounts
                        .extend(hook::discounts(id, bytes, cart, &mut left)?),
                    Hook::Shipping => {
                        let known = answers.shipping.take();
                        let new = hook::shipping(id, bytes, cart);
                        answers.shipping = match (known, new.clone().ok().flatten()) {
                            (Some(old), Some(new)) if new.cost.minor() < old.cost.minor() => {
                                Some(new)
                            }
                            (None, new) => new,
                            (old, _) => old,
                        };
                        new?;
                    }
                    Hook::Validate => answers.refusals.extend(hook::refusals(id, bytes, cart)?),
                }
                Ok(())
            });
            if let Err(fault) = accepted {
                if self.hook == Hook::Validate && extension.on_error == OnError::Refuse {
                    broken.push(Refusal {
                        extension: id,
                        variant: None,
                        message: "A check of this order did not work. Try again, or ask the shop."
                            .to_owned(),
                    });
                }
                answers.failures.push(Failure {
                    extension: id,
                    fault,
                });
            }
        }
        answers.refusals.append(&mut broken);
        Ok(answers)
    }
}
