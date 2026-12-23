// SPDX-License-Identifier: AGPL-3.0-only

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, PathRejection};
use axum::extract::{FromRequestParts, Path, State};
use axum::http::header::{CACHE_CONTROL, SET_COOKIE};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue};
use axum::response::{IntoResponse as _, Response};
use lynerrum_catalog::Media;
use lynerrum_db::{TenantScope, TenantTx};
use lynerrum_extensions::ExtensionError;
use lynerrum_identity::CustomerId;
use lynerrum_kernel::VariantId;
use lynerrum_orders::cart::{self, CartProblem, Found};
use lynerrum_orders::{OrderError, Rules, Secret};
use lynerrum_pricing::Quote;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{LOOKING, consult};
use crate::body::{ids, parse, read as whole};
use crate::cookie;
use crate::edge::CrossSite;
use crate::problem::Problem;
use crate::shop::MaybeCustomer;
use crate::state::AppState;

/// Who looks at a cart: a customer, or whoever holds the cookie.
pub struct Visitor {
    pub scope: TenantScope,
    pub customer: Option<CustomerId>,
    pub token: Option<Secret>,
}

impl FromRequestParts<AppState> for Visitor {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Problem> {
        let MaybeCustomer { scope, id } = MaybeCustomer::from_request_parts(parts, state).await?;
        // Another site may show the cart: `storefront::embedded` has checked its token
        // for these paths. Everywhere else, above all at the checkout, nobody has, so
        // the cookie does not count.
        let trusted = parts.extensions.get::<CrossSite>().is_none()
            || parts.uri.path().starts_with("/shop/cart");
        let token = cookie::find(&parts.headers, name(state))
            .filter(|_| trusted)
            .and_then(Secret::parse);
        Ok(Self {
            scope,
            customer: id,
            token,
        })
    }
}

fn name(state: &AppState) -> &'static str {
    if state.settings.secure_cookies {
        "__Host-lynerrum_cart"
    } else {
        "lynerrum_cart"
    }
}

