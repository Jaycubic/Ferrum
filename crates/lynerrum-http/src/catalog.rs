// SPDX-License-Identifier: AGPL-3.0-only
//! Products, categories, media and search.

mod import;
mod listing;

pub use listing::find_product;

use axum::Json;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::rejection::{BytesRejection, PathRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post, put};
use lynerrum_catalog::{
    CatalogError, Category, CategoryInput, MAX_PIXELS, MAX_UPLOAD, Media, Product, ProductInput,
    ProductState, Sort,
};
use lynerrum_db::{Db, TenantTx};
use lynerrum_tenancy::limits::Resource;
use serde::Deserialize;
use tokio::sync::Semaphore;
use utoipa::OpenApi;
use uuid::Uuid;

use crate::auth::{Auth, CATALOG_READ, CATALOG_WRITE};
use crate::body::{Page, idempotency_key, ids, limit, once, parse, query, read};
use crate::problem::Problem;
use crate::shop::Shop;
use crate::state::AppState;

#[derive(OpenApi)]
#[openapi(paths(
    list,
    create,
    show,
    update,
    archive,
    categories,
    create_category,
    update_category,
    delete_category,
    upload,
    picture,
    import::products,
    listing::products,
    listing::product
))]
pub struct Api;

/// A product with 200 variants and a long description.
const MAX_PRODUCT: usize = 512 * 1024;
const MAX_IMPORT: usize = 4 * 1024 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/products",
            get(list)
                .post(create)
                .layer(DefaultBodyLimit::max(MAX_PRODUCT)),
        )
        .route(
            "/v1/products/{id}",
            get(show)
                .put(update)
                .delete(archive)
                .layer(DefaultBodyLimit::max(MAX_PRODUCT)),
        )
        .route("/v1/categories", get(categories).post(create_category))
        .route(
            "/v1/categories/{id}",
            put(update_category).delete(delete_category),
        )
        .route(
            "/v1/media",
            post(upload).layer(DefaultBodyLimit::max(MAX_UPLOAD)),
        )
        .route("/media/{name}", get(picture))
        .route(
            "/v1/imports/products",
            post(import::products).layer(DefaultBodyLimit::max(MAX_IMPORT)),
        )
        .route("/shop/products", get(listing::products))
        .route("/shop/products/{slug}", get(listing::product))
}

impl From<CatalogError> for Problem {
    fn from(error: CatalogError) -> Self {
        let detail = format!("{}.", sentence(&error.to_string()));
        match error {
            CatalogError::Invalid(_)
            | CatalogError::UnknownCategory(_)
            | CatalogError::UnknownMedia(_)
            | CatalogError::UnknownVariant(_) => Self::invalid_body(error),
            CatalogError::NotFound => Self::not_found(),
            CatalogError::SlugTaken(_) => Self::conflict("slug_taken", detail),
            CatalogError::SkuTaken(_) => Self::conflict("sku_taken", detail),
            CatalogError::HasChildren => Self::conflict("has_children", detail),
            CatalogError::Circle => Self::refused("category_circle", detail),
            CatalogError::Conflict => Self::conflict(
                "changed_meanwhile",
                "Another request changed the same things. Look again and repeat.",
            ),
            CatalogError::NotAPicture => Self::refused("not_a_picture", detail),
            CatalogError::TooManyPixels => Self::refused(
                "too_many_pixels",
                format!("The picture may have at most {MAX_PIXELS} pixels."),
            ),
            CatalogError::Encoding => Self::internal(&error),
            CatalogError::Db(error) => error.into(),
        }
    }
}

/// Begins with a capital letter, as sentences do.
pub fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The request of a change, for its `Idempotency-Key`: the same body for another
/// thing is another request.
pub fn with_path(path: &dyn std::fmt::Display, body: &[u8]) -> Vec<u8> {
    let mut request = path.to_string().into_bytes();
    request.push(b'\n');
    request.extend_from_slice(body);
    request
}

/// Changing something answers 200, where [`once`] answers 201 for something new.
pub fn changed(answer: Result<Response, Problem>) -> Result<Response, Problem> {
    answer.map(|mut response| {
        if response.status() == StatusCode::CREATED {
            *response.status_mut() = StatusCode::OK;
        }
        response
    })
}

