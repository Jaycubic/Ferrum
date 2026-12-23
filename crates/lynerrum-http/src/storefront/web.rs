// SPDX-License-Identifier: AGPL-3.0-only
//! The files of the web interface, and the pages made from them.
//!
//! All files are read once, when the server starts. A request is looked up among
//! those names, so no path from a request ever reaches the file system.

use std::collections::HashMap;
use std::path::Path;
use std::{fmt, fs, io};

use axum::body::Bytes;
use axum::extract::{FromRequestParts as _, Request, State};
use axum::http::header::{
    ACCEPT_ENCODING, ACCESS_CONTROL_ALLOW_ORIGIN, CACHE_CONTROL, CONTENT_ENCODING,
    CONTENT_SECURITY_POLICY, CONTENT_TYPE, ETAG, HeaderName, IF_NONE_MATCH, VARY,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use lynerrum_storefront::{Crumb, Head, Template};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use super::join::{self, ProductPage};
use super::{ShopInfo, address, info};
use crate::problem::{Page, Problem};
use crate::shop::Shop;
use crate::state::AppState;

/// All files together. More than this is not a web interface.
const MAX_TOTAL: usize = 64 * 1024 * 1024;
const MAX_SLUG: usize = 200;
/// Paths of the API. They answer with a problem, never with a page.
const API: [&str; 8] = [
    "/v1",
    "/shop",
    "/trade",
    "/console",
    "/media",
    "/hooks",
    "/health",
    "/openapi.json",
];

struct File {
    kind: &'static str,
    etag: HeaderValue,
    plain: Bytes,
    brotli: Option<Bytes>,
    gzip: Option<Bytes>,
}

/// The built web interface.
pub struct WebFiles {
    store: Template,
    desk: Template,
    trade: Template,
    operator: Template,
    /// The page about Lynerrum itself. A build may leave it out.
    welcome: Option<String>,
    /// By path, such as `/assets/a1b2.js`.
    files: HashMap<String, File>,
}

impl fmt::Debug for WebFiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WebFiles({} files)", self.files.len())
    }
}

fn kind(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, end)| end) {
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("html") => "text/html; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn etag(body: &[u8]) -> Result<HeaderValue, Problem> {
    let hash = URL_SAFE_NO_PAD.encode(&Sha256::digest(body)[..16]);
    HeaderValue::from_str(&format!("\"{hash}\"")).map_err(|error| Problem::internal(&error))
}

impl WebFiles {
    /// Reads the directory that the web build made.
    pub fn load(dir: &Path) -> io::Result<Self> {
        let mut found: HashMap<String, Bytes> = HashMap::new();
        let mut total = 0;
        let mut open = vec![(dir.to_owned(), String::new())];
        while let Some((dir, at)) = open.pop() {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let name = entry.file_name();
                let Some(name) = name.to_str().filter(|name| !name.starts_with('.')) else {
                    continue;
                };
                let path = format!("{at}/{name}");
                // The type of a link is neither, so links are never followed.
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    open.push((entry.path(), path));
                } else if kind.is_file() {
                    let body = fs::read(entry.path())?;
                    total += body.len();
                    if total > MAX_TOTAL {
                        return Err(io::Error::other("it holds more than 64 MB"));
                    }
                    found.insert(path, body.into());
                }
            }
        }
        let mut entry = |name: &str| {
            let html = [format!("/{name}.html"), format!("/{name}/index.html")]
                .iter()
                .find_map(|path| found.remove(path))
                .ok_or_else(|| io::Error::other(format!("{name}.html is missing")))?;
            let html = std::str::from_utf8(&html).map_err(io::Error::other)?;
            Template::new(html).map_err(|reason| io::Error::other(format!("{name}.html: {reason}")))
        };
        let (store, desk) = (entry("index")?, entry("desk")?);
        let (trade, operator) = (entry("trade-desk")?, entry("operator")?);

        // Not one of the files, or every shop would show it.
        let welcome = found
            .remove("/welcome.html")
            .map(|html| String::from_utf8(html.into()).map_err(io::Error::other))
            .transpose()?;

        let packed = |path: &str| path.ends_with(".br") || path.ends_with(".gz");
        let mut files = HashMap::new();
        for (path, plain) in found.iter().filter(|(path, _)| !packed(path)) {
            let file = File {
                kind: kind(path),
                etag: etag(plain).map_err(|_| io::Error::other("a file has no hash"))?,
                plain: plain.clone(),
                brotli: found.get(&format!("{path}.br")).cloned(),
                gzip: found.get(&format!("{path}.gz")).cloned(),
            };
            files.insert(path.clone(), file);
        }
        Ok(Self {
            store,
            desk,
            trade,
            operator,
            welcome,
            files,
        })
    }

    pub(super) fn has_welcome(&self) -> bool {
        self.welcome.is_some()
    }
}

