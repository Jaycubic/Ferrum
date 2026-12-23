// SPDX-License-Identifier: AGPL-3.0-only
//! Writes a shop's title, description, structured data and first data into the page
//! that the web interface was built into.
//!
//! Two rules keep text from a shop from becoming code. Text between tags and in
//! attributes goes through [`escape`]. Data in a `<script>` goes through [`json`],
//! which leaves no `<` in it, so no text can end the element. Such blocks are not
//! JavaScript, so browsers never run them and a content policy need not allow them.

use lynerrum_kernel::Money;
use serde_json::{Map, Value, json};

use crate::{Density, Mode, Theme};

/// Longest description that search engines show.
const MAX_DESCRIPTION: usize = 300;

/// A built HTML page, cut at the places where Lynerrum writes.
#[derive(Clone, Debug)]
pub struct Template {
    /// Up to and including `<html`.
    start: String,
    /// From the attributes of `<html` to the place of the title.
    top: String,
    middle: String,
    end: String,
}

impl Template {
    /// Reads a page made by the web build. Its title may stand between
    /// `<!--lynerrum:head-->` and `<!--/lynerrum:head-->`, and `<!--lynerrum:data-->`
    /// marks the place of the data.
    pub fn new(html: &str) -> Result<Self, &'static str> {
        const OPEN: &str = "<!--lynerrum:head-->";
        const CLOSE: &str = "<!--/lynerrum:head-->";
        const DATA: &str = "<!--lynerrum:data-->";
        let at = html.find("<html").ok_or("it has no <html>")? + "<html".len();
        let (start, rest) = html.split_at(at);
        let (top, rest) = match rest.split_once(OPEN) {
            Some((top, rest)) => {
                let (_, rest) = rest.split_once(CLOSE).ok_or("its head mark never ends")?;
                (top.to_owned(), rest)
            }
            None => {
                let (top, rest) = rest.split_once("</head>").ok_or("it has no </head>")?;
                (without_title(top), rest)
            }
        };
        let marked = html.contains(OPEN);
        let (middle, end) = match rest.split_once(DATA) {
            Some((middle, end)) => (middle, end.to_owned()),
            None => {
                let (middle, end) = rest.split_once("</body>").ok_or("it has no </body>")?;
                (middle, format!("</body>{end}"))
            }
        };
        let middle = if marked {
            middle.to_owned()
        } else {
            format!("</head>{middle}")
        };
        Ok(Self {
            start: start.to_owned(),
            top,
            middle,
            end,
        })
    }

    /// Puts the page together. `head` and `data` must already be safe HTML.
    #[must_use]
    pub fn render(&self, attributes: &str, head: &str, data: &str) -> String {
        [
            &self.start,
            attributes,
            &self.top,
            head,
            &self.middle,
            data,
            &self.end,
        ]
        .concat()
    }
}

fn without_title(head: &str) -> String {
    match (head.find("<title>"), head.find("</title>")) {
        (Some(from), Some(to)) if from < to => {
            format!("{}{}", &head[..from], &head[to + "</title>".len()..])
        }
        _ => head.to_owned(),
    }
}

/// Text as it may stand between tags or in a quoted attribute.
#[must_use]
pub fn escape(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => safe.push_str("&amp;"),
            '<' => safe.push_str("&lt;"),
            '>' => safe.push_str("&gt;"),
            '"' => safe.push_str("&quot;"),
            '\'' => safe.push_str("&#39;"),
            _ => safe.push(c),
        }
    }
    safe
}

/// JSON as it may stand in a `<script>`. These characters occur only inside
/// strings, where the escaped form means the same.
fn json(value: &Value) -> String {
    let mut safe = String::new();
    for c in value.to_string().chars() {
        match c {
            '<' => safe.push_str("\\u003c"),
            '>' => safe.push_str("\\u003e"),
            '&' => safe.push_str("\\u0026"),
            '\u{2028}' => safe.push_str("\\u2028"),
            '\u{2029}' => safe.push_str("\\u2029"),
            _ => safe.push(c),
        }
    }
    safe
}

