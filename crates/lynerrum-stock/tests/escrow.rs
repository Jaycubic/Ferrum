// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use lynerrum_db::TenantScope;
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_kernel::{HoldId, LocationId, Qty, VariantId};
use lynerrum_stock::{
    Level, Line, StockError, claim, expire_due, hold_expiry, level, receive, release, reserve,
};
use uuid::Uuid;

const TTL: Duration = Duration::from_secs(600);

struct Shop {
    t: TestDb,
    scope: TenantScope,
    location: LocationId,
}

impl Shop {
    async fn open() -> Self {
        let t = test_support::fresh().await;
        let scope = t.tenant("a").await;
        Self {
            t,
            scope,
            location: LocationId(Uuid::now_v7()),
        }
    }

    fn line(&self, variant: VariantId, qty: u32) -> Line {
        Line {
            variant,
            location: self.location,
            qty: Qty::new(qty).unwrap(),
        }
    }

    /// A product with this much stock.
    async fn stocked(&self, qty: u32) -> VariantId {
        let variant = VariantId(Uuid::now_v7());
        let mut tx = self.t.db.tenant_tx(&self.scope, "test").await.unwrap();
        receive(&mut tx, self.line(variant, qty)).await.unwrap();
        tx.commit().await.unwrap();
        variant
    }

    async fn reserve(&self, lines: &[Line], ttl: Duration) -> Result<HoldId, StockError> {
        let mut tx = self.t.db.tenant_tx(&self.scope, "test").await.unwrap();
        let hold = reserve(&mut tx, lines, ttl).await?;
        tx.commit().await.unwrap();
        Ok(hold)
    }

    async fn claim(&self, hold: HoldId) -> Result<(), StockError> {
        let mut tx = self.t.db.tenant_tx(&self.scope, "test").await.unwrap();
        claim(&mut tx, hold).await?;
        tx.commit().await.unwrap();
        Ok(())
    }

    async fn release(&self, hold: HoldId) -> Result<(), StockError> {
        let mut tx = self.t.db.tenant_tx(&self.scope, "test").await.unwrap();
        release(&mut tx, hold).await?;
        tx.commit().await.unwrap();
        Ok(())
    }

    async fn expire(&self, limit: i64) -> u64 {
        let mut tx = self.t.worker.tenant_tx(&self.scope, "test").await.unwrap();
        let n = expire_due(&mut tx, limit).await.unwrap();
        tx.commit().await.unwrap();
        n
    }

    async fn level(&self, variant: VariantId) -> Level {
        let mut tx = self.t.db.tenant_tx(&self.scope, "test").await.unwrap();
        level(&mut tx, variant, self.location).await.unwrap()
    }
}

fn levels(received: i64, available: i64, held: i64, sold: i64) -> Level {
    Level {
        received,
        available,
        held,
        sold,
    }
}

#[tokio::test]
async fn receive_reserve_claim_adds_up() {
    let shop = Shop::open().await;
    let v = shop.stocked(10).await;
    let hold = shop.reserve(&[shop.line(v, 3)], TTL).await.unwrap();
    assert_eq!(shop.level(v).await, levels(10, 7, 3, 0));
    shop.claim(hold).await.unwrap();
    assert_eq!(shop.level(v).await, levels(10, 7, 0, 3));
}

#[tokio::test]
async fn receiving_again_adds_to_the_level() {
    let shop = Shop::open().await;
    let v = shop.stocked(10).await;
    let mut tx = shop.t.db.tenant_tx(&shop.scope, "test").await.unwrap();
    let after = receive(&mut tx, shop.line(v, 7)).await.unwrap();
    assert_eq!(after, levels(17, 17, 0, 0));
}

#[tokio::test]
async fn release_and_expiry_return_stock() {
    let shop = Shop::open().await;
    let v = shop.stocked(10).await;
    let released = shop.reserve(&[shop.line(v, 3)], TTL).await.unwrap();
    shop.reserve(&[shop.line(v, 4)], Duration::ZERO)
        .await
        .unwrap();
    shop.reserve(&[shop.line(v, 1)], TTL).await.unwrap();
    assert_eq!(shop.level(v).await, levels(10, 2, 8, 0));

    shop.release(released).await.unwrap();
    assert_eq!(shop.level(v).await, levels(10, 5, 5, 0));

    assert_eq!(shop.expire(100).await, 1);
    assert_eq!(shop.level(v).await, levels(10, 9, 1, 0));
    assert_eq!(shop.expire(100).await, 0);
}

#[tokio::test]
async fn expiry_respects_its_limit() {
    let shop = Shop::open().await;
    let v = shop.stocked(10).await;
    for _ in 0..3 {
        shop.reserve(&[shop.line(v, 1)], Duration::ZERO)
            .await
            .unwrap();
    }
    assert_eq!(shop.expire(2).await, 2);
    assert_eq!(shop.expire(2).await, 1);
    assert_eq!(shop.level(v).await, levels(10, 10, 0, 0));
}

#[tokio::test]
async fn gathers_scattered_units() {
    let shop = Shop::open().await;
    let v = shop.stocked(8).await;
    shop.reserve(&[shop.line(v, 3)], TTL).await.unwrap();
    assert_eq!(shop.level(v).await, levels(8, 5, 3, 0));
}

#[tokio::test]
async fn repeated_product_is_merged() {
    let shop = Shop::open().await;
    let v = shop.stocked(5).await;
    let hold = shop
        .reserve(&[shop.line(v, 2), shop.line(v, 3)], TTL)
        .await
        .unwrap();
    assert_eq!(shop.level(v).await, levels(5, 0, 5, 0));
    shop.claim(hold).await.unwrap();
    assert_eq!(shop.level(v).await, levels(5, 0, 0, 5));
}

