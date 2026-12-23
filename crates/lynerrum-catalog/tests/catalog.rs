// SPDX-License-Identifier: AGPL-3.0-only
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use lynerrum_catalog::{
    Block, CatalogError, Category, CategoryInput, Product, ProductInput, ProductState, Query,
    Results, Sort, VariantInput, archive_product, categories, create_category, create_product,
    delete_category, descendants, media_file, product, product_by_slug, products, search,
    set_price_from, store_media, update_category, update_product, variants, variants_by_sku,
    variants_of, variants_page,
};
use lynerrum_db::test_support::{self, TestDb};
use lynerrum_db::{DbError, TenantScope, TenantTx};
use lynerrum_kernel::VariantId;
use sqlx::{Connection, PgConnection};
use tokio::task::JoinSet;
use uuid::Uuid;

fn variant(sku: &str, size: &str) -> VariantInput {
    VariantInput {
        id: None,
        sku: sku.into(),
        title: size.into(),
        options: BTreeMap::from([("Size".into(), size.into())]),
        barcode: None,
        weight_grams: Some(200),
        pack_size: 1,
        active: true,
    }
}

fn input(slug: &str, title: &str, skus: &[&str]) -> ProductInput {
    ProductInput {
        slug: slug.into(),
        title: title.into(),
        brand: Some("Loomcraft".into()),
        description: vec![Block::Paragraph {
            text: "Soft and strong.".into(),
        }],
        category_ids: vec![],
        attributes: vec![("Material".into(), "Cotton".into())],
        media_ids: vec![],
        variants: skus.iter().map(|sku| variant(sku, "M")).collect(),
        state: ProductState::Active,
        hsn: Some("6109".into()),
        tax_class: "clothing".into(),
        country_of_origin: Some("India".into()),
        maker: None,
    }
}

fn category(name: &str, parent_id: Option<Uuid>) -> CategoryInput {
    CategoryInput {
        parent_id,
        name: name.into(),
        slug: name.to_lowercase(),
        position: 0,
    }
}

fn words(words: &str) -> Query {
    Query {
        words: Some(words.into()),
        limit: 50,
        sort: Sort::Relevance,
        ..Query::default()
    }
}

struct Shop {
    t: TestDb,
    scope: TenantScope,
}

impl Shop {
    async fn new() -> Self {
        let t = test_support::fresh().await;
        let scope = t.tenant("a").await;
        Self { t, scope }
    }

    async fn tx(&self) -> TenantTx {
        let mut tx = self.t.db.tenant_tx(&self.scope, "test").await.unwrap();
        // The machine that runs tests can stall for longer than a request may take.
        // The lock timeout stays, so requests that block each other are still found.
        sqlx::query(
            "SELECT set_config('statement_timeout', '30s', true),
                    set_config('idle_in_transaction_session_timeout', '30s', true)",
        )
        .execute(tx.conn())
        .await
        .unwrap();
        tx
    }

    async fn add(&self, input: &ProductInput) -> Product {
        let mut tx = self.tx().await;
        let made = create_product(&mut tx, input).await.unwrap();
        set_price_from(&mut tx, made.id, Some(49_900))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        made
    }

    async fn category(&self, name: &str, parent: Option<Uuid>) -> Category {
        let mut tx = self.tx().await;
        let made = create_category(&mut tx, &category(name, parent))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        made
    }

    async fn find(&self, query: &Query) -> Results {
        search(&mut self.tx().await, query).await.unwrap()
    }
}

