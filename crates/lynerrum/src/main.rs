// SPDX-License-Identifier: AGPL-3.0-only
//! The Lynerrum server, its worker and its administration commands.

mod config;
mod console;
mod demo;
mod jobs;
mod mailer;
mod shutdown;
mod verify;
mod worker;

use std::error::Error;
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use lynerrum_db::{Db, Owner, WorkerDb};
use lynerrum_http::{AppState, Connections, Network, PERMISSIONS, Settings, WebFiles};
use lynerrum_identity::{Email, staff};
use lynerrum_kernel::TenantId;
use lynerrum_vault::Vault;
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

use crate::shutdown::Stop;

const APP_CONNECTIONS: u32 = 20;

#[derive(Parser)]
#[command(version, about, after_help = config::HELP)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create or update the database's tables, then check tenants are kept apart
    Migrate,
    /// Manage tenants
    #[command(subcommand)]
    Tenant(TenantCommand),
    /// Manage the web addresses of shops
    #[command(subcommand)]
    Domain(DomainCommand),
    /// Manage API keys
    #[command(subcommand)]
    Key(KeyCommand),
    /// Manage staff. Everything else about them is done in the Desk
    #[command(subcommand)]
    Staff(StaffCommand),
    /// Manage the people who run this installation
    #[command(subcommand)]
    Operator(console::OperatorCommand),
    /// Fill an empty database with two invented shops and print how to use them
    Demo(demo::Args),
    /// Serve the HTTP API
    Serve {
        /// Lynerrum has no TLS: keep it behind a proxy that does
        #[arg(long, default_value = "127.0.0.1:7400")]
        listen: SocketAddr,
        /// Send session cookies over plain HTTP too. For development on one machine
        #[arg(long)]
        insecure_cookies: bool,
        /// A proxy whose X-Forwarded-For is believed, such as 127.0.0.1 or 10.0.0.0/8.
        /// Without it all visitors behind a proxy share one rate limit
        #[arg(long)]
        trusted_proxy: Vec<Network>,
        /// Connections open at once
        #[arg(long, default_value_t = 4096)]
        max_connections: usize,
        /// Answer everybody as fast as possible. For load tests only
        #[arg(long)]
        no_rate_limits: bool,
        /// Directory of the built web interface. Without it, only the API is served
        #[arg(long)]
        web: Option<PathBuf>,
    },
    /// Send mail, return expired holds to stock and delete old records, every 10 seconds
    Worker,
    /// Check that a shop's journal was not altered
    Verify(verify::Args),
}

#[derive(Subcommand)]
enum TenantCommand {
    /// Create a tenant and print its id
    Create {
        /// Lower-case letters, digits and hyphens
        slug: String,
    },
    /// List all tenants: id, name and state
    List,
    /// Close a tenant's shop, keys and sessions at once. Its data stays
    Suspend { slug: String },
    /// Open it again
    Activate { slug: String },
    /// Print the invoices and accounts that the law keeps after a shop was deleted
    Records {
        /// The id of the deleted shop, from the operators' trail
        id: uuid::Uuid,
    },
}

#[derive(Subcommand)]
enum StaffCommand {
    /// Print a link with which somebody takes charge of a shop. Use it for the first
    /// owner, or for one who lost both the password and the authenticator
    Invite {
        /// The tenant whose shop it is
        slug: String,
        email: String,
    },
}

#[derive(Subcommand)]
enum DomainCommand {
    /// Let a tenant's shop answer at a host name
    Add {
        /// The tenant it belongs to
        slug: String,
        /// Such as shop.example.com, in lower case and without a port
        host: String,
    },
    /// List a tenant's host names, the oldest first
    List { slug: String },
    /// Stop answering at a host name
    Remove { slug: String, host: String },
}

