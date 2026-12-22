// SPDX-License-Identifier: AGPL-3.0-only
//! Where the pages about people need another module. Everything here runs in the
//! transaction of its caller, so a refusal by one module undoes what the others did.

use lynerrum_db::{TenantTx, directory};
use lynerrum_identity::{CustomerId, Email, customer};
use lynerrum_kernel::Money;
use lynerrum_vault::Vault;
use serde::Serialize;
use serde_json::{Map, Value};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::problem::Problem;

/// How much a customer has bought.
#[derive(Clone, Copy, Debug)]
pub struct Bought {
    pub orders: i64,
    pub spent: Money,
}

/// For each of `customers`, in the same order, in the shop's currency.
pub async fn bought(tx: &mut TenantTx, customers: &[CustomerId]) -> Result<Vec<Bought>, Problem> {
    let currency = lynerrum_storefront::settings(tx).await?.currency()?;
    let found = lynerrum_orders::bought(tx, customers, currency).await?;
    let show = |one: lynerrum_orders::Bought| Bought {
        orders: one.orders,
        spent: one.spent,
    };
    Ok(found.into_iter().map(show).collect())
}

/// The business a customer buys for.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = MyOrganisation)]
pub struct Organisation {
    pub id: Uuid,
    pub name: String,
    pub role: &'static str,
}

/// For each of `customers`, in the same order.
pub async fn organisations(
    tx: &mut TenantTx,
    customers: &[CustomerId],
) -> Result<Vec<Option<Organisation>>, Problem> {
    let mut known = lynerrum_trade::memberships(tx, customers).await?;
    let show = |one: lynerrum_trade::Membership| Organisation {
        id: one.organisation,
        name: one.name,
        role: one.role.as_str(),
    };
    Ok(customers
        .iter()
        .map(|id| known.remove(&id.0).map(show))
        .collect())
}

/// Adds what other modules hold about a person to an export, each under its name.
pub async fn export(
    tx: &mut TenantTx,
    vault: &Vault,
    customer: CustomerId,
    all: &mut Map<String, Value>,
) -> Result<(), Problem> {
    let email = customer::get(tx, vault, customer).await?.email;
    lynerrum_orders::adopt(tx, vault, customer, &Email::parse(&email)?).await?;
    let bought = lynerrum_orders::export(tx, vault, customer).await?;
    if let Value::Object(bought) = bought {
        all.extend(bought);
    }
    let reviews = lynerrum_reviews::of_customer(tx, vault, customer).await?;
    let reviews = serde_json::to_value(reviews).map_err(|error| Problem::internal(&error))?;
    all.insert("reviews".to_owned(), reviews);
    if let Some(trade) = lynerrum_trade::export(tx, vault, customer).await? {
        all.insert("trade".to_owned(), trade);
    }
    Ok(())
}

/// Lets other modules forget a person, in the transaction that erases the account
/// and before it. An order keeps what tax law needs and loses its contact fields.
/// While an order is on its way this is refused, because the parcel needs its address.
pub async fn erase(tx: &mut TenantTx, vault: &Vault, customer: CustomerId) -> Result<(), Problem> {
    // An organisation is locked before an order.
    lynerrum_trade::erase_customer(tx, vault, customer).await?;
    let email = customer::get(tx, vault, customer).await?.email;
    lynerrum_orders::erase(tx, vault, customer, &Email::parse(&email)?).await?;
    lynerrum_reviews::erase_customer(tx, customer).await?;
    Ok(())
}

/// The name shoppers and staff know the shop by, or its short name until it has one.
pub async fn shop_name(tx: &mut TenantTx) -> Result<String, Problem> {
    let name = lynerrum_storefront::settings(tx).await?.name;
    if name == lynerrum_storefront::ShopSettings::unset().name {
        return Ok(directory::own_shop(tx).await?.slug);
    }
    Ok(name)
}
