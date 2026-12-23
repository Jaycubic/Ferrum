// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;

use lynerrum_db::TenantScope;
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_identity::{CustomerId, Email, customer};
use lynerrum_reviews::{Decision, FullReview, NewReview, Reason, ReviewError, State};
use lynerrum_vault::Vault;
use tokio::task::JoinSet;
use uuid::Uuid;

fn vault() -> Vault {
    Vault::from_hex(&"5a".repeat(32)).unwrap()
}

async fn buyer(t: &TestDb, scope: &TenantScope, n: usize) -> CustomerId {
    let mut tx = t.db.tenant_tx(scope, "test").await.unwrap();
    let email = Email::parse(&format!("buyer{n}@example.test")).unwrap();
    let id = customer::find_or_create(&mut tx, &vault(), &email, "Asha Rao")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn write(
    t: &TestDb,
    scope: &TenantScope,
    who: CustomerId,
    product: Uuid,
    rating: i16,
) -> Result<FullReview, ReviewError> {
    let mut tx = t.db.tenant_tx(scope, "test").await?;
    let new = NewReview {
        product,
        order: Uuid::now_v7(),
        rating,
        title: "Good <b>".into(),
        text: "It lasts.".into(),
    };
    let review = lynerrum_reviews::add(&mut tx, &vault(), who, "Asha Rao", &new).await?;
    tx.commit().await?;
    Ok(review)
}

async fn decide(
    t: &TestDb,
    scope: &TenantScope,
    id: Uuid,
    decision: Decision,
) -> Result<FullReview, ReviewError> {
    let mut tx = t.db.tenant_tx(scope, "test").await?;
    let vault = vault();
    let done = lynerrum_reviews::decide(
        &mut tx,
        &vault,
        id,
        decision,
        None,
        "staff:0194d5e6-7a00-7000-8000-000000000001",
    )
    .await?;
    tx.commit().await?;
    Ok(done)
}

async fn rating(t: &TestDb, scope: &TenantScope, product: Uuid) -> Option<(i64, i64)> {
    let mut tx = t.db.tenant_tx(scope, "test").await.unwrap();
    let all = lynerrum_reviews::ratings(&mut tx, &[product])
        .await
        .unwrap();
    all.get(&product).map(|r| (r.average_tenths, r.count))
}

#[tokio::test]
async fn a_review_counts_only_while_it_is_shown() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let (who, product) = (buyer(&t, &a, 0).await, Uuid::now_v7());
    let review = write(&t, &a, who, product, 4).await.unwrap();
    assert_eq!(review.state, "pending");
    assert_eq!(review.review.author, "Asha R.");
    assert_eq!(rating(&t, &a, product).await, None);
    let id = review.review.id;
    decide(&t, &a, id, Decision::Publish).await.unwrap();
    decide(&t, &a, id, Decision::Publish).await.unwrap();
    assert_eq!(rating(&t, &a, product).await, Some((40, 1)));

    decide(&t, &a, id, Decision::Hide(Reason::Spam))
        .await
        .unwrap();
    assert_eq!(rating(&t, &a, product).await, None);
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    let shown = lynerrum_reviews::published(&mut tx, &vault(), product, None, 9).await;
    assert!(shown.unwrap().is_empty());
    // Its writer sees that it is hidden, and why.
    let mine = lynerrum_reviews::of_customer(&mut tx, &vault(), who)
        .await
        .unwrap();
    assert_eq!(mine[0].state, "rejected");
    assert_eq!(mine[0].reason.as_deref(), Some("spam"));
    // Two decisions are in the journal; the repeated one is not.
    let kinds: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM journal.event WHERE tenant_id = $1 AND kind LIKE 'review.%' ORDER BY at",
    )
    .bind(a.tenant().0)
    .fetch_all(tx.conn())
    .await
    .unwrap();
    assert_eq!(kinds, ["review.published", "review.hidden"]);
}

#[tokio::test]
async fn one_review_for_each_product_and_customer() {
    let t = Arc::new(test_support::fresh().await);
    let a = Arc::new(t.tenant("a").await);
    let (who, product) = (buyer(&t, &a, 0).await, Uuid::now_v7());
    let mut all = JoinSet::new();
    for _ in 0..10 {
        let (t, a) = (t.clone(), a.clone());
        all.spawn(async move { write(&t, &a, who, product, 5).await.is_ok() });
    }
    let made = all.join_all().await.into_iter().filter(|ok| *ok).count();
    assert_eq!(made, 1);
    write(&t, &a, who, Uuid::now_v7(), 5).await.unwrap();
}

