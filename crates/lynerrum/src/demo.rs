// SPDX-License-Identifier: AGPL-3.0-only
//! `lynerrum demo`: two invented shops, for tests and for a first look.
//!
//! It prints the JSON that docs/operations/demo-data.md describes. Whoever has that
//! output has the shops, so this refuses to run on anything that could be real.

use std::collections::BTreeMap;
use std::error::Error;

use clap::Args as Arguments;
use lynerrum_catalog::{Block, CategoryInput, ProductInput, ProductState, VariantInput};
use lynerrum_db::{Owner, TenantScope};
use lynerrum_identity::staff::HashedPassword;
use lynerrum_identity::{Address, CustomerId, Email, NewPassword, Token, customer, staff, totp};
use lynerrum_kernel::{Currency, LocationId, Money, Qty, VariantId};
use lynerrum_orders::{Buyer, NewOrder, Rules};
use lynerrum_payments::{Method, RazorpayKeys};
use lynerrum_pricing::{PromotionInput, PromotionKind, QuoteLineRequest, Tier};
use lynerrum_stock::{Line, Location};
use lynerrum_storefront::{DeliveryRules, HomeSection, Legal, PaymentMethod, ShopSettings, Zone};
use lynerrum_tenancy::operator;
use lynerrum_trade::{By, Kind, MemberInput, OrganisationInput, OrganisationState, Role, Wish};
use lynerrum_vault::Vault;
use serde_json::{Value, json};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{owner, print, vault};

const OP: &str = "demo";
const STOCK: u32 = 100_000;
const SCARCE: u32 = 20;
const LIMITED: &str = "catalog:read";
const PLACE: (&str, &str) = ("560001", "29");

#[derive(Arguments)]
pub struct Args {
    /// This prints passwords and keys, so it must never run on a real installation
    #[arg(long)]
    yes_this_is_not_production: bool,
}

/// A kind of thing: title, slug, category, material, price in paise, HSN, tax class.
type Thing = (
    &'static str,
    &'static str,
    usize,
    &'static str,
    i64,
    &'static str,
    &'static str,
);

const CATEGORIES: [(&str, &str); 5] = [
    ("Bed and bath", "bed-bath"),
    ("Kitchen", "kitchen"),
    ("Table", "table"),
    ("Living room", "living"),
    ("Garden", "garden"),
];

const THINGS: [Thing; 14] = [
    (
        "Handloom bedcover",
        "bedcover",
        0,
        "Cotton",
        249_900,
        "6304",
        "merit",
    ),
    (
        "Waffle towel",
        "waffle-towel",
        0,
        "Cotton",
        59_900,
        "6302",
        "merit",
    ),
    (
        "Block print quilt",
        "quilt",
        0,
        "Cotton",
        349_900,
        "9404",
        "standard",
    ),
    (
        "Brass filter coffee set",
        "coffee-set",
        1,
        "Brass",
        129_900,
        "7418",
        "merit",
    ),
    ("Cast iron tawa", "tawa", 1, "Iron", 99_900, "7323", "merit"),
    (
        "Spice box",
        "spice-box",
        1,
        "Steel",
        79_900,
        "7323",
        "merit",
    ),
    (
        "Stoneware plate",
        "plate",
        2,
        "Stoneware",
        44_900,
        "6912",
        "merit",
    ),
    (
        "Table runner",
        "runner",
        2,
        "Linen",
        69_900,
        "6302",
        "merit",
    ),
    (
        "Terracotta water jug",
        "jug",
        2,
        "Terracotta",
        54_900,
        "6912",
        "merit",
    ),
    (
        "Cane lamp",
        "cane-lamp",
        3,
        "Cane",
        189_900,
        "9405",
        "standard",
    ),
    ("Jute rug", "jute-rug", 3, "Jute", 219_900, "5702", "merit"),
    (
        "Cushion cover",
        "cushion-cover",
        3,
        "Cotton",
        39_900,
        "6304",
        "merit",
    ),
    (
        "Clay planter",
        "planter",
        4,
        "Clay",
        34_900,
        "6914",
        "merit",
    ),
    (
        "Copper watering can",
        "watering-can",
        4,
        "Copper",
        149_900,
        "7418",
        "merit",
    ),
];
const IN_BOTH: Thing = ("Door mat", "door-mat", 3, "Coir", 49_900, "5705", "merit");
const NUMBERED: Thing = (
    "Numbered silk throw",
    "silk-throw",
    3,
    "Silk",
    499_900,
    "6301",
    "merit",
);
const COLOURS: [&str; 5] = ["Indigo", "Madder", "Turmeric", "Leaf", "Natural"];
const SIZES: [(&str, i64); 3] = [("Small", 0), ("Medium", 20_000), ("Large", 45_000)];