/// The first data of a page: what each address of the API would answer.
#[must_use]
pub fn data_script(answers: Map<String, Value>) -> String {
    format!(
        "<script type=\"application/json\" id=\"lynerrum-data\">{}</script>",
        json(&Value::Object(answers))
    )
}

/// The theme as rules, for the moment before the web interface starts.
#[must_use]
pub fn theme_rules(theme: &Theme) -> String {
    let css = theme.css();
    let rules = |vars: &std::collections::BTreeMap<&str, String>| {
        vars.iter()
            .map(|(name, value)| format!("{name}:{value}"))
            .collect::<Vec<_>>()
            .join(";")
    };
    format!(
        ":root{{{}}}:root[data-mode=\"dark\"]{{{}}}",
        rules(&css.light),
        rules(&css.dark)
    )
}

/// `css` must come from [`theme_rules`].
#[must_use]
pub fn style_tag(css: &str) -> String {
    format!("<style>{css}</style>")
}

/// What a page says about itself to search engines and link previews.
#[derive(Clone, Debug, Default)]
pub struct Head {
    pub title: String,
    pub description: Option<String>,
    pub site: String,
    /// The full address of this page. Without one, search engines are asked not to
    /// list it.
    pub canonical: Option<String>,
    /// Full address of a picture.
    pub image: Option<String>,
    pub crumbs: Vec<Crumb>,
    pub product: Option<ProductHead>,
}

#[derive(Clone, Debug)]
pub struct Crumb {
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug)]
pub struct ProductHead {
    pub name: String,
    pub brand: Option<String>,
    pub sku: Option<String>,
    pub images: Vec<String>,
    pub offer: Option<Offer>,
    /// Average in tenths of a star, and how many reviews.
    pub rating: Option<(u32, u64)>,
}

#[derive(Clone, Debug)]
pub struct Offer {
    pub from: Money,
    pub to: Money,
    pub variants: usize,
    pub in_stock: bool,
}

impl Head {
    #[must_use]
    pub fn html(&self) -> String {
        let mut out = format!("<title>{}</title>", escape(&self.title));
        let mut meta = |kind: &str, name: &str, content: &str| {
            out.push_str(&format!(
                "<meta {kind}=\"{name}\" content=\"{}\">",
                escape(content)
            ));
        };
        let description = self.description.as_deref().map(shorten);
        if let Some(text) = &description {
            meta("name", "description", text);
            meta("property", "og:description", text);
        }
        meta("property", "og:title", &self.title);
        meta("property", "og:site_name", &self.site);
        let kind = if self.product.is_some() {
            "product"
        } else {
            "website"
        };
        meta("property", "og:type", kind);
        if let Some(image) = &self.image {
            meta("property", "og:image", image);
        }
        match &self.canonical {
            Some(url) => {
                meta("property", "og:url", url);
                out.push_str(&format!(
                    "<link rel=\"canonical\" href=\"{}\">",
                    escape(url)
                ));
            }
            None => meta("name", "robots", "noindex"),
        }
        if let Some(product) = &self.product {
            out.push_str(&ld(&self.product_data(product, description.as_deref())));
        }
        if !self.crumbs.is_empty() {
            out.push_str(&ld(&self.crumb_data()));
        }
        out
    }

    fn product_data(&self, product: &ProductHead, description: Option<&str>) -> Value {
        let mut data = json!({
            "@context": "https://schema.org",
            "@type": "Product",
            "name": product.name,
        });
        let mut set = |name: &str, value: Option<Value>| {
            if let (Some(value), Some(map)) = (value, data.as_object_mut()) {
                map.insert(name.to_owned(), value);
            }
        };
        set("description", description.map(Value::from));
        set("url", self.canonical.clone().map(Value::from));
        set("sku", product.sku.clone().map(Value::from));
        set(
            "brand",
            product
                .brand
                .as_ref()
                .map(|name| json!({ "@type": "Brand", "name": name })),
        );
        set(
            "image",
            (!product.images.is_empty()).then(|| json!(product.images)),
        );
        set("offers", product.offer.as_ref().map(|o| o.data(self)));
        set(
            "aggregateRating",
            product
                .rating
                .filter(|(_, count)| *count > 0)
                .map(|(tenths, count)| {
                    json!({
                        "@type": "AggregateRating",
                        "ratingValue": format!("{}.{}", tenths / 10, tenths % 10),
                        "reviewCount": count,
                    })
                }),
        );
        data
    }