#[tokio::test]
async fn another_tenants_catalogue_is_invisible() {
    let shop = Shop::new().await;
    let shirts = shop.category("Shirts", None).await;
    let mut shirt = input("tee", "Cotton tee", &["TEE-M"]);
    shirt.category_ids = vec![shirts.id];
    let made = shop.add(&shirt).await;
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::new(4, 4)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let picture = lynerrum_catalog::process(png.get_ref()).unwrap();
    let mut tx = shop.tx().await;
    let media = store_media(&mut tx, &picture, "A tee").await.unwrap();
    tx.commit().await.unwrap();

    let other = shop.t.tenant("b").await;
    let mut tx = shop.t.db.tenant_tx(&other, "test").await.unwrap();
    let id = made.variants[0].id;
    assert!(products(&mut tx, &[made.id]).await.unwrap().is_empty());
    assert!(product_by_slug(&mut tx, "tee").await.unwrap().is_none());
    assert!(
        variants(&mut tx, &[VariantId(id)])
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        variants_by_sku(&mut tx, &["TEE-M".into()])
            .await
            .unwrap()
            .is_empty()
    );
    assert!(variants_of(&mut tx, &[made.id]).await.unwrap().is_empty());
    assert!(
        variants_page(&mut tx, None, None, 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(categories(&mut tx).await.unwrap().is_empty());
    assert!(descendants(&mut tx, &[shirts.id]).await.unwrap().is_empty());
    assert!(media_file(&mut tx, media.id, 320).await.unwrap().is_none());
    assert!(
        lynerrum_catalog::media(&mut tx, &[media.id])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(search(&mut tx, &words("cotton")).await.unwrap().total, 0);

    // Its ids cannot be used, and its slug and SKU are free, which gives nothing away.
    let theirs = update_product(&mut tx, made.id, &input("x", "X", &[])).await;
    assert!(matches!(theirs, Err(CatalogError::NotFound)));
    let gone = archive_product(&mut tx, made.id).await;
    assert!(matches!(gone, Err(CatalogError::NotFound)));
    let gone = delete_category(&mut tx, shirts.id).await;
    assert!(matches!(gone, Err(CatalogError::NotFound)));
    let refused = create_product(&mut tx, &shirt).await;
    assert!(matches!(refused, Err(CatalogError::UnknownCategory(_))));
    let mut with_picture = input("tee", "Tee", &["TEE-M"]);
    with_picture.media_ids = vec![media.id];
    let refused = create_product(&mut tx, &with_picture).await;
    assert!(matches!(refused, Err(CatalogError::UnknownMedia(_))));
    create_product(&mut tx, &input("tee", "Tee", &["TEE-M"]))
        .await
        .unwrap();
}

/// Row security does not protect the search function, so it is tested on its own.
#[tokio::test]
async fn the_search_function_keeps_tenants_apart() {
    let shop = Shop::new().await;
    shop.add(&input("tee", "Cotton tee", &["TEE-M"])).await;
    let other = shop.t.tenant("b").await;
    let mut tx = shop.t.db.tenant_tx(&other, "test").await.unwrap();
    let theirs = create_product(&mut tx, &input("mug", "Cotton mug", &["MUG"]))
        .await
        .unwrap();
    for query in [
        words("cotton"),
        words("cottn"),
        Query {
            limit: 50,
            ..Query::default()
        },
    ] {
        let query = Query {
            facets: true,
            ..query
        };
        let found = search(&mut tx, &query).await.unwrap();
        assert_eq!((found.ids, found.total), (vec![theirs.id], 1));
        let all: i64 = found
            .facets
            .iter()
            .flat_map(|f| &f.values)
            .map(|v| v.count)
            .sum();
        assert_eq!(all, 3, "brand, material and size of one product");
    }
    drop(tx);

    const CALL: &str = "SELECT (catalog.search_products(NULL, '{draft,active,archived}', false,
        NULL, NULL, NULL, NULL, NULL, '{}', 'new', NULL, NULL, 50, true) ->> 'total')::bigint";
    // Without a tenant there is nothing, and the worker may not ask at all.
    let mut raw = PgConnection::connect(&shop.t.app_url).await.unwrap();
    let total: i64 = sqlx::query_scalar(CALL).fetch_one(&mut raw).await.unwrap();
    assert_eq!(total, 0);
    let mut raw = PgConnection::connect(&shop.t.worker_url).await.unwrap();
    assert!(sqlx::query(CALL).execute(&mut raw).await.is_err());
}

/// The role behind the search function can do nothing else.
#[tokio::test]
async fn the_search_role_reads_one_table_and_nobody_can_become_it() {
    let t = test_support::fresh().await;
    let mut owner = PgConnection::connect(&t.owner_url).await.unwrap();
    let readable: Vec<String> = sqlx::query_scalar(
        "SELECT format('%s.%s %s', n.nspname, c.relname, p.privilege)
         FROM pg_class AS c JOIN pg_namespace AS n ON n.oid = c.relnamespace
         CROSS JOIN unnest('{SELECT,INSERT,UPDATE,DELETE,TRUNCATE}'::text[]) AS p (privilege)
         WHERE c.relkind IN ('r', 'p') AND n.nspname !~ '^(pg_|information_schema)'
           AND has_table_privilege('lynerrum_search', c.oid, p.privilege)",
    )
    .fetch_all(&mut owner)
    .await
    .unwrap();
    assert_eq!(readable, ["catalog.search SELECT"]);
    let safe: bool = sqlx::query_scalar(
        "SELECT NOT rolcanlogin AND NOT rolsuper
                AND NOT pg_has_role('lynerrum_app', oid, 'MEMBER')
                AND NOT pg_has_role('lynerrum_worker', oid, 'MEMBER')
                AND NOT has_schema_privilege('lynerrum_search', 'catalog', 'CREATE')
         FROM pg_roles WHERE rolname = 'lynerrum_search'",
    )
    .fetch_one(&mut owner)
    .await
    .unwrap();
    assert!(safe);
    let owned: Vec<String> = sqlx::query_scalar(
        "SELECT proname::text FROM pg_proc WHERE proowner = 'lynerrum_search'::regrole",
    )
    .fetch_all(&mut owner)
    .await
    .unwrap();
    assert_eq!(owned, ["search_products"]);
}

#[tokio::test]
async fn search_forgives_mistakes_and_knows_hindi() {
    let shop = Shop::new().await;
    let shirt = shop
        .add(&input("shirt", "Running shirt in blue", &["RUN-0042"]))
        .await;
    let kurta = shop
        .add(&input("kurta", "सूती कुर्ता Kurta", &["KRT-1"]))
        .await;
    let phones = shop
        .add(&input("phones", "Wireless headphones", &["HP-9"]))
        .await;
    for (typed, wanted) in [
        ("shirts", Some(shirt.id)),
        ("blue running shirt", Some(shirt.id)),
        ("RUN-0042", Some(shirt.id)),
        ("run-004", Some(shirt.id)),
        ("headphnes", Some(phones.id)),
        ("कुर्ता", Some(kurta.id)),
        ("सूती कुर्ता", Some(kurta.id)),
        ("साड़ी", None),
        ("bicycle", None),
    ] {
        let found = shop.find(&words(typed)).await.ids;
        assert_eq!(found, Vec::from_iter(wanted), "{typed}");
    }
    // The brand is on all three, and signs alone find nothing.
    assert_eq!(shop.find(&words("loomcraft")).await.total, 3);
    for odd in ["'", "\\", "%", "&|!()", "a & b | !c", ":*", "\u{1}"] {
        shop.find(&words(odd)).await;
    }
}

#[tokio::test]
async fn filters_facets_sorting_and_pages() {
    let shop = Shop::new().await;
    let clothes = shop.category("Clothes", None).await;
    let shirts = shop.category("Shirts", Some(clothes.id)).await;
    let mut made = Vec::new();
    for n in 0..6_i64 {
        let mut p = input(&format!("p-{n}"), &format!("Thing {n}"), &[]);
        p.variants = vec![variant(
            &format!("S-{n}"),
            if n % 2 == 0 { "M" } else { "L" },
        )];
        p.brand = Some(if n < 4 { "Alba" } else { "Bora" }.into());
        p.category_ids = vec![if n < 3 { shirts.id } else { clothes.id }];
        let p = shop.add(&p).await;
        let mut tx = shop.tx().await;
        set_price_from(&mut tx, p.id, Some(1_000 * (n % 3 + 1)))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        made.push(p);
    }
    let at = |ids: &[Uuid]| -> Vec<usize> {
        ids.iter()
            .map(|id| made.iter().position(|p| p.id == *id).unwrap())
            .collect()
    };
    let all = Query {
        limit: 50,
        facets: true,
        ..Query::default()
    };

    assert_eq!(at(&shop.find(&all).await.ids), [5, 4, 3, 2, 1, 0]);
    let dear = Query {
        sort: Sort::PriceDown,
        ..all.clone()
    };
    assert_eq!(at(&shop.find(&dear).await.ids), [5, 2, 4, 1, 3, 0]);

    // One at a time gives the same order, and every page knows the total.
    let mut one = Query {
        limit: 1,
        sort: Sort::Price,
        ..all.clone()
    };
    let mut paged = Vec::new();
    loop {
        let page = shop.find(&one).await;
        assert_eq!(page.total, 6);
        paged.extend(page.ids);
        one.after = page.next;
        if one.after.is_none() {
            break;
        }
    }
    assert_eq!(at(&paged), [3, 0, 4, 1, 5, 2]);

    let mut tx = shop.tx().await;
    let inside = descendants(&mut tx, &[clothes.id]).await.unwrap();
    assert_eq!(inside.len(), 2);
    let in_shirts = Query {
        categories: Some(vec![shirts.id]),
        ..all.clone()
    };
    assert_eq!(at(&shop.find(&in_shirts).await.ids), [2, 1, 0]);

    // The brand's own counts ignore the brand filter; the sizes obey it.
    let alba = Query {
        brands: vec!["Alba".into()],
        ..all.clone()
    };
    let found = shop.find(&alba).await;
    assert_eq!(at(&found.ids), [3, 2, 1, 0]);
    let facet = |name: &str| -> Vec<(String, i64)> {
        let facet = found.facets.iter().find(|f| f.name == name).unwrap();
        facet
            .values
            .iter()
            .map(|v| (v.value.clone(), v.count))
            .collect()
    };
    assert_eq!(found.facets[0].name, "brand");
    assert_eq!(facet("brand"), [("Alba".into(), 4), ("Bora".into(), 2)]);
    assert_eq!(facet("Size"), [("L".into(), 2), ("M".into(), 2)]);

    let tag = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    let mut sizes = Query {
        attributes: vec![tag("Size", "M")],
        ..all.clone()
    };
    assert_eq!(shop.find(&sizes).await.total, 3);
    sizes.attributes.push(tag("Size", "L"));
    assert_eq!(shop.find(&sizes).await.total, 6);
    sizes.attributes.push(tag("Material", "Silk"));
    assert_eq!(shop.find(&sizes).await.total, 0);

    let cheap = Query {
        min: Some(1_500),
        max: Some(2_500),
        ..all.clone()
    };
    assert_eq!(at(&shop.find(&cheap).await.ids), [4, 1]);
    let stocked = vec![made[2].variants[0].id, Uuid::now_v7()];
    let stocked = Query {
        with_variants: Some(stocked),
        ..all.clone()
    };
    assert_eq!(at(&shop.find(&stocked).await.ids), [2]);

    // Without a price, or archived, a product is not in the shop.
    set_price_from(&mut tx, made[0].id, None).await.unwrap();
    archive_product(&mut tx, made[1].id).await.unwrap();
    let shown = Query {
        priced: true,
        states: vec![ProductState::Active],
        ..all
    };
    assert_eq!(search(&mut tx, &shown).await.unwrap().total, 4);
    let bad = Query {
        after: Some("nonsense".into()),
        ..Query::default()
    };
    assert!(matches!(
        search(&mut tx, &bad).await,
        Err(CatalogError::Invalid(_))
    ));
}

#[tokio::test]
async fn updates_keep_variants_and_free_skus() {
    let shop = Shop::new().await;
    let made = shop.add(&input("tee", "Tee", &["A", "B"])).await;
    let [a, b] = [made.variants[0].id, made.variants[1].id];
    let mut tx = shop.tx().await;

    // The two swap their SKUs.
    let mut next = ProductInput::from(made.clone());
    next.variants[0].sku = "B".into();
    next.variants[1].sku = "A".into();
    let swapped = update_product(&mut tx, made.id, &next).await.unwrap();
    assert_eq!(
        (swapped.variants[0].id, swapped.variants[0].sku.as_str()),
        (a, "B")
    );

    // Without ids the SKU decides, in any case of letters. The other is retired.
    let left = update_product(&mut tx, made.id, &input("tee", "Tee", &["b", "C"]))
        .await
        .unwrap();
    assert_eq!(left.variants[0].id, a);
    let old = variants(&mut tx, &[VariantId(b)]).await.unwrap().remove(0);
    assert!(!old.sold);
    let sku = create_product(&mut tx, &input("two", "Two", &["B"])).await;
    assert!(matches!(sku, Err(CatalogError::SkuTaken(sku)) if sku == "b"));
    create_product(&mut tx, &input("two", "Two", &["a"]))
        .await
        .unwrap();
    let slug = create_product(&mut tx, &input("tee", "Three", &[])).await;
    assert!(matches!(slug, Err(CatalogError::SlugTaken(_))));

    let mut foreign = input("tee", "Tee", &["b"]);
    foreign.variants[0].id = Some(Uuid::now_v7());
    let refused = update_product(&mut tx, made.id, &foreign).await;
    assert!(matches!(refused, Err(CatalogError::UnknownVariant(_))));
}

#[tokio::test]
async fn impossible_products_are_refused() {
    let shop = Shop::new().await;
    let mut tx = shop.tx().await;
    let good = input("tee", "Tee", &["A"]);
    let with = |change: fn(&mut ProductInput)| {
        let mut input = good.clone();
        change(&mut input);
        input
    };
    let paragraph = |text: String| vec![Block::Paragraph { text }];
    let mut long = good.clone();
    long.description = paragraph("x".repeat(5_001));
    let mut reversed = good.clone();
    reversed.description = paragraph("price \u{202e}001".into());
    for bad in [
        long,
        reversed,
        with(|p| p.slug = "Tee".into()),
        with(|p| p.slug = "a--b".into()),
        with(|p| p.slug = String::new()),
        with(|p| p.title = " Tee".into()),
        with(|p| p.title = "Tee\u{0}".into()),
        with(|p| p.hsn = Some("61".into())),
        with(|p| p.attributes = vec![("Size: x".into(), "M".into())]),
        with(|p| p.attributes = vec![("brand".into(), "M".into())]),
        with(|p| p.variants[0].sku = "has space".into()),
        with(|p| p.variants[0].pack_size = 0),
        with(|p| p.variants[0].weight_grams = Some(-1)),
        with(|p| p.variants.push(variant("a", "L"))),
        with(|p| p.variants = (0..201).map(|n| variant(&n.to_string(), "M")).collect()),
        with(|p| p.category_ids = vec![Uuid::nil(), Uuid::nil()]),
    ] {
        let refused = create_product(&mut tx, &bad).await;
        assert!(matches!(refused, Err(CatalogError::Invalid(_))), "{bad:?}");
    }
    // Angle brackets are only text, and come back unchanged.
    let mut script = good;
    script.description = paragraph("<script>alert(1)</script>".into());
    let made = create_product(&mut tx, &script).await.unwrap();
    assert_eq!(
        product(&mut tx, made.id).await.unwrap().description,
        script.description
    );
}

#[tokio::test]
async fn a_category_tree_has_no_circles() {
    let shop = Shop::new().await;
    let a = shop.category("A", None).await;
    let b = shop.category("B", Some(a.id)).await;
    let c = shop.category("C", Some(b.id)).await;
    let mut tx = shop.tx().await;
    for parent in [a.id, b.id, c.id] {
        let circle = update_category(&mut tx, a.id, &category("A", Some(parent))).await;
        assert!(matches!(circle, Err(CatalogError::Circle)));
    }
    assert!(matches!(
        delete_category(&mut tx, b.id).await,
        Err(CatalogError::HasChildren)
    ));
    let taken = update_category(&mut tx, c.id, &category("A", None)).await;
    assert!(matches!(taken, Err(CatalogError::SlugTaken(_))));

    // Six levels are allowed, however they come together.
    let mut parent = None;
    let mut top = None;
    for n in 0..6 {
        let made = create_category(&mut tx, &category(&format!("L{n}"), parent))
            .await
            .unwrap();
        top = top.or(Some(made.id));
        parent = Some(made.id);
    }
    let deeper = create_category(&mut tx, &category("L6", parent)).await;
    assert!(matches!(deeper, Err(CatalogError::Invalid(_))));
    let moved = update_category(&mut tx, top.unwrap(), &category("L0", Some(a.id))).await;
    assert!(matches!(moved, Err(CatalogError::Invalid(_))));

    let mut p = input("tee", "Tee", &["A"]);
    p.category_ids = vec![c.id, a.id];
    let made = create_product(&mut tx, &p).await.unwrap();
    delete_category(&mut tx, c.id).await.unwrap();
    assert_eq!(
        product(&mut tx, made.id).await.unwrap().category_ids,
        [a.id]
    );
    let gone = Query {
        categories: Some(vec![c.id]),
        limit: 5,
        ..Query::default()
    };
    assert_eq!(search(&mut tx, &gone).await.unwrap().total, 0);
}

#[tokio::test]
async fn opposite_moves_at_once_make_no_circle() {
    let shop = Shop::new().await;
    for round in 0..10 {
        let a = shop.category(&format!("A{round}"), None).await;
        let b = shop.category(&format!("B{round}"), None).await;
        let mut moves = JoinSet::new();
        for (this, into) in [(a.clone(), b.id), (b, a.id)] {
            let (db, scope) = (shop.t.db.clone(), shop.scope.clone());
            moves.spawn(async move {
                let mut tx = db.tenant_tx(&scope, "test").await.unwrap();
                let input = category(&this.name, Some(into));
                match update_category(&mut tx, this.id, &input).await {
                    Ok(_) => tx.commit().await.map(|()| true).unwrap(),
                    Err(CatalogError::Circle) => false,
                    Err(error) => panic!("{error}"),
                }
            });
        }
        let won = moves
            .join_all()
            .await
            .into_iter()
            .filter(|won| *won)
            .count();
        assert_eq!(won, 1);
    }
}

#[tokio::test]
async fn simultaneous_products_cannot_share_a_sku() {
    let shop = Shop::new().await;
    let mut tries = JoinSet::new();
    for n in 0..8 {
        let (db, scope) = (shop.t.db.clone(), shop.scope.clone());
        tries.spawn(async move {
            let mut tx = db.tenant_tx(&scope, "test").await.unwrap();
            match create_product(&mut tx, &input(&format!("p-{n}"), "P", &["SAME"])).await {
                Ok(_) => tx.commit().await.map(|()| 1).unwrap(),
                Err(
                    CatalogError::Conflict
                    | CatalogError::SkuTaken(_)
                    | CatalogError::Db(DbError::Busy),
                ) => 0,
                Err(error) => panic!("{error}"),
            }
        });
    }
    assert_eq!(tries.join_all().await.into_iter().sum::<i32>(), 1);
}

/// How many products the large shop has.
const MANY: usize = 5_000;

/// The planner must be able to use the indexes, which row security would prevent.
#[tokio::test]
async fn search_uses_its_indexes_in_a_large_shop() {
    let shop = Shop::new().await;
    let other = shop.t.tenant("b").await;
    for (scope, count) in [(&shop.scope, MANY), (&other, MANY)] {
        let mut tx = shop.t.db.tenant_tx(scope, "test").await.unwrap();
        fill(&mut tx, count).await;
        tx.commit().await.unwrap();
    }
    sqlx::query("ANALYZE catalog.search")
        .execute(shop.t.owner.pool())
        .await
        .unwrap();

    for (typed, index, total) in [
        ("rareword77", "catalog.search_words", 1),
        ("SKU-01234", "catalog.search_words", 1),
        ("rarewrd77", "catalog.search_names", 1),
    ] {
        let mut tx = shop.tx().await;
        let query = Query {
            facets: true,
            ..words(typed)
        };
        // The counters can still hold what this connection did before.
        let before = scans(&mut tx, index).await;
        // After five calls PostgreSQL may keep one plan for all words.
        for _ in 0..10 {
            let found = search(&mut tx, &query).await.unwrap();
            assert!(found.total >= total, "{typed}: {}", found.total);
        }
        let after = scans(&mut tx, index).await;
        let (scans, index_scans) = (after.0 - before.0, after.1 - before.1);
        assert_eq!(scans, 0, "{typed} read the whole table");
        assert!(index_scans > 0, "{typed} did not use {index}");
    }

    // Everything at once, as the front page of the shop asks.
    for (name, query) in [
        (
            "all products with facets",
            Query {
                facets: true,
                limit: 24,
                ..Query::default()
            },
        ),
        (
            "a word on every product",
            Query {
                facets: true,
                ..words("cotton")
            },
        ),
        (
            "a rare word",
            Query {
                facets: true,
                ..words("rareword77")
            },
        ),
        (
            "a mistyped word",
            Query {
                facets: true,
                ..words("rarewrd77")
            },
        ),
    ] {
        let mut times = Vec::new();
        for _ in 0..20 {
            let mut tx = shop.tx().await;
            let begun = Instant::now();
            search(&mut tx, &query).await.unwrap();
            times.push(begun.elapsed());
        }
        times.sort_unstable();
        println!(
            "search, {MANY} products, {name}: median {:?}, worst {:?}",
            times[10], times[19]
        );
        // Generous, because the test machine is shared. It only catches disasters.
        assert!(
            times[10] < Duration::from_secs(1),
            "{name} took {:?}",
            times[10]
        );
    }
}

/// How often this connection read the search table whole, and by one index.
async fn scans(tx: &mut TenantTx, index: &str) -> (i64, i64) {
    sqlx::query_as(
        "SELECT pg_stat_get_xact_numscans('catalog.search'::regclass),
                pg_stat_get_xact_numscans($1::regclass)",
    )
    .bind(index)
    .fetch_one(tx.conn())
    .await
    .unwrap()
}

/// Writes rows straight into the tables, because this tests reading.
async fn fill(tx: &mut TenantTx, count: usize) {
    let tenant = tx.tenant().0;
    for sql in [
        "INSERT INTO catalog.product (tenant_id, id, slug, title, brand, description, attributes,
                                      state, tax_class)
         SELECT $1, uuidv7(), 'p-' || n, 'Cotton thing rareword' || n, 'Brand ' || n % 20,
                '[]', '[]', 'active', 'standard'
         FROM generate_series(1, $2) AS n",
        "INSERT INTO catalog.search (tenant_id, product_id, state, created_at, brand, price_from,
                                     category_ids, tags, names, document)
         SELECT $1, p.id, p.state, p.created_at, p.brand, 100 * length(p.slug), '{}',
                ARRAY['Size:M', 'Colour:C' || right(p.slug, 1), 'Material:Cotton'],
                p.title || ' SKU-' || lpad(substr(p.slug, 3), 5, '0'),
                to_tsvector('pg_catalog.english', p.title || ' SKU-' || lpad(substr(p.slug, 3), 5, '0'))
                || to_tsvector('pg_catalog.simple', p.title || ' SKU-' || lpad(substr(p.slug, 3), 5, '0'))
         FROM catalog.product AS p WHERE p.tenant_id = $1 AND $2 > 0",
    ] {
        sqlx::query(sql)
            .bind(tenant)
            .bind(i64::try_from(count).unwrap())
            .execute(tx.conn())
            .await
            .unwrap();
    }
}