pub async fn run(args: Args) -> Result<(), Box<dyn Error>> {
    if !args.yes_this_is_not_production {
        return Err(
            "this makes shops whose passwords everybody can read in its output. \
                    If this is not a real installation, add --yes-this-is-not-production"
                .into(),
        );
    }
    let owner = owner().await?;
    let vault = vault()?;
    if !owner.tenants().await?.is_empty() {
        return Err("this database already has tenants, so it may be a real one".into());
    }
    let operator = make_operator(&owner, &vault).await?;
    let mut tenants = Vec::new();
    for (slug, name) in [("north", "Northwind Home"), ("south", "Southfield Home")] {
        tenants.push(make_shop(&owner, &vault, slug, name).await?);
    }
    let all = json!({ "version": 1, "operator": operator, "tenants": tenants });
    print(&all.to_string())
}

fn random() -> Result<String, Box<dyn Error>> {
    Ok(Token::generate()?.as_str().to_owned())
}

async fn hashed(password: &str, email: &Email) -> Result<HashedPassword, Box<dyn Error>> {
    Ok(HashedPassword::new(NewPassword::new(password.to_owned(), email)?).await?)
}

fn from_base32(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for letter in text.bytes() {
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'2'..=b'7' => letter - b'2' + 26,
            _ => continue,
        };
        buffer = (buffer << 5 | u32::from(value)) & 0xffff;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(u8::try_from(buffer >> bits & 0xff).unwrap_or_default());
        }
    }
    out
}

async fn make_operator(owner: &Owner, vault: &Vault) -> Result<Value, Box<dyn Error>> {
    let email = Email::parse("operator@example.test")?;
    let password = random()?;
    let hash = hashed(&password, &email).await?;
    let mut tx = owner.platform_tx().await?;
    let invite = operator::create(&mut tx, vault, &email).await?;
    let secret = operator::accept(&mut tx, vault, &invite, &hash)
        .await?
        .secret;
    // The code of the step before this one, so that the next sign-in need not wait.
    let step = totp::step_now().saturating_sub(1);
    let code = totp::code(&from_base32(&secret), step);
    let session = operator::confirm(&mut tx, vault, &invite, &code).await?;
    operator::end_session(&mut tx, vault, &session).await?;
    tx.commit().await?;
    Ok(json!({ "email": email.as_str(), "password": password, "totp_secret": secret }))
}

async fn make_shop(
    owner: &Owner,
    vault: &Vault,
    slug: &str,
    name: &str,
) -> Result<Value, Box<dyn Error>> {
    let tenant = owner.create_tenant(slug).await?;
    let host = format!("{slug}.localhost");
    owner.add_domain(tenant, &host).await?;
    let scope = owner.tenant_scope(slug).await?;
    let scope = scope.ok_or("the new shop is gone")?;
    let hook_secret = random()?;
    let location = settings(owner, vault, &scope, slug, name, &hook_secret).await?;
    let (products, scarce, mat) = goods(owner, &scope, slug, location).await?;
    let staff = people(owner, vault, &scope, slug).await?;
    let mut customers = Vec::new();
    for who in ["asha", "bilal", "chitra"] {
        let email = format!("{who}@{slug}-buyers.example.test");
        customers.push(customer(owner, vault, &scope, &email, who).await?.0);
    }
    let shop = Shop {
        owner,
        vault,
        scope: &scope,
        slug,
        mat,
    };
    let organisation = shop.organisation().await?;
    let pending_order = shop.pending_order().await?;
    Ok(json!({
        "id": tenant.0, "slug": slug, "host": host,
        "api_key": owner.create_key(tenant, &lynerrum_http::PERMISSIONS).await?,
        "limited_api_key": owner.create_key(tenant, &[LIMITED]).await?,
        "staff": staff,
        "customers": customers,
        "location_id": location.0, "pincode": PLACE.0, "state_code": PLACE.1,
        "products": products,
        "scarce_variant": { "id": scarce, "available": SCARCE },
        "coupon": { "code": "ONCE", "max_uses": 1 },
        "organisation": organisation,
        "razorpay": { "webhook_secret": hook_secret, "pending_order": pending_order },
    }))
}