/// The most products that a search in the desk narrows another list to.
const MAX_MATCHES: usize = 1_000;

/// The products that match the words staff typed, in any state. `None` when they
/// typed nothing.
pub async fn matching_products(
    tx: &mut TenantTx,
    words: Option<&str>,
) -> Result<Option<Vec<Uuid>>, Problem> {
    let Some(words) = words.map(str::trim).filter(|words| !words.is_empty()) else {
        return Ok(None);
    };
    let query = lynerrum_catalog::Query {
        words: Some(words.to_owned()),
        sort: Sort::Relevance,
        limit: MAX_MATCHES,
        ..lynerrum_catalog::Query::default()
    };
    Ok(Some(lynerrum_catalog::search(tx, &query).await?.ids))
}

/// Refuses a tax class that has no rates, which would make the product impossible to
/// price.
async fn check_tax_class(tx: &mut TenantTx, class: &str) -> Result<(), Problem> {
    let known = lynerrum_pricing::tax_classes(tx).await?;
    if known.iter().any(|known| known.code == class) {
        return Ok(());
    }
    let codes: Vec<&str> = known.iter().map(|known| known.code.as_str()).collect();
    Err(Problem::invalid_body(format!(
        "`tax_class` must be one of {}",
        codes.join(", ")
    )))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProductFilter {
    q: Option<String>,
    state: Option<ProductState>,
    category: Option<Uuid>,
    limit: Option<u32>,
    after: Option<String>,
}

/// Products in any state: the best matches first, or the newest without words.
#[utoipa::path(get, path = "/v1/products", tag = "catalogue",
    params(
        ("q" = Option<String>, Query, description = "Words, a SKU or part of one"),
        ("state" = Option<ProductState>, Query),
        ("category" = Option<Uuid>, Query, description = "With the categories inside it"),
        ("limit" = Option<u32>, Query, description = "1 to 100, normally 50"),
        ("after" = Option<String>, Query, description = "`next` of the page before"),
    ),
    responses(
        (status = 200, description = "One page", body = Page<Product>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["catalog:read"])))]
pub async fn list(
    State(db): State<Db>,
    auth: Auth,
    filter: Result<Query<ProductFilter>, QueryRejection>,
) -> Result<Json<Page<Product>>, Problem> {
    let scope = auth.require(CATALOG_READ)?;
    let filter = query(filter)?;
    let limit = usize::try_from(limit(filter.limit)?).unwrap_or(50);
    let mut tx = db.tenant_tx(scope, "catalog.list").await?;
    let categories = match filter.category {
        Some(id) => Some(lynerrum_catalog::descendants(&mut tx, &[id]).await?),
        None => None,
    };
    let found = lynerrum_catalog::search(
        &mut tx,
        &lynerrum_catalog::Query {
            words: filter.q,
            states: filter.state.into_iter().collect(),
            categories,
            sort: Sort::Relevance,
            after: filter.after,
            limit,
            ..lynerrum_catalog::Query::default()
        },
    )
    .await?;
    Ok(Json(Page {
        items: lynerrum_catalog::products(&mut tx, &found.ids).await?,
        next: found.next,
    }))
}

#[utoipa::path(post, path = "/v1/products", tag = "catalogue",
    request_body = ProductInput,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The new product", body = Product),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["catalog:write"])))]
pub async fn create(
    State(db): State<Db>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "catalog.create";
    let scope = auth.require(CATALOG_WRITE)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: ProductInput = parse(&body)?;
    let tx = db.tenant_tx(scope, OP).await?;
    once(tx, OP, &key, &body, async move |tx| {
        check_tax_class(tx, &input.tax_class).await?;
        crate::console::room(tx, Resource::Products, 1).await?;
        Ok(lynerrum_catalog::create_product(tx, &input).await?)
    })
    .await
}

#[utoipa::path(get, path = "/v1/products/{id}", tag = "catalogue",
    params(("id" = Uuid, Path)),
    responses(
        (status = 200, description = "The product", body = Product),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["catalog:read"])))]