#[tokio::test]
async fn the_average_is_right_after_parallel_decisions() {
    let t = Arc::new(test_support::fresh().await);
    let a = Arc::new(t.tenant("a").await);
    let product = Uuid::now_v7();
    let mut reviews = Vec::new();
    for n in 0..12 {
        let who = buyer(&t, &a, n).await;
        let stars = i16::try_from(n % 5 + 1).unwrap();
        reviews.push(write(&t, &a, who, product, stars).await.unwrap().review);
    }
    let mut all = JoinSet::new();
    for review in &reviews {
        for decision in [
            Decision::Publish,
            Decision::Hide(Reason::OffTopic),
            Decision::Publish,
        ] {
            let (t, a, id) = (t.clone(), a.clone(), review.id);
            all.spawn(async move { decide(&t, &a, id, decision).await.is_ok() });
        }
    }
    all.join_all().await;
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    let truth: (i64, i64) = sqlx::query_as(
        "SELECT count(*), COALESCE(sum(rating), 0)::bigint FROM reviews.review
         WHERE tenant_id = $1 AND state = 'published'",
    )
    .bind(a.tenant().0)
    .fetch_one(tx.conn())
    .await
    .unwrap();
    let tally: (i64, i64) =
        sqlx::query_as("SELECT count, stars FROM reviews.tally WHERE tenant_id = $1")
            .bind(a.tenant().0)
            .fetch_one(tx.conn())
            .await
            .unwrap();
    assert_eq!(tally, truth);
}

#[tokio::test]
async fn no_role_of_the_server_can_change_what_a_buyer_wrote() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let who = buyer(&t, &a, 0).await;
    write(&t, &a, who, Uuid::now_v7(), 1).await.unwrap();
    for column in [
        "rating = 5",
        "title = 'x'",
        "body = 'x'",
        "sealed_author = 'x'",
    ] {
        let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
        let sql = format!("UPDATE reviews.review SET {column}");
        let error = sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(tx.conn())
            .await
            .unwrap_err();
        let code = error.as_database_error().unwrap().code().unwrap();
        assert_eq!(code, "42501", "{column}");
    }
}

#[tokio::test]
async fn another_shop_sees_and_changes_no_review() {
    let t = test_support::fresh().await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    let (who, product) = (buyer(&t, &a, 0).await, Uuid::now_v7());
    let id = write(&t, &a, who, product, 5).await.unwrap().review.id;
    decide(&t, &a, id, Decision::Publish).await.unwrap();
    let refused = decide(&t, &b, id, Decision::Hide(Reason::Spam)).await;
    assert!(matches!(refused, Err(ReviewError::Unknown)));
    assert_eq!(rating(&t, &b, product).await, None);
    let mut tx = t.db.tenant_tx(&b, "test").await.unwrap();
    let vault = vault();
    let list = lynerrum_reviews::list(&mut tx, &vault, Some(State::Published), None, 9).await;
    assert!(list.unwrap().is_empty());
    let shown = lynerrum_reviews::published(&mut tx, &vault, product, None, 9).await;
    assert!(shown.unwrap().is_empty());
    assert_eq!(
        lynerrum_reviews::erase_customer(&mut tx, who)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn a_forgotten_customer_leaves_the_average_right() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let (one, two, product) = (
        buyer(&t, &a, 1).await,
        buyer(&t, &a, 2).await,
        Uuid::now_v7(),
    );
    for (who, stars) in [(one, 1), (two, 5)] {
        let review = write(&t, &a, who, product, stars).await.unwrap().review;
        decide(&t, &a, review.id, Decision::Publish).await.unwrap();
    }
    assert_eq!(rating(&t, &a, product).await, Some((30, 2)));
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    assert_eq!(
        lynerrum_reviews::erase_customer(&mut tx, one)
            .await
            .unwrap(),
        1
    );
    tx.commit().await.unwrap();
    assert_eq!(rating(&t, &a, product).await, Some((50, 1)));
}

#[tokio::test]
async fn bad_input_is_refused() {
    let t = test_support::fresh().await;
    let a = t.tenant("a").await;
    let who = buyer(&t, &a, 0).await;
    for stars in [0, 6, -1] {
        let refused = write(&t, &a, who, Uuid::now_v7(), stars).await;
        assert!(matches!(refused, Err(ReviewError::Invalid(_))), "{stars}");
    }
}

#[tokio::test]
async fn each_product_has_one_supplier_in_its_own_shop() {
    let t = test_support::fresh().await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    let (one, two) = (Uuid::now_v7(), Uuid::now_v7());
    let goods = [Uuid::now_v7(), Uuid::now_v7()];
    let set = async |scope: &TenantScope, who: Uuid, products: &[Uuid]| {
        let mut tx = t.db.tenant_tx(scope, "test").await.unwrap();
        let done = lynerrum_reviews::set_supplies(&mut tx, who, products).await;
        if done.is_ok() {
            tx.commit().await.unwrap();
        }
        done
    };
    set(&a, one, &goods).await.unwrap();
    let taken = set(&a, two, &goods[1..]).await;
    assert!(matches!(taken, Err(ReviewError::Supplied)));
    // The other shop has its own list, and sees nothing of this one.
    set(&b, two, &goods[1..]).await.unwrap();
    let mut tx = t.db.tenant_tx(&b, "test").await.unwrap();
    let seen = lynerrum_reviews::supplies(&mut tx, one).await.unwrap();
    assert!(seen.is_empty());
    drop(tx);
    set(&a, one, &goods[..1]).await.unwrap();
    assert_eq!(set(&a, two, &goods[1..]).await.unwrap(), goods[1..]);
}
