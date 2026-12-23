// SPDX-License-Identifier: AGPL-3.0-only
//! Shop settings, pages, embed tokens and the files of the web interface.

mod embed;
mod join;
mod web;

use axum::body::Bytes;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use lynerrum_db::{Db, TenantTx};
use lynerrum_journal::{Data, Kind, append};
use lynerrum_kernel::Money;
use lynerrum_storefront::{
    Block, Delivery, DeliveryRules, HomeSection, Legal, PaymentMethod, ShopSettings,
    StorefrontError, Theme, ThemeCss,
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::auth::{Auth, SETTINGS_READ, SETTINGS_WRITE};
use crate::body::{idempotency_key, once, parse, read};
use crate::identity::google::SignInOptions;
use crate::problem::Problem;
use crate::shop::Shop;
use crate::state::AppState;

pub use embed::embedded;
pub use web::{WebFiles, page};

#[derive(OpenApi)]
#[openapi(paths(
    shop_info,
    shop_delivery,
    get_settings,
    put_settings,
    get_delivery,
    put_delivery,
    get_public_address,
    put_public_address,
    embed::get_origins,
    embed::put_origins,
    embed::new_token,
    embed::new_host_session,
))]
pub struct Api;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/shop/info", get(shop_info))
        .route("/shop/delivery", get(shop_delivery))
        .route("/v1/settings/shop", get(get_settings).put(put_settings))
        .route("/v1/settings/delivery", get(get_delivery).put(put_delivery))
        .route(
            "/v1/settings/embedding",
            get(embed::get_origins).put(embed::put_origins),
        )
        .route(
            "/v1/settings/public-address",
            get(get_public_address).put(put_public_address),
        )
        .route("/v1/embed-tokens", post(embed::new_token))
        .route("/v1/host-sessions", post(embed::new_host_session))
        .route("/robots.txt", get(robots))
        .route("/sitemap.xml", get(sitemap))
}

impl From<StorefrontError> for Problem {
    fn from(error: StorefrontError) -> Self {
        match error {
            StorefrontError::Invalid(reason) => Self::invalid_body(reason),
            error @ StorefrontError::Claim { .. } => {
                Self::refused("claim_without_evidence", format!("{error}."))
            }
            StorefrontError::Vault(error) => Self::internal(&error),
            StorefrontError::Db(error) => error.into(),
        }
    }
}

/// A picture that can be shown.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Media {
    pub id: Uuid,
    pub url: String,
    pub alt: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Category {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub slug: String,
    pub position: i32,
}

/// One part of the home page, with its picture instead of the picture's id.
#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ShopSection {
    Hero {
        title: String,
        text: String,
        media: Option<Media>,
        link: String,
        link_label: String,
    },
    Products {
        title: String,
        category_id: Option<Uuid>,
        limit: u8,
    },
    Categories {
        title: String,
    },
    Text {
        blocks: Vec<Block>,
    },
}

/// What anyone may know about a shop.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct ShopInfo {
    name: String,
    tagline: Option<String>,
    logo: Option<Media>,
    currency: String,
    locale: String,
    theme: Theme,
    theme_css: ThemeCss,
    categories: Vec<Category>,
    legal: Legal,
    payment_methods: Vec<PaymentMethod>,
    home: Vec<ShopSection>,
    sign_in: SignInOptions,
}

async fn info(tx: &mut TenantTx) -> Result<ShopInfo, Problem> {
    let settings = lynerrum_storefront::settings(tx).await?;
    let join::Catalogue { categories, media } = join::catalogue(tx, &settings.media_ids()).await?;
    let picture = |id: Option<Uuid>| id.and_then(|id| media.get(&id).cloned());
    let home = settings
        .home
        .into_iter()
        .map(|section| match section {
            HomeSection::Hero {
                title,
                text,
                media_id,
                link,
                link_label,
            } => ShopSection::Hero {
                title,
                text,
                media: picture(media_id),
                link,
                link_label,
            },
            HomeSection::Products {
                title,
                category_id,
                limit,
            } => ShopSection::Products {
                title,
                category_id,
                limit,
            },
            HomeSection::Categories { title } => ShopSection::Categories { title },
            HomeSection::Text { blocks } => ShopSection::Text { blocks },
        })
        .collect();
    let google = lynerrum_identity::google::enabled(tx).await?;
    Ok(ShopInfo {
        sign_in: SignInOptions { google },
        logo: picture(settings.logo_id),
        theme_css: settings.theme.css(),
        name: settings.name,
        tagline: settings.tagline,
        currency: settings.currency,
        locale: settings.locale,
        theme: settings.theme,
        categories,
        legal: settings.legal,
        payment_methods: settings.payment_methods,
        home,
    })
}

