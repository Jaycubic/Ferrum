// SPDX-License-Identifier: AGPL-3.0-only
// Business code must not be able to invent a tenant.
use lynerrum_db::TenantScope;
use lynerrum_kernel::TenantId;

fn main() {
    let tenant = TenantId(uuid::Uuid::nil());
    let _scope = TenantScope { tenant };
}