    fn crumb_data(&self) -> Value {
        let items: Vec<Value> = self
            .crumbs
            .iter()
            .zip(1..)
            .map(|(crumb, position): (_, u32)| {
                json!({
                    "@type": "ListItem", "position": position,
                    "name": crumb.name, "item": crumb.url,
                })
            })
            .collect();
        json!({
            "@context": "https://schema.org",
            "@type": "BreadcrumbList",
            "itemListElement": items,
        })
    }
}

impl Offer {
    fn data(&self, head: &Head) -> Value {
        let stock = if self.in_stock {
            "https://schema.org/InStock"
        } else {
            "https://schema.org/OutOfStock"
        };
        let currency = self.from.currency().code();
        if self.from == self.to {
            json!({
                "@type": "Offer", "price": decimal(self.from), "priceCurrency": currency,
                "availability": stock, "url": head.canonical,
            })
        } else {
            json!({
                "@type": "AggregateOffer", "lowPrice": decimal(self.from),
                "highPrice": decimal(self.to), "offerCount": self.variants,
                "priceCurrency": currency, "availability": stock, "url": head.canonical,
            })
        }
    }
}

fn ld(data: &Value) -> String {
    format!(
        "<script type=\"application/ld+json\">{}</script>",
        json(data)
    )
}

/// Whole units and minor units with a point, as schema.org asks: 129900 paise are
/// `1299.00`.
fn decimal(money: Money) -> String {
    let places = usize::from(money.currency().exponent());
    let digits = money.minor().unsigned_abs().to_string();
    let sign = if money.minor() < 0 { "-" } else { "" };
    if places == 0 {
        return format!("{sign}{digits}");
    }
    let digits = format!("{digits:0>width$}", width = places + 1);
    let (whole, part) = digits.split_at(digits.len() - places);
    format!("{sign}{whole}.{part}")
}

fn shorten(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= MAX_DESCRIPTION {
        return text;
    }
    let cut: String = text.chars().take(MAX_DESCRIPTION).collect();
    let end = cut.rfind(' ').unwrap_or(cut.len());
    format!("{}…", &cut[..end])
}

/// Attributes for `<html>`, with a space before each. The first of two equal
/// attributes counts, so these replace what the build wrote.
#[must_use]
pub fn attributes(theme: &Theme, locale: &str) -> String {
    let mode = match theme.mode {
        // The web interface asks the browser.
        Mode::Auto => "",
        Mode::Light => " data-mode=\"light\"",
        Mode::Dark => " data-mode=\"dark\"",
    };
    let density = match theme.density {
        Density::Comfortable => "comfortable",
        Density::Compact => "compact",
    };
    format!(
        " lang=\"{}\"{mode} data-density=\"{density}\"",
        escape(locale)
    )
}

#[cfg(test)]
mod tests {
    use lynerrum_kernel::Currency;
    use proptest::prelude::*;

    use super::*;

    const BUILT: &str = "<!doctype html>\n<html lang=\"en-IN\" data-app=\"store\">\n<head>\n\
        <!--lynerrum:head-->\n<title>Shop</title>\n<!--/lynerrum:head-->\n\
        <script type=\"module\" src=\"/assets/a.js\"></script></head>\n<body>\
        <div id=\"root\"></div><!--lynerrum:data--></body></html>";

    fn inr(minor: i64) -> Money {
        Money::new(minor, Currency::INR)
    }

    fn head(text: &str) -> Head {
        Head {
            title: text.to_owned(),
            description: Some(text.to_owned()),
            site: text.to_owned(),
            canonical: Some("https://shop.example.test/p/x".to_owned()),
            image: Some(text.to_owned()),
            crumbs: vec![Crumb {
                name: text.to_owned(),
                url: "https://shop.example.test/".to_owned(),
            }],
            product: Some(ProductHead {
                name: text.to_owned(),
                brand: Some(text.to_owned()),
                sku: Some(text.to_owned()),
                images: vec![text.to_owned()],
                offer: Some(Offer {
                    from: inr(129_900),
                    to: inr(129_900),
                    variants: 1,
                    in_stock: true,
                }),
                rating: Some((45, 10)),
            }),
        }
    }