/// Name, look, legal details and home page of the shop at this address.
#[utoipa::path(get, path = "/shop/info", tag = "shop",
    responses(
        (status = 200, description = "The shop", body = ShopInfo),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn shop_info(State(db): State<Db>, shop: Shop) -> Result<Json<ShopInfo>, Problem> {
    let mut tx = db.tenant_tx(&shop.scope, "shop.info").await?;
    Ok(Json(info(&mut tx).await?))
}

/// When an order placed now arrives, what delivery costs, and how that is known.
#[derive(Debug, Serialize, ToSchema)]
pub struct DeliveryPromise {
    pincode: String,
    #[schema(format = Date)]
    earliest: String,
    #[schema(format = Date)]
    latest: String,
    cost: Money,
    free_above: Option<Money>,
    cash_on_delivery: bool,
    source: String,
}

impl DeliveryPromise {
    fn new(pincode: String, promise: Delivery) -> Self {
        Self {
            pincode,
            // `Display` of a date is YYYY-MM-DD.
            earliest: promise.earliest.to_string(),
            latest: promise.latest.to_string(),
            cost: promise.cost,
            free_above: promise.free_above,
            cash_on_delivery: promise.cash_on_delivery,
            source: promise.source,
        }
    }
}

/// Reads a query with only these names in it, each once.
pub fn query<const N: usize>(uri: &Uri, names: [&str; N]) -> Result<[Option<String>; N], Problem> {
    let mut values = [const { None }; N];
    let text = uri.query().unwrap_or_default();
    for (name, value) in form_urlencoded::parse(text.as_bytes()) {
        let place = names.iter().position(|known| *known == name);
        let slot = place.and_then(|i| values.get_mut(i)).ok_or_else(|| {
            Problem::refused(
                "invalid_query",
                format!("This address takes only `{}`.", names.join("`, `")),
            )
        })?;
        if slot.replace(value.into_owned()).is_some() {
            return Err(Problem::refused(
                "invalid_query",
                "A name is in the query twice.",
            ));
        }
    }
    Ok(values)
}

/// The delivery promise for a pincode. 404 when the shop does not deliver there.
#[utoipa::path(get, path = "/shop/delivery", tag = "shop",
    params(("pincode" = String, Query, description = "Six digits")),
    responses(
        (status = 200, description = "The promise", body = DeliveryPromise),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn shop_delivery(
    State(db): State<Db>,
    shop: Shop,
    uri: Uri,
) -> Result<Json<DeliveryPromise>, Problem> {
    let [pincode] = query(&uri, ["pincode"])?;
    let pincode = pincode.unwrap_or_default();
    let mut tx = db.tenant_tx(&shop.scope, "shop.delivery").await?;
    let now = OffsetDateTime::now_utc();
    let promise = lynerrum_storefront::delivery(&mut tx, &pincode, now).await?;
    let promise = promise.ok_or_else(Problem::not_found)?;
    Ok(Json(DeliveryPromise::new(pincode, promise)))
}

/// The settings as staff edit them.
#[utoipa::path(get, path = "/v1/settings/shop", tag = "settings",
    responses(
        (status = 200, description = "The settings", body = ShopSettings),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:read"])))]
pub async fn get_settings(State(db): State<Db>, auth: Auth) -> Result<Json<ShopSettings>, Problem> {
    let scope = auth.require(SETTINGS_READ)?;
    let mut tx = db.tenant_tx(scope, "settings.shop").await?;
    Ok(Json(lynerrum_storefront::settings(&mut tx).await?))
}

/// `once` answers 201. A change of something that exists answers 200.
pub fn changed(mut response: Response) -> Response {
    if response.status() == StatusCode::CREATED {
        *response.status_mut() = StatusCode::OK;
    }
    response
}

/// Replaces the settings. The theme is adjusted until it can be read. Staff need a
/// sign-in of the last ten minutes.
#[utoipa::path(put, path = "/v1/settings/shop", tag = "settings",
    request_body = ShopSettings,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The settings as stored", body = ShopSettings),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:write"])))]
pub async fn put_settings(
    State(db): State<Db>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "settings.shop.put";
    let scope = auth.require_fresh(SETTINGS_WRITE)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let settings = parse::<ShopSettings>(&body)?.checked()?;
    let tx = db.tenant_tx(scope, OP).await?;
    let response = once(tx, OP, &key, &body, async move |tx| {
        Ok(lynerrum_storefront::save_settings(tx, settings).await?)
    })
    .await?;
    Ok(changed(response))
}

/// Where the shop delivers, how fast and for how much. 404 until rules are saved.
#[utoipa::path(get, path = "/v1/settings/delivery", tag = "settings",
    responses(
        (status = 200, description = "The rules", body = DeliveryRules),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:read"])))]
pub async fn get_delivery(
    State(db): State<Db>,
    auth: Auth,
) -> Result<Json<DeliveryRules>, Problem> {
    let scope = auth.require(SETTINGS_READ)?;
    let mut tx = db.tenant_tx(scope, "settings.delivery").await?;
    let rules = lynerrum_storefront::delivery_rules(&mut tx).await?;
    rules.map(Json).ok_or_else(Problem::not_found)
}

/// Replaces the delivery rules.
#[utoipa::path(put, path = "/v1/settings/delivery", tag = "settings",
    request_body = DeliveryRules,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The rules as stored", body = DeliveryRules),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:write"])))]
