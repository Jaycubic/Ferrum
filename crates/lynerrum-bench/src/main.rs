// SPDX-License-Identifier: AGPL-3.0-only
//! Compares three ways to reserve one unit of one popular product.
//!
//! ```sh
//! LYNERRUM_TEST_BENCH=1 scripts/test-db.sh \
//!     cargo run --release -p lynerrum-bench -- --buyers 200 --seconds 5 --rounds 3
//! ```

mod report;
mod strategy;

use std::error::Error;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::Parser;
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_db::{Db, TenantScope};
use lynerrum_kernel::{LocationId, Qty, VariantId};
use tokio::task::JoinSet;
use uuid::Uuid;

use report::{Report, Round};
use strategy::Strategy;

/// More than any strategy can sell in a round.
const AMPLE: u32 = Qty::MAX;
/// Half of what 200 buyers want, to check for overselling when stock runs out.
const SCARCE: u32 = 100;

type Failure = Box<dyn Error + Send + Sync>;
type Product = (VariantId, LocationId);

#[derive(Parser)]
struct Args {
    /// Buyers asking at the same time.
    #[arg(long, default_value_t = 200)]
    buyers: u32,
    /// Length of each round.
    #[arg(long, default_value_t = 5)]
    seconds: u64,
    /// Rounds for each strategy.
    #[arg(long, default_value_t = 3)]
    rounds: usize,
}

#[tokio::main]
async fn main() -> Result<ExitCode, Failure> {
    let args = Args::parse();
    let t = test_support::fresh().await;
    sqlx::raw_sql(include_str!("alternatives.sql"))
        .execute(t.owner.pool())
        .await?;
    let scope = t.tenant("bench").await;

    // A short unrecorded pass, so that no strategy pays for a cold start.
    for strategy in Strategy::ALL {
        measure(
            &t,
            &scope,
            strategy,
            args.buyers,
            Duration::from_millis(500),
        )
        .await?;
    }

    println!("round strategy  per-second  p50-ms  p99-ms  errors");
    let mut report = Report { rounds: Vec::new() };
    for n in 0..args.rounds {
        for i in 0..Strategy::ALL.len() {
            // Start each round with a different strategy.
            let strategy = Strategy::ALL[(n + i) % Strategy::ALL.len()];
            let length = Duration::from_secs(args.seconds);
            let round = measure(&t, &scope, strategy, args.buyers, length).await?;
            println!(
                "{:>5} {:<8} {:>11} {:>7} {:>7} {:>7}",
                n + 1,
                strategy.name(),
                round.per_second(),
                millis(round.percentile(50)),
                millis(round.percentile(99)),
                round.errors
            );
            report.rounds.push(round);
        }
    }
    println!("\nselling out: {} buyers, {SCARCE} units", args.buyers);
    let mut scarce = Report { rounds: Vec::new() };
    for strategy in Strategy::ALL {
        let round = sell_out(&t, &scope, strategy, args.buyers).await?;
        println!("{:<8} sold {}", strategy.name(), round.reserved);
        scarce.rounds.push(round);
    }

    println!("\nmedian of {} rounds, {} buyers", args.rounds, args.buyers);
    println!("strategy  per-second  p50-ms  p99-ms  errors  oversold");
    for strategy in Strategy::ALL {
        let name = strategy.name();
        println!(
            "{:<8} {:>11} {:>7} {:>7} {:>7} {:>9}",
            name,
            report.per_second(name),
            millis(report.percentile(name, 50)),
            millis(report.percentile(name, 99)),
            report.errors(name) + scarce.errors(name),
            report.oversold(name) + scarce.oversold(name),
        );
    }
    Ok(ExitCode::from(report.exit_code().max(scarce.exit_code())))
}

fn millis(us: u64) -> String {
    format!("{}.{}", us / 1_000, us % 1_000 / 100)
}