fn rupees(rupees: i64) -> Money {
    Money::new(rupees * 100, Currency::INR)
}

async fn settings(
    owner: &Owner,
    vault: &Vault,
    scope: &TenantScope,
    slug: &str,
    name: &str,
    hook_secret: &str,
) -> Result<LocationId, Box<dyn Error>> {
    let mut tx = owner.tenant_tx(scope, OP).await?;
    let shop = ShopSettings {
        name: name.to_owned(),
        tagline: Some("Things for the home, made by hand".to_owned()),
        legal: Legal {
            business_name: format!("{name} (invented)"),
            address: "1 Example Road, Bengaluru 560001".to_owned(),
            gstin: None,
            support_email: format!("help@{slug}.example.test"),
            support_phone: "+91 80 0000 0000".to_owned(),
            grievance_officer: format!("The grievance officer, grievance@{slug}.example.test"),
        },
        payment_methods: vec![
            PaymentMethod::Test,
            PaymentMethod::Cod,
            PaymentMethod::Razorpay,
        ],
        home: vec![HomeSection::Hero {
            title: "New from the loom".to_owned(),
            text: "Bedcovers, towels and quilts in five colours.".to_owned(),
            media_id: None,
            link: "/c/bed-bath".to_owned(),
            link_label: "See them".to_owned(),
        }],
        ..ShopSettings::unset()
    };
    lynerrum_storefront::save_settings(&mut tx, shop).await?;
    let zone = |prefixes: &[&str], days: (u16, u16), cost: i64| Zone {
        prefixes: prefixes.iter().map(|&p| p.to_owned()).collect(),
        min_days: days.0,
        max_days: days.1,
        cost: rupees(cost),
        free_above: Some(rupees(1_499)),
        cash_on_delivery: true,
    };
    let delivery = DeliveryRules {
        origin_state: PLACE.1.to_owned(),
        zones: vec![zone(&["560"], (1, 2), 49), zone(&[""], (3, 7), 99)],
    };
    lynerrum_storefront::save_delivery(&mut tx, &delivery).await?;
    let payments = lynerrum_payments::Settings {
        test: true,
        cod: true,
        credit: true,
        razorpay: true,
        razorpay_key_id: None,
    };
    // Invented keys. Razorpay knows none of them.
    let keys = RazorpayKeys {
        key_id: format!("rzp_test_{slug}"),
        secret: random()?,
        hook_secret: hook_secret.to_owned(),
    };
    let sealed = vault.tenant(scope.tenant());
    lynerrum_payments::save_settings(&mut tx, &sealed, &payments, Some(&keys), None).await?;
    let location = LocationId(Uuid::now_v7());
    for (id, name, pincode, state) in [
        (location, "Bengaluru store room", PLACE.0, PLACE.1),
        (
            LocationId(Uuid::now_v7()),
            "Mumbai store room",
            "400001",
            "27",
        ),
    ] {
        let place = Location {
            id,
            name: name.to_owned(),
            pincode: pincode.to_owned(),
            state_code: state.to_owned(),
            active: true,
        };
        lynerrum_stock::create_location(&mut tx, &place).await?;
    }
    tx.commit().await?;
    Ok(location)
}

