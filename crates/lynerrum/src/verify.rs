// SPDX-License-Identifier: AGPL-3.0-only
//! `lynerrum verify`: checks that a journal is as it was sealed.

use std::error::Error;
use std::fs::File;
use std::io::{BufRead as _, BufReader, Write as _};
use std::path::PathBuf;

use lynerrum_db::{Owner, TenantScope};
use lynerrum_journal::{Checker, Summary};

#[derive(clap::Args)]
pub struct Args {
    /// The shop whose journal to check. Needs LYNERRUM_OWNER_URL and LYNERRUM_MASTER_KEY
    #[arg(required_unless_present = "file", conflicts_with = "file")]
    slug: Option<String>,
    /// Check an exported journal instead. Needs neither database nor secrets
    #[arg(long)]
    file: Option<PathBuf>,
    /// The shop's public key from a source you trust, to check a file against
    #[arg(long, requires = "file")]
    public_key: Option<String>,
    /// Also write the journal to this new file, which others can check
    #[arg(long, conflicts_with = "file")]
    export: Option<PathBuf>,
}

pub async fn run(args: Args) -> Result<(), Box<dyn Error>> {
    if let Some(path) = args.file {
        let file = File::open(&path)
            .map_err(|error| format!("cannot open {}: {error}", path.display()))?;
        let lines = BufReader::new(file).lines();
        let summary = lynerrum_journal::check_lines(lines, args.public_key.as_deref())?;
        if args.public_key.is_none() {
            eprintln!(
                "lynerrum: checked against the key inside the file. Add --public-key to know whose it is"
            );
        }
        return report(&summary);
    }
    let slug = args.slug.ok_or("name a shop or a file")?;
    let owner = super::owner().await?;
    let scope = owner.tenant_scope(&slug).await?;
    let scope = scope.ok_or_else(|| format!("there is no tenant called {slug}"))?;
    let vault = super::vault()?.tenant(scope.tenant());
    if let Some(path) = args.export {
        export(&owner, &scope, &vault, &path).await?;
    }
    let mut checker = Checker::new(scope.tenant().0, lynerrum_journal::public_key(&vault)?);
    let mut last = 0;
    loop {
        let mut tx = owner.tenant_tx(&scope, "journal.verify").await?;
        match lynerrum_journal::verify_step(&mut tx, &mut checker, last).await? {
            Some(seal) => last = seal,
            None => break,
        }
    }
    report(&checker.finish())
}

async fn export(
    owner: &Owner,
    scope: &TenantScope,
    vault: &lynerrum_vault::TenantVault,
    path: &PathBuf,
) -> Result<(), Box<dyn Error>> {
    let mut file = File::create_new(path)
        .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
    file.write_all(lynerrum_journal::export_header(scope.tenant().0, vault)?.as_bytes())?;
    let mut last = 0;
    loop {
        let mut tx = owner.tenant_tx(scope, "journal.export").await?;
        let Some((seal, lines)) = lynerrum_journal::export_seal(&mut tx, last).await? else {
            break;
        };
        drop(tx);
        file.write_all(lines.as_bytes())?;
        last = seal;
    }
    file.sync_all()?;
    Ok(())
}

fn report(summary: &Summary) -> Result<(), Box<dyn Error>> {
    if !summary.findings.is_empty() {
        let list: Vec<String> = summary.findings.iter().map(ToString::to_string).collect();
        return Err(format!("the journal was altered:\n  {}", list.join("\n  ")).into());
    }
    super::print(&format!(
        "The journal is sound: {} events in {} seals",
        summary.events, summary.seals
    ))?;
    if let Some(hash) = &summary.last_hash {
        super::print(&format!("Last seal {hash}"))?;
    }
    Ok(())
}