/// True if the browser takes this encoding. Weights other than zero are ignored.
fn takes(headers: &HeaderMap, encoding: &str) -> bool {
    headers
        .get_all(ACCEPT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|part| {
            let mut part = part.split(';').map(str::trim);
            let named = part
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case(encoding));
            let refused = part.any(|p| {
                p.strip_prefix("q=")
                    .and_then(|q| q.parse::<f32>().ok())
                    .is_some_and(|q| q <= 0.0)
            });
            named && !refused
        })
}

fn known(headers: &HeaderMap, etag: &HeaderValue) -> bool {
    let etag = etag.to_str().unwrap_or_default();
    headers
        .get_all(IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|one| one.trim().trim_start_matches("W/") == etag)
}

impl File {
    fn answer(&self, path: &str, asked: &HeaderMap) -> Response {
        let (body, encoding) = match (&self.brotli, &self.gzip) {
            (Some(body), _) if takes(asked, "br") => (body, Some("br")),
            (_, Some(body)) if takes(asked, "gzip") => (body, Some("gzip")),
            _ => (&self.plain, None),
        };
        // Names under /assets hold a hash of the contents, so they never change.
        let hashed = path.starts_with("/assets/");
        let cache = if hashed {
            "public, max-age=31536000, immutable"
        } else {
            "public, max-age=3600"
        };
        let mut response = if known(asked, &self.etag) {
            StatusCode::NOT_MODIFIED.into_response()
        } else {
            let mut response = body.clone().into_response();
            let headers = response.headers_mut();
            headers.insert(CONTENT_TYPE, HeaderValue::from_static(self.kind));
            if let Some(encoding) = encoding {
                headers.insert(CONTENT_ENCODING, HeaderValue::from_static(encoding));
            }
            response
        };
        let headers = response.headers_mut();
        headers.insert(CACHE_CONTROL, HeaderValue::from_static(cache));
        headers.insert(ETAG, self.etag.clone());
        headers.insert(VARY, HeaderValue::from_static("accept-encoding"));
        if for_other_sites(path) {
            headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
            headers.insert(
                HeaderName::from_static("cross-origin-resource-policy"),
                HeaderValue::from_static("cross-origin"),
            );
        }
        // Opened by itself, a picture must not act as a page of the shop.
        if self.kind == "image/svg+xml" {
            headers.insert(
                CONTENT_SECURITY_POLICY,
                HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; sandbox"),
            );
        }
        response
    }
}

/// The built elements, which pages of other sites load. They are the same for everybody
/// and hold no data of a shop. Every other file stays closed to other sites.
fn for_other_sites(path: &str) -> bool {
    path.starts_with("/elements/") && kind(path).starts_with("text/javascript")
}

/// Which rules a page gets. The list of what it may load starts empty.
enum Policy<'a> {
    Store,
    /// Checkout and Trade, where buyers pay: the only pages that may load the payment
    /// provider's script.
    Pays,
    Staff,
    /// May stand in a frame on these sites.
    Panel(&'a [String]),
}

/// The content policy of a page. `style` is the one inline style that it holds.
///
/// Blocks of JSON are data: browsers never run them and do not hold them against
/// `script-src`, so they need no exception here.
fn content_policy(policy: &Policy<'_>, style: Option<&str>) -> String {
    let style = style.map_or_else(String::new, |css| {
        format!(" 'sha256-{}'", STANDARD.encode(Sha256::digest(css)))
    });
    let (script, connect, frame) = match policy {
        Policy::Pays => (
            " https://checkout.razorpay.com",
            " https://api.razorpay.com",
            "https://api.razorpay.com https://checkout.razorpay.com",
        ),
        _ => ("", "", "'none'"),
    };
    // Desk shows a picture before it is uploaded.
    let images = match policy {
        Policy::Staff | Policy::Panel(_) => " blob:",
        _ => "",
    };
    let ancestors = match policy {
        Policy::Panel(origins) if !origins.is_empty() => origins.join(" "),
        _ => "'none'".to_owned(),
    };
    format!(
        "default-src 'none'; script-src 'self'{script}; style-src 'self'{style}; \
         img-src 'self' data:{images}; font-src 'self'; connect-src 'self'{connect}; \
         frame-src {frame}; manifest-src 'self'; form-action 'self'; base-uri 'none'; \
         frame-ancestors {ancestors}"
    )
}

