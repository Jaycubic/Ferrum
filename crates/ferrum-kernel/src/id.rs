// SPDX-License-Identifier: AGPL-3.0-only

use std::fmt;

use uuid::Uuid;

macro_rules! id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(pub Uuid);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

id!(
    /// A shop or organisation served by this installation.
    TenantId
);
id!(
    /// One sellable version of a product.
    VariantId
);
id!(
    /// A place that holds stock.
    LocationId
);
id!(
    /// Stock set aside for one buyer for a limited time.
    HoldId
);

impl HoldId {
    /// A new, time-ordered identifier (UUID v7).
    #[must_use]
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }
}