/// Makes the goods and returns those that tests may buy, the scarce variant, and one
/// that is not in the output and that the demo itself orders.
async fn goods(
    owner: &Owner,
    scope: &TenantScope,
    slug: &str,
    location: LocationId,
) -> Result<(Vec<Value>, Uuid, Uuid), Box<dyn Error>> {
    let mut tx = owner.tenant_tx(scope, OP).await?;
    let mut categories = Vec::new();
    for (position, (name, slug)) in (0..).zip(CATEGORIES) {
        let input = CategoryInput {
            parent_id: None,
            name: name.to_owned(),
            slug: slug.to_owned(),
            position,
        };
        categories.push(lynerrum_catalog::create_category(&mut tx, &input).await?.id);
    }
    let list = lynerrum_pricing::base_list(&mut tx).await?.id;
    let coupon =
        |name: &str, code: Option<&str>, percent: i32, uses, for_category| PromotionInput {
            name: name.to_owned(),
            code: code.map(str::to_owned),
            kind: PromotionKind::Percent,
            percent_bp: Some(percent),
            amount: None,
            min_total: None,
            category_ids: for_category,
            product_ids: Vec::new(),
            starts_at: OffsetDateTime::now_utc() - time::Duration::hours(1),
            ends_at: None,
            max_uses: uses,
            active: true,
        };
    let garden = categories.last().copied().into_iter().collect();
    for promotion in [
        coupon("One lucky buyer", Some("ONCE"), 1_000, Some(1), Vec::new()),
        coupon("Garden weeks", None, 500, None, garden),
    ] {
        lynerrum_pricing::create_promotion(&mut tx, &promotion).await?;
    }
    tx.commit().await?;

    let mut tx = owner.tenant_tx(scope, OP).await?;
    let all = lynerrum_stock::locations(&mut tx).await?;
    drop(tx);
    let other = all.into_iter().map(|l| l.id).find(|id| *id != location);
    let goods = |thing: &Thing| Goods {
        owner,
        scope,
        shop: slug,
        list,
        category: categories.get(thing.2).copied(),
    };
    let mut products = Vec::new();
    for thing in &THINGS {
        for colour in COLOURS {
            let made = goods(thing)
                .make(thing, Some(colour), &[(location, STOCK)])
                .await?;
            products.push(made);
        }
    }
    // One thing in both places. It is not in the output, whose readers count on one.
    let mut places = vec![(location, 40)];
    places.extend(other.map(|id| (id, 60)));
    let mat = goods(&IN_BOTH).make(&IN_BOTH, None, &places).await?;
    let scarce = goods(&NUMBERED)
        .make(&NUMBERED, None, &[(location, SCARCE)])
        .await?;
    Ok((products, only_variant(&scarce)?, only_variant(&mat)?))
}

fn only_variant(product: &Value) -> Result<Uuid, Box<dyn Error>> {
    let id = product["variants"][0]["id"].as_str();
    Ok(id.ok_or("a product without a variant")?.parse()?)
}

/// What the demo needs to order something itself. It orders door mats, so that the
/// numbers in its output stay true.
struct Shop<'a> {
    owner: &'a Owner,
    vault: &'a Vault,
    scope: &'a TenantScope,
    slug: &'a str,
    mat: Uuid,
}

