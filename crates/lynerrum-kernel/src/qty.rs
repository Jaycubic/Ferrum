// SPDX-License-Identifier: AGPL-3.0-only

use std::num::NonZeroU32;

/// A number of units, from 1 to 1,000,000.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Qty(NonZeroU32);

impl Qty {
    pub const MAX: u32 = 1_000_000;

    /// Returns `None` for zero and for anything above [`Qty::MAX`].
    #[must_use]
    pub fn new(n: u32) -> Option<Self> {
        if n > Self::MAX {
            return None;
        }
        NonZeroU32::new(n).map(Self)
    }

    #[must_use]
    pub fn get(self) -> u32 {
        self.0.get()
    }
}
