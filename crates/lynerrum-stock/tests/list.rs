// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Duration;

use lynerrum_db::test_support;
use lynerrum_kernel::{LocationId, Qty, VariantId};
use lynerrum_stock::{
    Level, Line, Location, StockError, all_in_stock, available, create_location, in_stock, level,
    levels, locations, page, receive, reserve, update_location,
};
use uuid::Uuid;

fn place(name: &str) -> Location {
    Location {
        id: LocationId(Uuid::now_v7()),
        name: name.into(),
        pincode: "400001".into(),
        state_code: "27".into(),
        active: true,
    }
}

fn line(variant: VariantId, location: &Location, qty: u32) -> Line {
    Line {
        variant,
        location: location.id,
        qty: Qty::new(qty).unwrap(),
    }
}

#[tokio::test]
async fn many_levels_agree_with_one_level() {
    let t = test_support::fresh().await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    let [one, two, never] = std::array::from_fn(|_| VariantId(Uuid::now_v7()));
    let (north, south) = (place("North"), place("South"));
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    create_location(&mut tx, &north).await.unwrap();
    create_location(&mut tx, &south).await.unwrap();
    receive(&mut tx, line(one, &north, 1_500)).await.unwrap();
    receive(&mut tx, line(one, &south, 4)).await.unwrap();
    receive(&mut tx, line(two, &north, 2)).await.unwrap();
    reserve(
        &mut tx,
        &[line(one, &north, 3), line(two, &north, 2)],
        Duration::from_secs(60),
    )
    .await
    .unwrap();

    let all = levels(&mut tx, &[one, two, never]).await.unwrap();
    assert_eq!(all.len(), 3);
    for p in &all {
        assert_eq!(
            p.level,
            level(&mut tx, p.variant, p.location).await.unwrap()
        );
    }
    let sold_out = Level {
        received: 2,
        available: 0,
        held: 2,
        sold: 0,
    };
    assert_eq!(
        all.iter().find(|p| p.variant == two).unwrap().level,
        sold_out
    );

    let count = available(&mut tx, &[one, two, never]).await.unwrap();
    assert_eq!(
        (count[&one], count[&two], count.get(&never)),
        (1_501, 0, None)
    );
    let some = in_stock(&mut tx, &[one, two, never]).await.unwrap();
    assert_eq!(some.into_iter().collect::<Vec<_>>(), [one]);

    // One at a time gives the same rows, and `low` leaves out the plentiful one.
    let mut after = None;
    let mut paged = Vec::new();
    while let Some(p) = page(&mut tx, None, None, after, 1).await.unwrap().pop() {
        after = Some((p.variant, p.location));
        paged.push(p);
    }
    assert_eq!(paged, all);
    assert_eq!(
        page(&mut tx, None, Some(4), None, 10).await.unwrap().len(),
        2
    );

    // A closed place is not offered.
    update_location(
        &mut tx,
        &Location {
            active: false,
            ..north
        },
    )
    .await
    .unwrap();
    assert_eq!(available(&mut tx, &[one]).await.unwrap()[&one], 4);
    tx.commit().await.unwrap();

    let mut tx = t.db.tenant_tx(&b, "test").await.unwrap();
    assert!(levels(&mut tx, &[one, two]).await.unwrap().is_empty());
    assert!(all_in_stock(&mut tx).await.unwrap().is_empty());
}

#[tokio::test]
async fn places_belong_to_one_tenant() {
    let t = test_support::fresh().await;
    let (a, b) = (t.tenant("a").await, t.tenant("b").await);
    let main = place("Main");
    let mut tx = t.db.tenant_tx(&a, "test").await.unwrap();
    create_location(&mut tx, &main).await.unwrap();
    let same = create_location(&mut tx, &place("MAIN")).await;
    assert!(matches!(same, Err(StockError::NameTaken)));
    tx.commit().await.unwrap();

    let mut tx = t.db.tenant_tx(&b, "test").await.unwrap();
    assert!(locations(&mut tx).await.unwrap().is_empty());
    let changed = update_location(&mut tx, &main).await;
    assert!(matches!(changed, Err(StockError::UnknownLocation)));
    // The name is free here, and trying it says nothing about the other tenant.
    create_location(&mut tx, &place("Main")).await.unwrap();
    for bad in [
        Location {
            pincode: "012345".into(),
            ..place("x")
        },
        Location {
            state_code: "MH".into(),
            ..place("x")
        },
        // Bengaluru is not in Maharashtra: the invoices would carry the wrong tax.
        Location {
            pincode: "560001".into(),
            ..place("x")
        },
        Location {
            name: " x".into(),
            ..place("x")
        },
    ] {
        let refused = create_location(&mut tx, &bad).await;
        assert!(matches!(refused, Err(StockError::BadLocation(_))));
    }
}