pub async fn show(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<Json<Product>, Problem> {
    let scope = auth.require(CATALOG_READ)?;
    let id = ids(path)?;
    let mut tx = db.tenant_tx(scope, "catalog.show").await?;
    Ok(Json(lynerrum_catalog::product(&mut tx, id).await?))
}

/// Replaces a product. A variant that is left out is no longer sold.
#[utoipa::path(put, path = "/v1/products/{id}", tag = "catalogue",
    request_body = ProductInput,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The changed product", body = Product),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["catalog:write"])))]
pub async fn update(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "catalog.update";
    let scope = auth.require(CATALOG_WRITE)?;
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: ProductInput = parse(&body)?;
    let tx = db.tenant_tx(scope, OP).await?;
    changed(
        once(tx, OP, &key, &with_path(&id, &body), async move |tx| {
            check_tax_class(tx, &input.tax_class).await?;
            let product = lynerrum_catalog::update_product(tx, id, &input).await?;
            // Other variants can mean another lowest price.
            lynerrum_pricing::refresh_product(tx, id).await?;
            Ok(product)
        })
        .await,
    )
}

/// Takes a product out of the shop. It stays for the records.
#[utoipa::path(delete, path = "/v1/products/{id}", tag = "catalogue",
    params(("id" = Uuid, Path)),
    responses(
        (status = 204, description = "Archived"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["catalog:write"])))]
pub async fn archive(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<StatusCode, Problem> {
    let scope = auth.require(CATALOG_WRITE)?;
    let id = ids(path)?;
    let mut tx = db.tenant_tx(scope, "catalog.archive").await?;
    lynerrum_catalog::archive_product(&mut tx, id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The whole tree as a list.
#[utoipa::path(get, path = "/v1/categories", tag = "catalogue",
    responses(
        (status = 200, description = "By position, then name", body = Vec<Category>),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["catalog:read"])))]
pub async fn categories(State(db): State<Db>, auth: Auth) -> Result<Json<Vec<Category>>, Problem> {
    let scope = auth.require(CATALOG_READ)?;
    let mut tx = db.tenant_tx(scope, "catalog.categories").await?;
    Ok(Json(lynerrum_catalog::categories(&mut tx).await?))
}

#[utoipa::path(post, path = "/v1/categories", tag = "catalogue",
    request_body = CategoryInput,
    params(("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The new category", body = Category),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["catalog:write"])))]
pub async fn create_category(
    State(db): State<Db>,
    auth: Auth,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "catalog.create_category";
    let scope = auth.require(CATALOG_WRITE)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: CategoryInput = parse(&body)?;
    let tx = db.tenant_tx(scope, OP).await?;
    once(tx, OP, &key, &body, async move |tx| {
        Ok(lynerrum_catalog::create_category(tx, &input).await?)
    })
    .await
}

#[utoipa::path(put, path = "/v1/categories/{id}", tag = "catalogue",
    request_body = CategoryInput,
    params(("id" = Uuid, Path), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 200, description = "The changed category", body = Category),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["catalog:write"])))]
pub async fn update_category(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "catalog.update_category";
    let scope = auth.require(CATALOG_WRITE)?;
    let id = ids(path)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let input: CategoryInput = parse(&body)?;
    let tx = db.tenant_tx(scope, OP).await?;
    changed(
        once(tx, OP, &key, &with_path(&id, &body), async move |tx| {
            Ok(lynerrum_catalog::update_category(tx, id, &input).await?)
        })
        .await,
    )
}

/// Deletes a category that has none inside it. Its products stay.
#[utoipa::path(delete, path = "/v1/categories/{id}", tag = "catalogue",
    params(("id" = Uuid, Path)),
    responses(
        (status = 204, description = "Deleted"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["catalog:write"])))]