impl Shop<'_> {
    fn mats(&self, quantity: u32) -> Vec<QuoteLineRequest> {
        vec![QuoteLineRequest {
            variant_id: self.mat,
            quantity,
        }]
    }

    /// An active organisation that has bought once on account and paid for it.
    async fn organisation(&self) -> Result<Value, Box<dyn Error>> {
        const ACTOR: &str = "staff:demo";
        let mut tx = self.owner.tenant_tx(self.scope, OP).await?;
        let contract = OrganisationInput {
            name: "Lakeside Hotels (invented)".to_owned(),
            gstin: None,
            phone: Some("9000000000".to_owned()),
            state: OrganisationState::Active,
            kind: Kind::Buyer,
            price_list_id: None,
            // Far more than the load tests can spend.
            credit_limit: rupees(1_000_000_000),
            terms_days: 30,
            minimum_order: None,
        };
        let id = lynerrum_trade::create(&mut tx, self.vault, &contract)
            .await?
            .id;
        for (who, role) in [
            ("divya", Role::Admin),
            ("esha", Role::Buyer),
            ("farid", Role::Approver),
        ] {
            let member = MemberInput {
                email: self.email(who),
                name: format!("{}{} Example", who[..1].to_uppercase(), &who[1..]),
                role,
                order_limit: None,
            };
            lynerrum_trade::add_member(&mut tx, self.vault, By::Staff(id), &member).await?;
        }
        tx.commit().await?;
        let (buyer, buyer_id) = self.person("esha").await?;
        let (approver, _) = self.person("farid").await?;

        let wish = Wish {
            order: Uuid::now_v7(),
            lines: self.mats(2),
            shipping: address("Esha Example"),
            po_number: Some("PO-1".to_owned()),
            method: Method::Credit,
            agreed: rupees(100_000),
            shop_url: None,
        };
        let mut rules = Rules::default();
        loop {
            let mut tx = self.owner.tenant_tx(self.scope, OP).await?;
            lynerrum_trade::ask(&mut tx, self.vault, buyer_id, &wish, &mut rules).await?;
            tx.commit().await?;
            if !rules.run().await? {
                break;
            }
        }
        let mut tx = self.owner.tenant_tx(self.scope, OP).await?;
        let placed = lynerrum_trade::place(&mut tx, self.vault, buyer_id, &wish, &rules).await?;
        let paid = Some("DEMO TRANSFER 1");
        lynerrum_trade::receive_for_order(&mut tx, self.vault, placed.order, paid, ACTOR).await?;
        tx.commit().await?;
        Ok(json!({ "id": id, "buyer": buyer, "approver": approver }))
    }

    /// An order that waits for a payment at the gateway. The gateway was never asked:
    /// its id is invented.
    async fn pending_order(&self) -> Result<Value, Box<dyn Error>> {
        let new = NewOrder {
            order: Uuid::now_v7(),
            lines: self.mats(1),
            coupon: None,
            price_list: None,
            buyer: Buyer {
                email: self.email("gita"),
                shipping: address("Gita Example"),
                billing: None,
                gstin: None,
            },
            customer: None,
            organisation: None,
            po_number: None,
            method: Method::Razorpay,
            credit_left: None,
            needs_approval: false,
            agreed: rupees(100_000),
            quote: None,
            actor: "shopper".to_owned(),
            shop_url: None,
        };
        let mut rules = Rules::default();
        loop {
            let mut tx = self.owner.tenant_tx(self.scope, OP).await?;
            lynerrum_orders::ask(&mut tx, self.vault, &new, &mut rules).await?;
            tx.commit().await?;
            if !rules.run().await? {
                break;
            }
        }
        let mut tx = self.owner.tenant_tx(self.scope, OP).await?;
        let placed = lynerrum_orders::place(&mut tx, self.vault, &new, &rules).await?;
        let gateway = format!("order_{}", Uuid::now_v7().simple());
        let sealed = self.vault.tenant(self.scope.tenant());
        lynerrum_payments::opened(&mut tx, &sealed, placed.payment, &gateway).await?;
        tx.commit().await?;
        Ok(json!({
            "number": placed.number, "token": placed.token.as_str(),
            "payment_id": placed.payment, "gateway_order_id": gateway, "amount": placed.total,
        }))
    }

    fn email(&self, who: &str) -> String {
        format!("{who}@{}-buyers.example.test", self.slug)
    }

    async fn person(&self, who: &str) -> Result<(Value, CustomerId), Box<dyn Error>> {
        customer(self.owner, self.vault, self.scope, &self.email(who), who).await
    }
}

fn address(name: &str) -> Address {
    Address {
        name: name.to_owned(),
        phone: "9000000000".to_owned(),
        line1: "2 Example Road".to_owned(),
        line2: None,
        city: "Bengaluru".to_owned(),
        state_code: PLACE.1.to_owned(),
        pincode: PLACE.0.to_owned(),
    }
}

struct Goods<'a> {
    owner: &'a Owner,
    scope: &'a TenantScope,
    shop: &'a str,
    list: Uuid,
    category: Option<Uuid>,
}

