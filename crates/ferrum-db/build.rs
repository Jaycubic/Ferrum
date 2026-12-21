// SPDX-License-Identifier: AGPL-3.0-only

fn main() {
    // `sqlx::migrate!` embeds these files, so a new one must trigger a rebuild.
    println!("cargo:rerun-if-changed=migrations");
}