pub async fn delete_category(
    State(db): State<Db>,
    auth: Auth,
    path: Result<Path<Uuid>, PathRejection>,
) -> Result<StatusCode, Problem> {
    let scope = auth.require(CATALOG_WRITE)?;
    let id = ids(path)?;
    let mut tx = db.tenant_tx(scope, "catalog.delete_category").await?;
    lynerrum_catalog::delete_category(&mut tx, id).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Unpacking a picture can take a few hundred megabytes and a whole processor.
static DECODERS: Semaphore = Semaphore::const_new(2);

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadOptions {
    #[serde(default)]
    alt: String,
}

/// Takes a picture of up to 10 MB and draws it anew in several widths. Camera data,
/// places and everything else that is not a pixel are dropped.
#[utoipa::path(post, path = "/v1/media", tag = "catalogue",
    request_body(content(("image/png"), ("image/jpeg"), ("image/webp"))),
    params(("alt" = Option<String>, Query, description = "What the picture shows, for people who cannot see it"), ("Idempotency-Key" = String, Header, description = "8 to 128 visible ASCII characters")),
    responses(
        (status = 201, description = "The picture", body = Media),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ),
    security(("key" = ["catalog:write"])))]
pub async fn upload(
    State(db): State<Db>,
    auth: Auth,
    options: Result<Query<UploadOptions>, QueryRejection>,
    headers: HeaderMap,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Problem> {
    const OP: &str = "catalog.upload";
    let scope = auth.require(CATALOG_WRITE)?;
    let UploadOptions { alt } = query(options)?;
    let key = idempotency_key(&headers)?;
    let body = read(body)?;
    let request = with_path(&alt, &body);
    let size = i64::try_from(body.len()).unwrap_or(i64::MAX);
    // Before the transaction, which must not wait for this. The permit goes with the
    // work, because the work goes on when the caller leaves.
    let permit = DECODERS
        .acquire()
        .await
        .map_err(|error| Problem::internal(&error))?;
    let picture = tokio::task::spawn_blocking(move || {
        let picture = lynerrum_catalog::process(&body);
        drop(permit);
        picture
    })
    .await
    .map_err(|error| Problem::internal(&error))??;
    let tx = db.tenant_tx(scope, OP).await?;
    once(tx, OP, &key, &request, async move |tx| {
        crate::console::room(tx, Resource::Storage, size).await?;
        Ok(lynerrum_catalog::store_media(tx, &picture, &alt).await?)
    })
    .await
}

/// A picture's file. It never changes, so browsers and caches may keep it.
#[utoipa::path(get, path = "/media/{name}", tag = "shop",
    params(("name" = String, Path, description = "`{id}-{width}.jpg` or `.webp`, as in `Media.url`")),
    responses(
        (status = 200, description = "The file", body = Vec<u8>, content_type = "image/jpeg"),
        (status = "4XX", description = "Refused", body = Problem, content_type = "application/problem+json"),
        (status = "5XX", description = "Failed", body = Problem, content_type = "application/problem+json"),
    ))]
pub async fn picture(
    State(db): State<Db>,
    shop: Shop,
    path: Result<Path<String>, PathRejection>,
) -> Result<Response, Problem> {
    let name = ids(path)?;
    let (id, width) = picture_name(&name).ok_or_else(Problem::not_found)?;
    let mut tx = db.tenant_tx(&shop.scope, "catalog.picture").await?;
    let file = lynerrum_catalog::media_file(&mut tx, id, width)
        .await?
        .ok_or_else(Problem::not_found)?;
    drop(tx);
    let content_type =
        HeaderValue::from_str(&file.content_type).map_err(|error| Problem::internal(&error))?;
    let mut response = Response::new(Body::from(file.bytes));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, content_type);
    for (name, value) in [
        (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        // Opened by itself, a file can load and run nothing.
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; frame-ancestors 'none'; sandbox",
        ),
        // Elements show it on the pages of other sites.
        (
            header::HeaderName::from_static("cross-origin-resource-policy"),
            "cross-origin",
        ),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    Ok(response)
}

/// `{id}-{width}.{extension}`
fn picture_name(name: &str) -> Option<(Uuid, i32)> {
    let (stem, extension) = name.rsplit_once('.')?;
    let (id, width) = stem.rsplit_once('-')?;
    let width: i32 = width.parse().ok().filter(|width| *width > 0)?;
    matches!(extension, "jpg" | "webp").then_some((Uuid::parse_str(id).ok()?, width))
}