#[derive(Subcommand)]
enum KeyCommand {
    /// Create a key and print it. It cannot be shown again
    Create {
        /// The tenant it belongs to
        slug: String,
        /// What it may do, separated by commas
        #[arg(long, required = true, value_delimiter = ',', value_parser = PERMISSIONS)]
        allow: Vec<String>,
        /// What it is for
        #[arg(long, default_value = "")]
        label: String,
    },
    /// List a tenant's keys: id, last four characters, label and permissions
    List { slug: String },
    /// Stop a key at once
    Revoke {
        slug: String,
        /// From `key list`
        id: Uuid,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let filter = EnvFilter::try_from_env("LYNERRUM_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
    match run(cli.command).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("lynerrum: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(command: Command) -> Result<(), Box<dyn Error>> {
    match command {
        Command::Migrate => migrate(&owner().await?).await,
        Command::Tenant(command) => tenants(command, &owner().await?).await,
        Command::Domain(command) => domains(command, &owner().await?).await,
        Command::Key(command) => keys(command, &owner().await?).await,
        Command::Staff(StaffCommand::Invite { slug, email }) => {
            invite(&owner().await?, &slug, &email).await
        }
        Command::Serve {
            listen,
            insecure_cookies,
            trusted_proxy,
            max_connections,
            no_rate_limits,
            web,
        } => {
            let web = match web {
                Some(dir) => Some(Arc::new(WebFiles::load(&dir).map_err(|error| {
                    format!("cannot use the web interface in {}: {error}", dir.display())
                })?)),
                None => None,
            };
            let settings = Settings {
                web,
                secure_cookies: !insecure_cookies,
                trusted_proxies: trusted_proxy,
                rate_limits: !no_rate_limits,
                ..Settings::default()
            };
            let connections = Connections {
                most: max_connections,
                ..Connections::default()
            };
            serve(listen, settings, connections).await
        }
        Command::Operator(command) => console::operator(command).await,
        Command::Demo(args) => demo::run(args).await,
        Command::Verify(args) => verify::run(args).await,
        Command::Worker => {
            let db = WorkerDb::connect(&config::secret("LYNERRUM_WORKER_URL")?).await?;
            let tools = jobs::Tools {
                db,
                vault: vault()?,
                mailer: mailer::Mailer::from_environment()?,
            };
            let stop = Stop::listen()?;
            print("Worker started")?;
            stop.supervise(shutdown::DEADLINE, worker::run(&tools, &stop))
                .await?;
            Ok(())
        }
    }
}

async fn tenants(command: TenantCommand, owner: &Owner) -> Result<(), Box<dyn Error>> {
    match command {
        TenantCommand::Create { slug } => print(&owner.create_tenant(&slug).await?.to_string()),
        TenantCommand::List => {
            for tenant in owner.tenants().await? {
                print(&format!("{}  {}  {}", tenant.id, tenant.slug, tenant.state))?;
            }
            Ok(())
        }
        TenantCommand::Suspend { slug } => {
            owner.set_active(tenant(owner, &slug).await?, false).await?;
            print(&format!("{slug} is suspended"))
        }
        TenantCommand::Activate { slug } => {
            owner.set_active(tenant(owner, &slug).await?, true).await?;
            print(&format!("{slug} is active"))
        }
        TenantCommand::Records { id } => console::records(id).await,
    }
}

async fn domains(command: DomainCommand, owner: &Owner) -> Result<(), Box<dyn Error>> {
    match command {
        DomainCommand::Add { slug, host } => {
            owner.add_domain(tenant(owner, &slug).await?, &host).await?;
            print(&host)
        }
        DomainCommand::List { slug } => {
            for host in owner.domains(tenant(owner, &slug).await?).await? {
                print(&host)?;
            }
            Ok(())
        }
        DomainCommand::Remove { slug, host } => {
            if !owner
                .remove_domain(tenant(owner, &slug).await?, &host)
                .await?
            {
                return Err(format!("{slug} does not answer at {host}").into());
            }
            print(&format!("{host} is removed"))
        }
    }
}

async fn keys(command: KeyCommand, owner: &Owner) -> Result<(), Box<dyn Error>> {
    match command {
        KeyCommand::Create { slug, allow, label } => {
            let tenant = tenant(owner, &slug).await?;
            let allow: Vec<&str> = allow.iter().map(String::as_str).collect();
            print(&owner.create_labelled_key(tenant, &label, &allow).await?)
        }
        KeyCommand::List { slug } => {
            for key in owner.keys(tenant(owner, &slug).await?).await? {
                print(&format!(
                    "{}  ...{}  {}  {}",
                    key.id,
                    key.last_four,
                    if key.label.is_empty() {
                        "-"
                    } else {
                        &key.label
                    },
                    key.permissions.join(",")
                ))?;
            }
            Ok(())
        }
        KeyCommand::Revoke { slug, id } => {
            if !owner.revoke_key(tenant(owner, &slug).await?, id).await? {
                return Err(format!("{slug} has no working key {id}").into());
            }
            print("The key no longer works")
        }
    }
}

/// Prints the invitation instead of mailing it: mail may not be set up yet.
async fn invite(owner: &Owner, slug: &str, email: &str) -> Result<(), Box<dyn Error>> {
    let email = Email::parse(email)?;
    let vault = vault()?;
    let host = owner.domains(tenant(owner, slug).await?).await?;
    let host = host.first().ok_or_else(|| {
        format!("{slug} has no web address yet: run `lynerrum domain add {slug} <host>` first")
    })?;
    let scope = owner.tenant_scope(slug).await?;
    let scope = scope.ok_or_else(|| format!("there is no tenant called {slug}"))?;
    let all: Vec<String> = PERMISSIONS.iter().map(|&p| p.to_owned()).collect();
    let mut tx = owner.tenant_tx(&scope, "staff.invite_owner").await?;
    let token = staff::invite_owner(&mut tx, &vault, &email, &all).await?;
    tx.commit().await?;
    print(&staff::invite_url(&format!("https://{host}"), &token))
}

async fn tenant(owner: &Owner, slug: &str) -> Result<TenantId, Box<dyn Error>> {
    let tenant = owner.tenant_by_slug(slug).await?;
    tenant.ok_or_else(|| format!("there is no tenant called {slug}").into())
}

async fn owner() -> Result<Owner, Box<dyn Error>> {
    Ok(Owner::connect(&config::secret("LYNERRUM_OWNER_URL")?).await?)
}

fn vault() -> Result<Vault, Box<dyn Error>> {
    Ok(Vault::from_hex(&config::secret("LYNERRUM_MASTER_KEY")?)?)
}

async fn migrate(owner: &Owner) -> Result<(), Box<dyn Error>> {
    owner.migrate().await?;
    let findings = owner.audit().await?;
    if findings.is_empty() {
        return print("The database is up to date");
    }
    let list = findings.join("\n  ");
    Err(format!("tenants are not safely kept apart:\n  {list}").into())
}

async fn serve(
    listen: SocketAddr,
    mut settings: Settings,
    connections: Connections,
) -> Result<(), Box<dyn Error>> {
    let db = Db::connect(&config::secret("LYNERRUM_APP_URL")?, APP_CONNECTIONS).await?;
    if !settings.rate_limits {
        tracing::warn!("rate limits are off: never do this in public");
    }
    settings.console = console::settings().await?.map(Arc::new);
    let state = AppState::new(db, vault()?, settings);
    let listener = tokio::net::TcpListener::bind(listen).await?;
    let stop = Stop::listen()?;
    if !listen.ip().is_loopback() {
        tracing::warn!(%listen, "others can reach this address, and Lynerrum has no TLS");
    }
    print(&format!("Listening on http://{}", listener.local_addr()?))?;
    let work = lynerrum_http::serve(listener, state, connections, stop.wait());
    stop.supervise(shutdown::DEADLINE, work).await?;
    Ok(())
}

/// Results go to standard output; the log goes to standard error.
fn print(line: &str) -> Result<(), Box<dyn Error>> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()?;
    Ok(())
}