#[tokio::test]
async fn one_short_line_keeps_nothing() {
    let shop = Shop::open().await;
    let first = shop.stocked(5).await;
    let second = shop.stocked(1).await;
    let error = shop
        .reserve(&[shop.line(first, 2), shop.line(second, 2)], TTL)
        .await
        .unwrap_err();
    let StockError::OutOfStock { variant, location } = error else {
        panic!("{error:?}");
    };
    assert_eq!((variant, location), (second, shop.location));
    assert_eq!(shop.level(first).await, levels(5, 5, 0, 0));
}

#[tokio::test]
async fn a_product_never_received_is_out_of_stock() {
    let shop = Shop::open().await;
    let v = VariantId(Uuid::now_v7());
    assert!(matches!(
        shop.reserve(&[shop.line(v, 1)], TTL).await,
        Err(StockError::OutOfStock { .. })
    ));
    assert_eq!(shop.level(v).await, levels(0, 0, 0, 0));
}

#[tokio::test]
async fn claim_and_release_are_repeatable() {
    let shop = Shop::open().await;
    let v = shop.stocked(10).await;
    let claimed = shop.reserve(&[shop.line(v, 1)], TTL).await.unwrap();
    shop.claim(claimed).await.unwrap();
    shop.claim(claimed).await.unwrap();
    assert!(matches!(
        shop.release(claimed).await,
        Err(StockError::HoldClosed)
    ));

    let released = shop.reserve(&[shop.line(v, 1)], TTL).await.unwrap();
    shop.release(released).await.unwrap();
    shop.release(released).await.unwrap();
    assert!(matches!(
        shop.claim(released).await,
        Err(StockError::HoldClosed)
    ));
    assert_eq!(shop.level(v).await, levels(10, 9, 0, 1));
}

#[tokio::test]
async fn expired_hold_cannot_be_claimed() {
    let shop = Shop::open().await;
    let v = shop.stocked(1).await;
    let hold = shop
        .reserve(&[shop.line(v, 1)], Duration::ZERO)
        .await
        .unwrap();
    // Both before and after the worker returns the stock.
    assert!(matches!(
        shop.claim(hold).await,
        Err(StockError::HoldExpired)
    ));
    assert_eq!(shop.expire(100).await, 1);
    assert!(matches!(
        shop.claim(hold).await,
        Err(StockError::HoldExpired)
    ));
    assert_eq!(shop.level(v).await, levels(1, 1, 0, 0));
}

#[tokio::test]
async fn another_tenants_hold_is_unknown() {
    let shop = Shop::open().await;
    let v = shop.stocked(1).await;
    let hold = shop.reserve(&[shop.line(v, 1)], TTL).await.unwrap();

    let other = shop.t.tenant("b").await;
    let mut tx = shop.t.db.tenant_tx(&other, "test").await.unwrap();
    assert!(matches!(
        claim(&mut tx, hold).await,
        Err(StockError::UnknownHold)
    ));
    assert!(matches!(
        release(&mut tx, hold).await,
        Err(StockError::UnknownHold)
    ));
    assert!(matches!(
        hold_expiry(&mut tx, hold).await,
        Err(StockError::UnknownHold)
    ));
    let seen = level(&mut tx, v, shop.location).await.unwrap();
    assert_eq!(seen, levels(0, 0, 0, 0));
}

#[tokio::test]
async fn hold_expiry_is_the_ttl_from_now() {
    let shop = Shop::open().await;
    let v = shop.stocked(1).await;
    let hold = shop.reserve(&[shop.line(v, 1)], TTL).await.unwrap();
    let mut tx = shop.t.db.tenant_tx(&shop.scope, "test").await.unwrap();
    let left = hold_expiry(&mut tx, hold).await.unwrap() - time::OffsetDateTime::now_utc();
    assert!((590..=601).contains(&left.whole_seconds()), "{left}");
}

#[tokio::test]
async fn cart_limits() {
    let shop = Shop::open().await;
    let v = shop.stocked(500).await;
    assert!(matches!(
        shop.reserve(&[], TTL).await,
        Err(StockError::EmptyCart)
    ));
    assert!(matches!(
        shop.reserve(&vec![shop.line(v, 1); 201], TTL).await,
        Err(StockError::TooManyLines)
    ));
    shop.reserve(&vec![shop.line(v, 1); 200], TTL)
        .await
        .unwrap();
    assert_eq!(shop.level(v).await, levels(500, 300, 200, 0));
}

/// A million units must not mean a million rows.
#[tokio::test]
async fn wholesale_quantity_makes_few_rows() {
    let shop = Shop::open().await;
    let v = shop.stocked(Qty::MAX).await;
    shop.reserve(&[shop.line(v, 1)], TTL).await.unwrap();
    let hold = shop
        .reserve(&[shop.line(v, Qty::MAX - 1)], TTL)
        .await
        .unwrap();
    assert_eq!(shop.level(v).await, levels(1_000_000, 0, 1_000_000, 0));

    let mut tx = shop.t.db.tenant_tx(&shop.scope, "test").await.unwrap();
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM stock.unit")
        .fetch_one(tx.conn())
        .await
        .unwrap();
    drop(tx);
    assert_eq!(rows, 1_000);

    shop.claim(hold).await.unwrap();
    assert_eq!(shop.level(v).await, levels(1_000_000, 0, 1, 999_999));
}