fn html(
    status: StatusCode,
    body: String,
    policy: &str,
    asked: &HeaderMap,
) -> Result<Response, Problem> {
    let etag = etag(body.as_bytes())?;
    let mut response = if status == StatusCode::OK && known(asked, &etag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        (status, body).into_response()
    };
    response.extensions_mut().insert(Page);
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    // Kept, but asked about each time.
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(ETAG, etag);
    headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_str(policy).map_err(|error| Problem::internal(&error))?,
    );
    Ok(response)
}

/// `path` is `root` or lies under it.
fn under(path: &str, root: &str) -> bool {
    path.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Everything that no route of the API answers.
pub async fn page(State(state): State<AppState>, request: Request) -> Result<Response, Problem> {
    let (mut parts, _) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let reads = matches!(parts.method, Method::GET | Method::HEAD);
    let Some(web) = state.settings.web.clone() else {
        return Err(Problem::not_found());
    };
    if !reads || API.iter().any(|root| under(&path, root)) {
        return Err(Problem::not_found());
    }
    if let Some(file) = web.files.get(&path) {
        return Ok(file.answer(&path, &parts.headers));
    }
    // A missing file must not answer with a page.
    let last = path.rsplit('/').next().unwrap_or_default();
    if path.starts_with("/assets/") || last.contains('.') {
        return Err(Problem::not_found());
    }

    if (path == "/" || path == "/welcome")
        && let Some(welcome) = &web.welcome
        && crate::console::at_console(&state, &parts.headers).is_some()
    {
        let policy = content_policy(&Policy::Store, None);
        return html(StatusCode::OK, welcome.clone(), &policy, &parts.headers);
    }

    let staff = [
        ("/desk", "Desk", &web.desk, Policy::Staff),
        ("/trade-desk", "Trade", &web.trade, Policy::Pays),
        ("/operator", "Console", &web.operator, Policy::Staff),
    ];
    for (root, title, template, policy) in staff {
        if under(&path, root) {
            // The operator's page is not for the visitors of a shop.
            if root == "/operator" && crate::console::at_console(&state, &parts.headers).is_none() {
                return Err(Problem::not_found());
            }
            let body = template.render("", &staff_head(title), "");
            let policy = content_policy(&policy, None);
            return html(StatusCode::OK, body, &policy, &parts.headers);
        }
    }

    let shop = Shop::from_request_parts(&mut parts, &state).await?;
    let mut tx = state.db.tenant_tx(&shop.scope, "shop.page").await?;
    let info = info(&mut tx).await?;
    if under(&path, "/panel") {
        let (title, template) = if under(&path, "/panel/desk") {
            ("Desk", &web.desk)
        } else if under(&path, "/panel/trade") {
            ("Trade", &web.trade)
        } else {
            return Err(Problem::not_found());
        };
        let origins = lynerrum_storefront::origins(&mut tx).await?;
        let css = lynerrum_storefront::theme_rules(&info.theme);
        let head = staff_head(title) + &lynerrum_storefront::style_tag(&css);
        let answers = answers(&info, [("panel".to_owned(), json!({ "origins": origins }))])?;
        let body = template.render(
            &lynerrum_storefront::attributes(&info.theme, &info.locale),
            &head,
            &lynerrum_storefront::data_script(answers),
        );
        let policy = content_policy(&Policy::Panel(&origins), Some(&css));
        return html(StatusCode::OK, body, &policy, &parts.headers);
    }

    let address = address(&state, &parts.headers)?;
    let found = match path.strip_prefix("/p/") {
        Some(slug) if is_slug(slug) => join::product(&mut tx, slug).await?,
        _ => None,
    };
    drop(tx);
    let view = view(&info, &address, &path, found);
    let (body, css) = store_page(&web.store, &info, view.head, view.data)?;
    let policy = if under(&path, "/checkout") {
        Policy::Pays
    } else {
        Policy::Store
    };
    let policy = content_policy(&policy, Some(&css));
    html(view.status, body, &policy, &parts.headers)
}

fn is_slug(slug: &str) -> bool {
    (1..=MAX_SLUG).contains(&slug.len())
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn staff_head(title: &str) -> String {
    format!(
        "<title>{}</title><meta name=\"robots\" content=\"noindex\">",
        lynerrum_storefront::escape(title)
    )
}

/// The first data of a page, by the address of the API that would give it.
fn answers(
    info: &ShopInfo,
    more: impl IntoIterator<Item = (String, Value)>,
) -> Result<Map<String, Value>, Problem> {
    let info = serde_json::to_value(info).map_err(|error| Problem::internal(&error))?;
    let mut answers = Map::from_iter([("/shop/info".to_owned(), info)]);
    answers.extend(more);
    Ok(answers)
}

fn store_page(
    template: &Template,
    info: &ShopInfo,
    head: Head,
    data: Option<(String, Value)>,
) -> Result<(String, String), Problem> {
    let css = lynerrum_storefront::theme_rules(&info.theme);
    let body = template.render(
        &lynerrum_storefront::attributes(&info.theme, &info.locale),
        &(head.html() + &lynerrum_storefront::style_tag(&css)),
        &lynerrum_storefront::data_script(answers(info, data)?),
    );
    Ok((body, css))
}

struct View {
    status: StatusCode,
    head: Head,
    data: Option<(String, Value)>,
}

/// What a page of the Store is about.
fn view(info: &ShopInfo, address: &str, path: &str, product: Option<ProductPage>) -> View {
    let full = |url: &str| {
        if url.starts_with('/') {
            format!("{address}{url}")
        } else {
            url.to_owned()
        }
    };
    let home = Crumb {
        name: info.name.clone(),
        url: full("/"),
    };
    let head = Head {
        title: info.name.clone(),
        description: info.tagline.clone(),
        site: info.name.clone(),
        image: info.logo.as_ref().map(|logo| full(&logo.url)),
        ..Head::default()
    };
    let titled = |title: &str| format!("{title} | {}", info.name);
    let missing = || View {
        status: StatusCode::NOT_FOUND,
        head: Head {
            title: titled("Not found"),
            ..head.clone()
        },
        data: None,
    };

    if path == "/" {
        return View {
            status: StatusCode::OK,
            head: Head {
                canonical: Some(full("/")),
                ..head
            },
            data: None,
        };
    }
    if let Some(slug) = path.strip_prefix("/p/") {
        let Some(mut found) = product else {
            return missing();
        };
        for image in &mut found.head.images {
            *image = full(image);
        }
        let mut crumbs = vec![home];
        crumbs.extend(found.category.map(|(name, slug)| Crumb {
            name,
            url: full(&format!("/c/{slug}")),
        }));
        crumbs.push(Crumb {
            name: found.head.name.clone(),
            url: full(path),
        });
        return View {
            status: StatusCode::OK,
            head: Head {
                title: titled(&found.head.name),
                description: found.description,
                site: head.site,
                canonical: Some(full(path)),
                image: found.head.images.first().cloned().or(head.image),
                crumbs,
                product: Some(found.head),
            },
            data: Some((format!("/shop/products/{slug}"), found.data)),
        };
    }
    if let Some(slug) = path.strip_prefix("/c/") {
        let Some(category) = info.categories.iter().find(|c| c.slug == slug) else {
            return missing();
        };
        return View {
            status: StatusCode::OK,
            head: Head {
                title: titled(&category.name),
                canonical: Some(full(path)),
                crumbs: vec![
                    home,
                    Crumb {
                        name: category.name.clone(),
                        url: full(path),
                    },
                ],
                ..head
            },
            data: None,
        };
    }
    // Cart, account and other pages of one person, which nobody should find.
    View {
        status: StatusCode::OK,
        head,
        data: None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use lynerrum_kernel::{Currency, Money};
    use lynerrum_storefront::{Offer, ProductHead, ShopSettings};

    use super::*;

    fn shop() -> ShopInfo {
        let settings = ShopSettings::unset();
        ShopInfo {
            name: "Example Shop".into(),
            tagline: None,
            logo: None,
            currency: settings.currency,
            locale: settings.locale,
            theme_css: settings.theme.css(),
            theme: settings.theme,
            categories: Vec::new(),
            legal: settings.legal,
            payment_methods: Vec::new(),
            home: Vec::new(),
            sign_in: crate::identity::google::SignInOptions { google: false },
        }
    }

    fn product(title: &str) -> ProductPage {
        let price = Money::new(129_900, Currency::INR);
        ProductPage {
            head: ProductHead {
                name: title.to_owned(),
                brand: Some(title.to_owned()),
                sku: None,
                images: vec!["/media/a.webp".into()],
                offer: Some(Offer {
                    from: price,
                    to: price,
                    variants: 1,
                    in_stock: false,
                }),
                rating: None,
            },
            description: Some(title.to_owned()),
            category: Some((title.to_owned(), "shirts".into())),
            data: json!({ "title": title }),
        }
    }

    fn render(title: &str) -> String {
        let template = Template::new(
            "<!doctype html><html><head><!--lynerrum:head--><!--/lynerrum:head--></head>\
             <body><!--lynerrum:data--></body></html>",
        )
        .unwrap();
        let info = shop();
        let view = view(&info, "https://shop.test", "/p/x", Some(product(title)));
        assert_eq!(view.status, StatusCode::OK);
        store_page(&template, &info, view.head, view.data)
            .unwrap()
            .0
    }

    #[test]
    fn a_product_page_carries_its_product() {
        let html = render("Blue shirt");
        for part in [
            "<title>Blue shirt | Example Shop</title>",
            "<link rel=\"canonical\" href=\"https://shop.test/p/x\">",
            "<meta property=\"og:image\" content=\"https://shop.test/media/a.webp\">",
            "\"item\":\"https://shop.test/c/shirts\"",
            "https://schema.org/OutOfStock",
            "\"/shop/products/x\":{\"title\":\"Blue shirt\"}",
        ] {
            assert!(html.contains(part), "{part} is not in {html}");
        }
    }

    #[test]
    fn a_hostile_product_title_adds_no_element() {
        let count = |html: &str| html.matches('<').count();
        let clean = count(&render("x"));
        for title in [
            "</script><script>alert(1)</script>",
            "</title></head><body onload=alert(1)>",
            "\"><img src=x onerror=alert(1)>",
        ] {
            assert_eq!(count(&render(title)), clean, "{title}");
        }
    }

    #[test]
    fn an_unknown_product_or_category_is_a_404() {
        for path in ["/p/none", "/c/none", "/p/", "/c/"] {
            let view = view(&shop(), "https://shop.test", path, None);
            assert_eq!(view.status, StatusCode::NOT_FOUND, "{path}");
            assert!(view.head.html().contains("noindex"));
        }
    }

    fn directives(policy: &str) -> HashMap<&str, &str> {
        policy
            .split("; ")
            .map(|part| part.split_once(' ').unwrap())
            .collect()
    }

    #[test]
    fn only_pages_that_take_payment_may_load_the_provider() {
        let origins = ["https://host.test".to_owned()];
        for policy in [Policy::Store, Policy::Staff, Policy::Panel(&origins)] {
            let policy = content_policy(&policy, None);
            assert!(!policy.contains("razorpay"));
            assert!(!policy.contains("unsafe"));
            assert_eq!(directives(&policy)["script-src"], "'self'");
        }
        let policy = content_policy(&Policy::Pays, None);
        let checkout = directives(&policy);
        assert_eq!(
            checkout["script-src"],
            "'self' https://checkout.razorpay.com"
        );
        assert_eq!(checkout["connect-src"], "'self' https://api.razorpay.com");
        assert_eq!(checkout["frame-ancestors"], "'none'");
        assert_eq!(checkout["default-src"], "'none'");
        assert!(!policy.contains("unsafe"));
    }

    #[test]
    fn encodings_are_read_with_their_weights() {
        let asked =
            |value| HeaderMap::from_iter([(ACCEPT_ENCODING, HeaderValue::from_static(value))]);
        assert!(takes(&asked("gzip, deflate, br"), "br"));
        assert!(takes(&asked("br;q=0.5"), "br"));
        assert!(!takes(&asked("gzip, br;q=0"), "br"));
        assert!(!takes(&asked("brotli"), "br"));
        assert!(!takes(&HeaderMap::new(), "gzip"));
    }
}