    fn page(text: &str) -> String {
        let answers = Map::from_iter([("/shop/info".to_owned(), json!({ "name": text }))]);
        Template::new(BUILT)
            .unwrap()
            .render("", &head(text).html(), &data_script(answers))
    }

    /// The parts between tags and the tags themselves, as a browser would cut them
    /// for a page whose scripts have no `<` in them.
    fn tags(html: &str) -> Vec<String> {
        html.split('<')
            .skip(1)
            .map(|part| part.split([' ', '>']).next().unwrap().to_owned())
            .collect()
    }

    const HOSTILE: &[&str] = &[
        "</script><script>alert(1)</script>",
        "</title><img src=x onerror=alert(1)>",
        "\" onload=\"alert(1)",
        "' onload='alert(1)",
        "<!--<script>",
        "-->",
        "]]>",
        "\u{2028}alert(1)\u{2029}",
        "&lt;script&gt;",
        "\\u003cscript\\u003e",
        "</SCRIPT >",
        "\\\"</script>",
        "<!--lynerrum:data-->",
    ];

    #[test]
    fn hostile_text_never_becomes_a_tag() {
        let clean = tags(&page("x"));
        for text in HOSTILE {
            let html = page(text);
            assert_eq!(tags(&html), clean, "{text}");
            assert!(!html.contains("onerror=alert(1)>"), "{text}");
        }
    }

    #[test]
    fn hostile_text_arrives_unchanged_as_data() {
        for text in HOSTILE {
            let html = page(text);
            let open = "<script type=\"application/json\" id=\"lynerrum-data\">";
            let (_, rest) = html.split_once(open).unwrap();
            let (data, _) = rest.split_once("</script>").unwrap();
            let data: Value = serde_json::from_str(data).unwrap();
            assert_eq!(data["/shop/info"]["name"], **text);
        }
    }

    proptest! {
        #[test]
        fn any_text_keeps_the_page_whole(text in "[<>&\"'/!\\-a-z \\\\\u{2028}]{0,40}") {
            prop_assert_eq!(tags(&page(&text)), tags(&page("x")));
        }
    }

    #[test]
    fn a_product_is_described_for_search_engines() {
        let html = page("Blue shirt");
        assert!(html.contains("<title>Blue shirt</title>"));
        assert!(!html.contains("<title>Shop</title>"));
        assert!(html.contains("\"price\":\"1299.00\""));
        assert!(html.contains("\"priceCurrency\":\"INR\""));
        assert!(html.contains("\"ratingValue\":\"4.5\""));
        assert!(html.contains("BreadcrumbList"));
        let link = "<link rel=\"canonical\" href=\"https://shop.example.test/p/x\">";
        assert!(html.contains(link));
        assert!(!html.contains("noindex"));
    }

    #[test]
    fn pages_without_marks_are_understood_too() {
        let plain = "<!doctype html><html><head><title>Old</title><meta charset=\"utf-8\">\
            </head><body><div id=\"root\"></div></body></html>";
        let html =
            Template::new(plain)
                .unwrap()
                .render(" lang=\"hi-IN\"", "<title>New</title>", "D");
        assert_eq!(
            html,
            "<!doctype html><html lang=\"hi-IN\"><head><meta charset=\"utf-8\"><title>New</title>\
             </head><body><div id=\"root\"></div>D</body></html>"
        );
        assert!(Template::new("hello").is_err());
    }

    #[test]
    fn amounts_are_written_exactly() {
        let usd = |minor, code| decimal(Money::new(minor, Currency::parse(code).unwrap()));
        assert_eq!(usd(5, "INR"), "0.05");
        assert_eq!(usd(0, "INR"), "0.00");
        assert_eq!(usd(129_900, "JPY"), "129900");
        assert_eq!(usd(1_234_567, "KWD"), "1234.567");
    }

    #[test]
    fn theme_rules_hold_nothing_that_could_leave_the_style() {
        let css = theme_rules(&Theme::default());
        assert!(!css.contains(['<', '>', '\\', '@']));
        assert!(css.starts_with(":root{--ly-accent:#"));
    }
}