fn set_cookie(state: &AppState, token: &Secret) -> Result<HeaderValue, Problem> {
    const DAYS: u32 = 60;
    let secure = if state.settings.secure_cookies {
        "; Secure"
    } else {
        ""
    };
    let text = format!(
        "{}={}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax{secure}",
        name(state),
        token.as_str(),
        DAYS * 86_400
    );
    let mut header = HeaderValue::from_str(&text).map_err(|error| Problem::internal(&error))?;
    header.set_sensitive(true);
    Ok(header)
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CartLine {
    variant_id: Uuid,
    product_slug: String,
    title: String,
    variant_title: String,
    sku: String,
    #[schema(required)]
    image: Option<Media>,
    quantity: u32,
    pack_size: u32,
    available: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Cart {
    id: Uuid,
    /// Prices of the lines that can be bought. Null if there are none.
    #[schema(required)]
    quote: Option<Quote>,
    lines: Vec<CartLine>,
    #[schema(required)]
    coupon: Option<String>,
    /// Where to deliver, if it is known. Then the quote holds the delivery cost.
    #[schema(required)]
    pincode: Option<String>,
    problems: Vec<CartProblem>,
}

impl From<cart::Cart> for Cart {
    fn from(cart: cart::Cart) -> Self {
        let line = |line: cart::CartLine| CartLine {
            variant_id: line.info.id.0,
            product_slug: line.info.product_slug,
            title: line.info.product_title,
            variant_title: line.info.title,
            sku: line.info.sku,
            image: line.info.image,
            quantity: line.quantity,
            pack_size: line.info.pack_size,
            available: line.available,
        };
        Self {
            id: cart.id,
            quote: cart.quote,
            lines: cart.lines.into_iter().map(line).collect(),
            coupon: cart.coupon,
            pincode: cart.pincode,
            problems: cart.problems,
        }
    }
}

fn answer(cart: Cart, cookie: Option<HeaderValue>) -> Response {
    let mut response = Json(cart).into_response();
    let headers = response.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Some(cookie) = cookie {
        headers.insert(SET_COOKIE, cookie);
    }
    response
}

/// The visitor's cart at today's prices. Looking makes no cart and sets no cookie.
#[utoipa::path(get, path = "/shop/cart", tag = "shop",
    responses(
        (status = 200, description = "The cart", body = Cart),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn read(State(state): State<AppState>, visitor: Visitor) -> Result<Response, Problem> {
    let mut tx = state.db.tenant_tx(&visitor.scope, "cart.read").await?;
    let token = visitor.token.as_ref();
    let found = cart::locate(&mut tx, &state.vault, token, visitor.customer).await?;
    // This gives the cart free again, before the shop's extensions run.
    tx.commit().await?;
    let cart = match found {
        Some(id) => look(&state, &visitor.scope, id).await?,
        None => cart::Cart::empty().into(),
    };
    Ok(answer(cart, None))
}

/// No transaction is open while the shop's extensions run. If they are busy with other
/// buyers of this shop, the cart comes without their offers and says so: a visitor must
/// always see the cart, and a total that falls later harms nobody. The checkout does not
/// do this, because an extension may also forbid an order.
async fn look(state: &AppState, scope: &TenantScope, id: Uuid) -> Result<Cart, Problem> {
    let mut rules = Rules::default();
    loop {
        let mut tx = state.db.tenant_tx(scope, "cart.price").await?;
        let cart = cart::read(&mut tx, &state.vault, id, &mut rules).await?;
        tx.commit().await?;
        if let Some(cart) = cart {
            return Ok(cart.into());
        }
        match consult(&mut rules, LOOKING).await {
            Ok(_) => {}
            // Busy, or the prices change all the time.
            Err(OrderError::Extension(ExtensionError::Busy) | OrderError::AskAgain) => {
                rules.go_without();
            }
            Err(error) => return Err(error.into()),
        }
    }
}

/// Opens the cart, changes it, and shows it as it is then.
async fn change(
    state: &AppState,
    visitor: Visitor,
    work: impl AsyncFnOnce(&mut TenantTx, Uuid) -> Result<(), OrderError>,
) -> Result<Response, Problem> {
    let mut tx = state.db.tenant_tx(&visitor.scope, "cart.change").await?;
    let token = visitor.token.as_ref();
    let Found { id, token } = cart::open(&mut tx, &state.vault, token, visitor.customer).await?;
    work(&mut tx, id).await?;
    tx.commit().await?;
    let cookie = token.map(|token| set_cookie(state, &token)).transpose()?;
    Ok(answer(look(state, &visitor.scope, id).await?, cookie))
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CartQuantity {
    /// 0 takes the product out.
    #[schema(maximum = 10_000)]
    quantity: u32,
}

/// Sets how many of a product are in the cart.
#[utoipa::path(put, path = "/shop/cart/lines/{variant_id}", tag = "shop",
    request_body = CartQuantity, params(("variant_id" = Uuid, Path)),
    responses(
        (status = 200, description = "The cart now", body = Cart),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn set_line(
    State(state): State<AppState>,
    visitor: Visitor,
    path: Result<Path<Uuid>, PathRejection>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let variant = VariantId(ids(path)?);
    let CartQuantity { quantity } = parse(&whole(body)?)?;
    change(&state, visitor, async |tx, id| {
        cart::set_line(tx, id, variant, quantity).await
    })
    .await
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CartCoupon {
    /// Null takes the coupon out.
    #[schema(required, max_length = 40)]
    code: Option<String>,
}

/// Puts a coupon into the cart.
#[utoipa::path(put, path = "/shop/cart/coupon", tag = "shop",
    request_body = CartCoupon,
    responses(
        (status = 200, description = "The cart now", body = Cart),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn set_coupon(
    State(state): State<AppState>,
    visitor: Visitor,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let CartCoupon { code } = parse(&whole(body)?)?;
    change(&state, visitor, async |tx, id| {
        cart::set_coupon(tx, &state.vault, id, code.as_deref()).await
    })
    .await
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CartPincode {
    #[schema(required, pattern = "^[1-9][0-9]{5}$")]
    pincode: Option<String>,
}

/// Remembers where to deliver, so that the cart shows the total with delivery.
#[utoipa::path(put, path = "/shop/cart/pincode", tag = "shop",
    request_body = CartPincode,
    responses(
        (status = 200, description = "The cart now", body = Cart),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn set_pincode(
    State(state): State<AppState>,
    visitor: Visitor,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    let CartPincode { pincode } = parse(&whole(body)?)?;
    change(&state, visitor, async |tx, id| {
        cart::set_pincode(tx, id, pincode.as_deref()).await
    })
    .await
}

/// Who asks, for an idempotency key: a guest is known only by the cookie.
pub fn actor(visitor: &Visitor) -> String {
    match (visitor.customer, &visitor.token) {
        (Some(id), _) => format!("customer:{}", id.0),
        (None, Some(token)) => format!("cart:{}", token.as_str()),
        (None, None) => "nobody".to_owned(),
    }
}

/// The start of links in mails to this visitor.
pub async fn shop_url(
    tx: &mut TenantTx,
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<String>, Problem> {
    let shop = lynerrum_db::directory::own_shop(tx).await?;
    let secure = state.settings.secure_cookies;
    Ok(crate::shop::base_url(headers, &shop.hosts, secure))
}