pub async fn put_delivery(
    State(db): State<Db>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "settings.delivery.put";
    let scope = auth.require(SETTINGS_WRITE)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let rules = parse::<DeliveryRules>(&body)?;
    rules.check()?;
    let tx = db.tenant_tx(scope, OP).await?;
    let response = once(tx, OP, &key, &body, async move |tx| {
        lynerrum_storefront::save_delivery(tx, &rules).await?;
        Ok(rules)
    })
    .await?;
    Ok(changed(response))
}

/// Where buyers see the shop, if another website shows it.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PublicAddress {
    /// Such as `https://www.example.test/shop`. Links in mails about orders become
    /// `<address>/orders/<number>?token=...`, so that website must answer there. `null`
    /// means the shop's own pages.
    #[schema(required, max_length = 300)]
    address: Option<String>,
}

/// The address with which links in mails about orders begin.
#[utoipa::path(get, path = "/v1/settings/public-address", tag = "settings",
    responses(
        (status = 200, description = "The address", body = PublicAddress),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:read"])))]
pub async fn get_public_address(
    State(db): State<Db>,
    auth: Auth,
) -> Result<Json<PublicAddress>, Problem> {
    let scope = auth.require(SETTINGS_READ)?;
    let mut tx = db.tenant_tx(scope, "settings.public_address").await?;
    let address = lynerrum_storefront::public_address(&mut tx).await?;
    Ok(Json(PublicAddress { address }))
}

/// Replaces the address, also for mails about orders that exist. Staff need a sign-in of
/// the last ten minutes, because those mails carry a link that opens the order.
#[utoipa::path(put, path = "/v1/settings/public-address", tag = "settings",
    request_body = PublicAddress,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The address as stored", body = PublicAddress),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["settings:write"])))]
pub async fn put_public_address(
    State(db): State<Db>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "settings.public_address.put";
    let scope = auth.require_fresh(SETTINGS_WRITE)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let wanted: PublicAddress = parse(&body)?;
    let tenant = scope.tenant().0;
    let data = Data::new()
        .actor(&auth.actor())
        .word("setting", "public_address")
        .flag("enabled", wanted.address.is_some());
    let tx = db.tenant_tx(scope, OP).await?;
    let response = once(tx, OP, &key, &body, async move |tx| {
        lynerrum_storefront::save_public_address(tx, wanted.address.as_deref()).await?;
        append(tx, Kind::SettingsChanged, tenant, data)
            .await
            .map_err(|error| Problem::internal(&error))?;
        Ok(wanted)
    })
    .await?;
    Ok(changed(response))
}

/// The address that the visitor opened, such as `https://shop.example.test`. Use it
/// only after [`Shop`] has found the host, so that callers cannot choose it.
fn address(state: &AppState, headers: &HeaderMap) -> Result<String, Problem> {
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::to_ascii_lowercase)
        .filter(|host| {
            host.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
        })
        .ok_or_else(Problem::not_found)?;
    let scheme = if state.settings.secure_cookies {
        "https"
    } else {
        "http"
    };
    Ok(format!("{scheme}://{host}"))
}

fn public(kind: &'static str, body: String) -> Response {
    let mut response = body.into_response();
    let headers = response.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(kind));
    headers.insert(
        CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=3600"),
    );
    response
}

async fn robots(
    State(state): State<AppState>,
    shop: Result<Shop, Problem>,
    headers: HeaderMap,
) -> Result<Response, Problem> {
    let landing = state
        .settings
        .web
        .as_ref()
        .is_some_and(|web| web.has_welcome());
    if landing && crate::console::at_console(&state, &headers).is_some() {
        return Ok(public(
            "text/plain; charset=utf-8",
            "User-agent: *\nDisallow: /console/\nDisallow: /operator\n".to_owned(),
        ));
    }
    shop?;
    let address = address(&state, &headers)?;
    Ok(public(
        "text/plain; charset=utf-8",
        format!(
            "User-agent: *\nDisallow: /account\nDisallow: /cart\nDisallow: /checkout\n\
             Disallow: /console/\nDisallow: /desk\nDisallow: /operator\nDisallow: /orders\n\
             Disallow: /panel/\nDisallow: /search\nDisallow: /shop/\nDisallow: /trade\n\
             Disallow: /v1/\n\nSitemap: {address}/sitemap.xml\n"
        ),
    ))
}

async fn sitemap(
    State(state): State<AppState>,
    shop: Shop,
    headers: HeaderMap,
) -> Result<Response, Problem> {
    let address = address(&state, &headers)?;
    let mut tx = state.db.tenant_tx(&shop.scope, "shop.sitemap").await?;
    let categories = join::catalogue(&mut tx, &[]).await?.categories;
    let products = join::product_slugs(&mut tx).await?;
    let paths = std::iter::once("/".to_owned())
        .chain(categories.iter().map(|c| format!("/c/{}", c.slug)))
        .chain(products.iter().map(|slug| format!("/p/{slug}")));
    let mut body = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    for path in paths {
        let url = lynerrum_storefront::escape(&format!("{address}{path}"));
        body.push_str(&format!("<url><loc>{url}</loc></url>\n"));
    }
    body.push_str("</urlset>\n");
    Ok(public("application/xml", body))
}
