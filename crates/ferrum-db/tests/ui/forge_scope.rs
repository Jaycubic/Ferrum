// SPDX-License-Identifier: AGPL-3.0-only
// Business code must not be able to invent a tenant.
use ferrum_db::TenantScope;
use ferrum_kernel::TenantId;

fn main() {
    let tenant = TenantId(uuid::Uuid::nil());
    let _scope = TenantScope { tenant };
}