impl Goods<'_> {
    /// With a colour, a product in three sizes. Without one, a single thing.
    async fn make(
        &self,
        thing: &Thing,
        colour: Option<&str>,
        places: &[(LocationId, u32)],
    ) -> Result<Value, Box<dyn Error>> {
        let &(title, slug, _, material, price, hsn, tax_class) = thing;
        let (title, slug) = match colour.map(str::to_lowercase) {
            Some(colour) => (format!("{title}, {colour}"), format!("{slug}-{colour}")),
            None => (title.to_owned(), slug.to_owned()),
        };
        let sizes: &[(&str, i64)] = if colour.is_some() {
            &SIZES
        } else {
            &[("One size", 0)]
        };
        let variants = sizes
            .iter()
            .map(|(size, _)| VariantInput {
                id: None,
                sku: format!("{}-{slug}-{}", self.shop, size.replace(' ', "-")).to_uppercase(),
                title: (*size).to_owned(),
                options: BTreeMap::from([("Size".to_owned(), (*size).to_owned())]),
                barcode: None,
                weight_grams: Some(600),
                pack_size: 1,
                active: true,
            })
            .collect();
        let mut attributes = vec![("Material".to_owned(), material.to_owned())];
        attributes.extend(colour.map(|colour| ("Colour".to_owned(), colour.to_owned())));
        let input = ProductInput {
            slug,
            title,
            brand: Some("Loom and Kiln".to_owned()),
            description: vec![
                Block::Paragraph {
                    text: format!("{material}, made by hand in small batches."),
                },
                Block::List {
                    items: vec![
                        "No two are quite the same".to_owned(),
                        "Packed without plastic".to_owned(),
                    ],
                },
            ],
            category_ids: self.category.into_iter().collect(),
            attributes,
            media_ids: Vec::new(),
            variants,
            state: ProductState::Active,
            hsn: Some(hsn.to_owned()),
            tax_class: tax_class.to_owned(),
            country_of_origin: Some("India".to_owned()),
            maker: Some("Loom and Kiln (invented)".to_owned()),
        };
        let mut tx = self.owner.tenant_tx(self.scope, OP).await?;
        let product = lynerrum_catalog::create_product(&mut tx, &input).await?;
        let mut variants = Vec::new();
        for (variant, (_, more)) in product.variants.iter().zip(sizes) {
            let id = VariantId(variant.id);
            let unit = price + more;
            let tiers = [
                Tier {
                    min_quantity: 1,
                    unit,
                },
                // Whole rupees, a tenth less.
                Tier {
                    min_quantity: 10,
                    unit: unit * 9 / 1_000 * 100,
                },
            ];
            lynerrum_pricing::set_tiers(&mut tx, self.list, id, &tiers).await?;
            for &(location, count) in places {
                let line = Line {
                    variant: id,
                    location,
                    qty: Qty::new(count).ok_or("a bad quantity")?,
                };
                lynerrum_stock::receive(&mut tx, line).await?;
            }
            let available: u32 = places.iter().map(|place| place.1).sum();
            variants.push(json!({
                "id": variant.id, "sku": variant.sku, "pack_size": variant.pack_size,
                "available": available, "unit": Money::new(unit, Currency::INR),
            }));
        }
        tx.commit().await?;
        Ok(json!({
            "id": product.id, "slug": product.slug, "title": product.title,
            "variants": variants,
        }))
    }
}

async fn people(
    owner: &Owner,
    vault: &Vault,
    scope: &TenantScope,
    slug: &str,
) -> Result<Vec<Value>, Box<dyn Error>> {
    let all = lynerrum_http::PERMISSIONS.map(str::to_owned).to_vec();
    let packer: Vec<String> = ["orders:read", "orders:write", "stock:read"]
        .map(str::to_owned)
        .to_vec();
    let mut out = Vec::new();
    for (who, permissions) in [("owner", &all), ("packer", &packer)] {
        let email = Email::parse(&format!("{who}@{slug}.example.test"))?;
        let password = random()?;
        let hash = hashed(&password, &email).await?;
        let mut tx = owner.tenant_tx(scope, OP).await?;
        let invite = staff::invite_owner(&mut tx, vault, &email, permissions).await?;
        staff::accept(&mut tx, vault, &invite, hash).await?;
        tx.commit().await?;
        out.push(json!({
            "email": email.as_str(), "password": password, "totp_secret": null,
            "permissions": permissions,
        }));
    }
    Ok(out)
}

async fn customer(
    owner: &Owner,
    vault: &Vault,
    scope: &TenantScope,
    email: &str,
    who: &str,
) -> Result<(Value, CustomerId), Box<dyn Error>> {
    let email = Email::parse(email)?;
    let mut tx = owner.tenant_tx(scope, OP).await?;
    let name = format!("{}{} Example", who[..1].to_uppercase(), &who[1..]);
    let id = customer::find_or_create(&mut tx, vault, &email, &name).await?;
    let session = customer::open_session(&mut tx, vault, id).await?;
    tx.commit().await?;
    let cookie = format!("{}={}", lynerrum_http::CUSTOMER_COOKIE, session.as_str());
    Ok((json!({ "email": email.as_str(), "cookie": cookie }), id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base32_is_read_as_it_is_written() {
        for bytes in [&b"12345678901234567890"[..], b"a", b"\x00\xff"] {
            assert_eq!(from_base32(&totp::base32(bytes)), bytes);
        }
    }
}
