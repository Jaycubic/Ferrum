// SPDX-License-Identifier: AGPL-3.0-only

use lynerrum_db::TenantScope;

use super::{JobError, Tools};

/// Returns how many things it did.
pub async fn run(_tools: &Tools, _scope: &TenantScope) -> Result<u64, JobError> {
    Ok(0)
}
