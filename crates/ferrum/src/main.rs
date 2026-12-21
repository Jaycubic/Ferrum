// SPDX-License-Identifier: AGPL-3.0-only
//! The Ferrum server, its worker and its administration commands.

mod config;
mod shutdown;
mod worker;

use std::error::Error;
use std::io::Write as _;
use std::net::SocketAddr;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use ferrum_db::{Db, Owner, WorkerDb};
use tracing_subscriber::EnvFilter;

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
    /// Manage API keys
    #[command(subcommand)]
    Key(KeyCommand),
    /// Serve the HTTP API
    Serve {
        /// Ferrum has no TLS and no rate limits yet: keep it behind a proxy that does
        #[arg(long, default_value = "127.0.0.1:7400")]
        listen: SocketAddr,
    },
    /// Return expired holds to stock and delete old records, every 10 seconds
    Worker,
}

#[derive(Subcommand)]
enum TenantCommand {
    /// Create a tenant and print its id
    Create {
        /// Lower-case letters, digits and hyphens
        slug: String,
    },
}

#[derive(Subcommand)]
enum KeyCommand {
    /// Create a key and print it. It cannot be shown again
    Create {
        /// The tenant it belongs to
        slug: String,
        /// What it may do, separated by commas
        #[arg(long, required = true, value_delimiter = ',', value_parser = ferrum_http::PERMISSIONS)]
        allow: Vec<String>,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let filter = EnvFilter::try_from_env("FERRUM_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
    match run(cli.command).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("ferrum: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(command: Command) -> Result<(), Box<dyn Error>> {
    match command {
        Command::Migrate => migrate(&owner().await?).await,
        Command::Tenant(TenantCommand::Create { slug }) => {
            print(&owner().await?.create_tenant(&slug).await?.to_string())
        }
        Command::Key(KeyCommand::Create { slug, allow }) => {
            let owner = owner().await?;
            let Some(tenant) = owner.tenant_by_slug(&slug).await? else {
                return Err(format!("there is no tenant called {slug}").into());
            };
            let allow: Vec<&str> = allow.iter().map(String::as_str).collect();
            print(&owner.create_key(tenant, &allow).await?)
        }
        Command::Serve { listen } => serve(listen).await,
        Command::Worker => {
            let db = WorkerDb::connect(&config::url("FERRUM_WORKER_URL")?).await?;
            let stop = shutdown::signal()?;
            print("Worker started")?;
            worker::run(&db, stop).await;
            Ok(())
        }
    }
}

async fn owner() -> Result<Owner, Box<dyn Error>> {
    Ok(Owner::connect(&config::url("FERRUM_OWNER_URL")?).await?)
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

async fn serve(listen: SocketAddr) -> Result<(), Box<dyn Error>> {
    let db = Db::connect(&config::url("FERRUM_APP_URL")?, APP_CONNECTIONS).await?;
    let listener = tokio::net::TcpListener::bind(listen).await?;
    let stop = shutdown::signal()?;
    if !listen.ip().is_loopback() {
        tracing::warn!(%listen, "others can reach this address, and Ferrum has no TLS or rate limits yet");
    }
    print(&format!("Listening on http://{}", listener.local_addr()?))?;
    axum::serve(listener, ferrum_http::router(db))
        .with_graceful_shutdown(stop)
        .await?;
    Ok(())
}

/// Results go to standard output; the log goes to standard error.
fn print(line: &str) -> Result<(), Box<dyn Error>> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()?;
    Ok(())
}
