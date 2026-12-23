// SPDX-License-Identifier: AGPL-3.0-only
//! What Indian rules ask of an online shop, as far as the server can see it. It is a
//! check list and no legal advice.

use axum::Json;
use axum::extract::State;
use lynerrum_catalog::Gaps;
use lynerrum_db::TenantTx;
use lynerrum_payments::ledger;
use lynerrum_storefront::ShopSettings;
use serde::Serialize;
use utoipa::ToSchema;

use crate::auth::{Auth, REPORTS_READ};
use crate::problem::Problem;
use crate::state::AppState;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum CheckState {
    Ok,
    /// Somebody should look.
    Attention,
    Missing,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ComplianceCheck {
    #[schema(value_type = String)]
    code: &'static str,
    #[schema(value_type = String)]
    title: &'static str,
    state: CheckState,
    detail: String,
    /// A page of Desk.
    #[schema(value_type = Option<String>, required)]
    link: Option<&'static str>,
}

fn check(
    code: &'static str,
    title: &'static str,
    link: Option<&'static str>,
    state: CheckState,
    detail: impl Into<String>,
) -> ComplianceCheck {
    ComplianceCheck {
        code,
        title,
        state,
        detail: detail.into(),
        link,
    }
}

const SHOP: Option<&str> = Some("/settings/shop");
const PRODUCTS: Option<&str> = Some("/products");
const PAYMENTS: Option<&str> = Some("/settings/payments");

/// The names and contacts that a shop must show.
fn legal(shop: &ShopSettings) -> [ComplianceCheck; 4] {
    use CheckState::{Attention, Missing, Ok};
    let legal = &shop.legal;
    let there = |parts: &[&String]| parts.iter().all(|part| !part.trim().is_empty());
    let needs = |full: bool, yes: &'static str, no: &'static str| {
        if full { (Ok, yes) } else { (Missing, no) }
    };
    let business = needs(
        there(&[&legal.business_name, &legal.address]),
        "The legal name and address are set.",
        "Set the legal name and the address of the business.",
    );
    let support = needs(
        there(&[&legal.support_email, &legal.support_phone]),
        "Buyers can write and call.",
        "Set an email address and a telephone number for buyers.",
    );
    let officer = needs(
        there(&[&legal.grievance_officer]),
        "A grievance officer is named.",
        "Name a grievance officer. The e-commerce rules ask for one.",
    );
    let gstin = if legal.gstin.is_some() {
        (Ok, "The GSTIN is on every invoice.")
    } else {
        (
            Attention,
            "No GSTIN is set. That is right only for a business that need not register.",
        )
    };
    [
        check("business", "Name and address", SHOP, business.0, business.1),
        check("support", "Contact for buyers", SHOP, support.0, support.1),
        check("grievance", "Grievance officer", SHOP, officer.0, officer.1),
        check("gstin", "GST registration", SHOP, gstin.0, gstin.1),
    ]
}

fn gap(
    code: &'static str,
    title: &'static str,
    gaps: Gaps,
    missing: i64,
    what: &str,
) -> ComplianceCheck {
    let (state, detail) = match (gaps.active, missing) {
        (0, _) => (CheckState::Attention, "Nothing is on sale yet.".to_owned()),
        (all, 0) => (
            CheckState::Ok,
            format!("All {all} products on sale have {what}."),
        ),
        (all, some) => (
            CheckState::Missing,
            format!("{some} of {all} products on sale have no {what}."),
        ),
    };
    check(code, title, PRODUCTS, state, detail)
}

/// Whether the books agree with themselves and with the gateway.
async fn books(tx: &mut TenantTx) -> Result<[ComplianceCheck; 2], Problem> {
    let mut sums: std::collections::BTreeMap<String, i128> = std::collections::BTreeMap::new();
    for (_, balance) in ledger::balances(tx).await? {
        let sum = sums
            .entry(balance.currency().code().to_owned())
            .or_default();
        *sum += i128::from(balance.minor());
    }
    let (state, detail) = if sums.values().all(|sum| *sum == 0) {
        (CheckState::Ok, "Debits and credits are equal.")
    } else {
        (
            CheckState::Attention,
            "Debits and credits differ. Tell whoever runs the server.",
        )
    };
    let ledger = check("ledger", "Ledger", None, state, detail);
    let found = lynerrum_payments::differences(tx, 100).await?.len();
    let (state, detail) = match found {
        0 => (
            CheckState::Ok,
            "The payment gateway and the shop agree.".to_owned(),
        ),
        n => (
            CheckState::Attention,
            format!(
                "{n}{} payments differ from what the gateway says.",
                if n == 100 { " or more" } else { "" }
            ),
        ),
    };
    let gateway = check("gateway", "Payment gateway", PAYMENTS, state, detail);
    Ok([ledger, gateway])
}

/// What the shop has set up, and what is missing.
#[utoipa::path(get, path = "/v1/reports/compliance", tag = "reports",
    responses(
        (status = 200, description = "Every check, also those that are fine", body = Vec<ComplianceCheck>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["reports:read"]), ("staff" = ["reports:read"])))]
