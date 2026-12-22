// SPDX-License-Identifier: AGPL-3.0-only
//! The operator's console: its settings, and the commands that make operators.

use std::error::Error;

use clap::Subcommand;
use lynerrum_db::ConsoleDb;
use lynerrum_http::Console;
use lynerrum_identity::Email;
use lynerrum_tenancy::{TenancyError, erase, operator};

use crate::{config, owner, print, vault};

const CLOSING_DAYS: i32 = 30;

#[derive(Subcommand)]
pub enum OperatorCommand {
    /// Make an operator and print a link that works once, for a day
    Create { email: String },
    /// Take the password and the authenticator away, and print a new link
    Reset { email: String },
    /// Lock an operator out at once
    Remove { email: String },
}

fn hosts() -> Result<Vec<String>, String> {
    let Some(text) = config::setting("LYNERRUM_CONSOLE_HOSTS")? else {
        return Ok(Vec::new());
    };
    let hosts: Vec<String> = text
        .split(',')
        .map(|host| host.trim().to_ascii_lowercase())
        .filter(|host| !host.is_empty())
        .collect();
    if hosts.iter().any(|host| host.contains(['/', ':', ' '])) {
        return Err(
            "LYNERRUM_CONSOLE_HOSTS takes names such as console.example.com, \
                    without a scheme or a port"
                .into(),
        );
    }
    Ok(hosts)
}

/// `None` if the console is off.
pub async fn settings() -> Result<Option<Console>, Box<dyn Error>> {
    let hosts = hosts()?;
    if hosts.is_empty() {
        return Ok(None);
    }
    let sign_up = match config::setting("LYNERRUM_SIGN_UP")?.as_deref() {
        None | Some("off") => false,
        Some("on") => true,
        Some(_) => return Err("LYNERRUM_SIGN_UP must be `on` or `off`".into()),
    };
    let shop_domain =
        config::setting("LYNERRUM_SHOP_DOMAIN")?.map(|name| name.to_ascii_lowercase());
    if sign_up && shop_domain.is_none() {
        return Err("LYNERRUM_SIGN_UP needs LYNERRUM_SHOP_DOMAIN".into());
    }
    let grace_days = match config::setting("LYNERRUM_CLOSING_DAYS")? {
        None => CLOSING_DAYS,
        Some(days) => days
            .parse()
            .ok()
            .filter(|days| (7..=365).contains(days))
            .ok_or("LYNERRUM_CLOSING_DAYS must be from 7 to 365")?,
    };
    Ok(Some(Console {
        db: ConsoleDb::connect(&config::secret("LYNERRUM_CONSOLE_URL")?).await?,
        hosts,
        shop_domain,
        sign_up,
        grace_days,
        dns: lynerrum_tenancy::dns::Lookup::default(),
    }))
}

pub async fn operator(command: OperatorCommand) -> Result<(), Box<dyn Error>> {
    let owner = owner().await?;
    let vault = vault()?;
    let mut tx = owner.platform_tx().await?;
    let link = match command {
        OperatorCommand::Remove { email } => {
            let email = Email::parse(&email)?;
            operator::remove(&mut tx, &vault, &email)
                .await
                .map_err(explain)?;
            tx.commit().await?;
            return print("The operator is locked out");
        }
        // Without a host there would be nowhere to open the link.
        _ if hosts()?.is_empty() => return Err("set LYNERRUM_CONSOLE_HOSTS first".into()),
        OperatorCommand::Create { email } => {
            operator::create(&mut tx, &vault, &Email::parse(&email)?).await
        }
        OperatorCommand::Reset { email } => {
            operator::reset(&mut tx, &vault, &Email::parse(&email)?).await
        }
    };
    let token = link.map_err(explain)?;
    tx.commit().await?;
    let hosts = hosts()?;
    let host = hosts.first().map(String::as_str).unwrap_or_default();
    print(&format!(
        "https://{host}/operator/invite/{}",
        token.as_str()
    ))
}

fn explain(error: TenancyError) -> Box<dyn Error> {
    match error {
        TenancyError::Unknown => "there is no such operator".into(),
        TenancyError::OperatorExists => {
            "this operator exists. Use `operator reset` if they cannot sign in".into()
        }
        other => other.into(),
    }
}

/// Prints what is kept of a deleted shop as NDJSON, and leaves a line in the trail.
pub async fn records(shop: uuid::Uuid) -> Result<(), Box<dyn Error>> {
    const PAGE: i64 = 500;
    let owner = owner().await?;
    let vault = vault()?;
    let mut tx = owner.platform_tx().await?;
    let mut page = erase::kept(&mut tx, &vault, shop, 0, PAGE).await?;
    if page.is_empty() {
        return Err("nothing is kept of a shop with this id".into());
    }
    erase::note_reading(&mut tx, shop).await?;
    tx.commit().await?;
    while let Some(last) = page.last().map(|kept| kept.id) {
        for kept in &page {
            print(&kept.line.to_string())?;
        }
        let mut tx = owner.platform_tx().await?;
        page = erase::kept(&mut tx, &vault, shop, last, PAGE).await?;
    }
    Ok(())
}