/// A new product with this much stock.
async fn product(
    t: &TestDb,
    scope: &TenantScope,
    strategy: Strategy,
    stock: u32,
) -> Result<Product, Failure> {
    let product = (VariantId(Uuid::now_v7()), LocationId(Uuid::now_v7()));
    let qty = Qty::new(stock).ok_or("stock out of range")?;
    let mut tx = t.db.tenant_tx(scope, "bench.stock").await?;
    strategy.stock(&mut tx, product, qty).await?;
    tx.commit().await?;
    // Fresh statistics, so that each round starts with a sensible query plan.
    sqlx::raw_sql(
        "ANALYZE stock.pool, stock.unit, stock.hold, stock.hold_line,
                 bench.counter, bench.counter_line, bench.stripe, bench.stripe_line",
    )
    .execute(t.owner.pool())
    .await?;
    Ok(product)
}

/// Buys one unit in a transaction of its own.
async fn buy(
    db: &Db,
    scope: &TenantScope,
    strategy: Strategy,
    product: Product,
) -> Result<bool, Failure> {
    let mut tx = db.tenant_tx(scope, "bench.reserve").await?;
    let bought = strategy.take(&mut tx, product).await?;
    if bought {
        tx.commit().await?;
    }
    Ok(bought)
}

struct Tally {
    latencies_us: Vec<u64>,
    errors: u64,
}

async fn measure(
    t: &TestDb,
    scope: &TenantScope,
    strategy: Strategy,
    buyers: u32,
    length: Duration,
) -> Result<Round, Failure> {
    let product = product(t, scope, strategy, AMPLE).await?;
    let start = Instant::now();
    let mut tasks = JoinSet::new();
    for _ in 0..buyers {
        let (db, scope) = (t.db.clone(), scope.clone());
        tasks.spawn(async move {
            let mut tally = Tally {
                latencies_us: Vec::new(),
                errors: 0,
            };
            while start.elapsed() < length {
                let asked = Instant::now();
                match buy(&db, &scope, strategy, product).await {
                    Ok(true) => tally
                        .latencies_us
                        .push(u64::try_from(asked.elapsed().as_micros()).unwrap_or(u64::MAX)),
                    // There is plenty, so "out of stock" is a mistake too.
                    Ok(false) => tally.errors += 1,
                    Err(error) => {
                        if tally.errors == 0 {
                            eprintln!("{}: {error}", strategy.name());
                        }
                        tally.errors += 1;
                    }
                }
            }
            tally
        });
    }
    let tallies = tasks.join_all().await;
    let millis = u64::try_from(start.elapsed().as_millis())?;
    round(t, scope, strategy, product, AMPLE, tallies, millis).await
}

/// Each buyer tries once, for fewer units than there are buyers.
async fn sell_out(
    t: &TestDb,
    scope: &TenantScope,
    strategy: Strategy,
    buyers: u32,
) -> Result<Round, Failure> {
    let product = product(t, scope, strategy, SCARCE).await?;
    let start = Instant::now();
    let mut tasks = JoinSet::new();
    for _ in 0..buyers {
        let (db, scope) = (t.db.clone(), scope.clone());
        tasks.spawn(async move {
            let result = buy(&db, &scope, strategy, product).await;
            Tally {
                latencies_us: vec![0; usize::from(matches!(result, Ok(true)))],
                errors: u64::from(result.is_err()),
            }
        });
    }
    let tallies = tasks.join_all().await;
    let millis = u64::try_from(start.elapsed().as_millis())?;
    round(t, scope, strategy, product, SCARCE, tallies, millis).await
}

async fn round(
    t: &TestDb,
    scope: &TenantScope,
    strategy: Strategy,
    product: Product,
    stock: u32,
    tallies: Vec<Tally>,
    millis: u64,
) -> Result<Round, Failure> {
    let mut tx = t.db.tenant_tx(scope, "bench.count").await?;
    let recorded = u64::try_from(strategy.held(&mut tx, product).await?)?;
    let errors = tallies.iter().map(|t| t.errors).sum();
    let latencies_us: Vec<u64> = tallies.into_iter().flat_map(|t| t.latencies_us).collect();
    Ok(Round {
        strategy: strategy.name(),
        millis,
        reserved: recorded.max(latencies_us.len() as u64),
        latencies_us,
        errors,
        stock: u64::from(stock),
    })
}