pub async fn compliance(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<Vec<ComplianceCheck>>, Problem> {
    let scope = auth.require(REPORTS_READ)?;
    let mut tx = state.db.tenant_tx(scope, "reports.compliance").await?;
    let tx = &mut tx;
    let shop = lynerrum_storefront::settings(tx).await?;
    let mut all = Vec::from(legal(&shop));

    let gaps = lynerrum_catalog::gaps(tx).await?;
    all.push(gap("hsn", "HSN codes", gaps, gaps.no_hsn, "an HSN code"));
    all.push(gap(
        "origin",
        "Country of origin",
        gaps,
        gaps.no_origin,
        "a country of origin",
    ));

    let (state, detail) = match shop.return_days {
        0 => (
            CheckState::Attention,
            "Buyers cannot return anything. Faulty goods must still be taken back.".to_owned(),
        ),
        days => (
            CheckState::Ok,
            format!("Buyers have {days} days to return goods."),
        ),
    };
    all.push(check("returns", "Returns", SHOP, state, detail));

    let delivery = lynerrum_storefront::delivery_rules(tx).await?;
    let (state, detail) = match delivery {
        Some(_) => (
            CheckState::Ok,
            "Buyers see the cost of delivery before they pay.",
        ),
        None => (
            CheckState::Missing,
            "Say where the shop delivers and what it costs.",
        ),
    };
    let link = Some("/settings/delivery");
    all.push(check("delivery", "Delivery", link, state, detail));

    let on = lynerrum_payments::settings(tx).await?;
    let (state, detail) = if on.test {
        (
            CheckState::Attention,
            "Test payments are on: anybody can order without paying.",
        )
    } else if on.razorpay || on.cod || on.credit {
        (CheckState::Ok, "Buyers can pay.")
    } else {
        (CheckState::Missing, "No way to pay is switched on.")
    };
    all.push(check("payments", "Payments", PAYMENTS, state, detail));
    all.extend(books(tx).await?);
    Ok(Json(all))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_shop_is_told_what_is_missing() {
        let checks = legal(&ShopSettings::unset());
        let state = |code| checks.iter().find(|one| one.code == code).unwrap().state;
        assert_eq!(state("grievance"), CheckState::Missing);
        assert_eq!(state("gstin"), CheckState::Attention);
    }

    #[test]
    fn products_without_a_code_are_counted() {
        let gaps = Gaps {
            active: 3,
            no_hsn: 2,
            no_origin: 0,
        };
        let hsn = gap("hsn", "HSN", gaps, gaps.no_hsn, "an HSN code");
        assert_eq!(hsn.state, CheckState::Missing);
        assert!(hsn.detail.starts_with("2 of 3"));
        let origin = gap("origin", "Origin", gaps, 0, "a country of origin");
        assert_eq!(origin.state, CheckState::Ok);
    }
}
