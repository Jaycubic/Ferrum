// SPDX-License-Identifier: AGPL-3.0-only
//! Products from a spreadsheet. One line is one variant; lines with the same
//! `product_slug` are one product. The first line names the columns:
//!
//! `product_slug` and `sku` are required. `title`, `brand`, `categories` (slugs
//! with `|` between), `state`, `hsn`, `tax_class`, `country_of_origin`, `maker` and
//! `description` (an empty line begins a new paragraph) describe the product and are
//! read from its first line. `variant_title`, `barcode`, `weight_grams`,
//! `pack_size`, `active` and `price` describe the variant. `option:Size` and
//! `attribute:Material` are options and attributes by name.
//!
//! A column that is not there leaves what is stored unchanged. So does a variant
//! that is not there.

use std::collections::BTreeMap;

use serde::Serialize;
use utoipa::ToSchema;

use crate::{Block, CatalogError, Category, Product, ProductInput, ProductState, VariantInput};

/// All of them are written in one transaction, which must end before the request does.
pub const MAX_IMPORT_ROWS: usize = 500;
const COLUMNS: [&str; 17] = [
    "product_slug",
    "sku",
    "title",
    "brand",
    "categories",
    "state",
    "hsn",
    "tax_class",
    "country_of_origin",
    "maker",
    "description",
    "variant_title",
    "barcode",
    "weight_grams",
    "pack_size",
    "active",
    "price",
];

/// What is wrong on one line of the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct LineError {
    /// The first line, with the names of the columns, is 1.
    pub line: u64,
    pub detail: String,
}

/// One line, by column name.
#[derive(Clone, Debug)]
pub struct ImportRow {
    pub line: u64,
    cells: BTreeMap<String, String>,
}

/// Reads a file into products: all lines of each, in the order of the file.
pub fn read_csv(file: &[u8]) -> Result<Vec<Vec<ImportRow>>, CatalogError> {
    let invalid = |detail: String| CatalogError::Invalid(detail);
    // Spreadsheet programs like to put this mark in front.
    let file = file.strip_prefix(b"\xef\xbb\xbf").unwrap_or(file);
    let mut reader = csv::Reader::from_reader(file);
    let header = reader
        .headers()
        .map_err(|error| invalid(format!("the file cannot be read: {error}")))?
        .clone();
    let names: Vec<&str> = header.iter().map(str::trim).collect();
    for (i, name) in names.iter().enumerate() {
        let known = COLUMNS.contains(name)
            || name
                .strip_prefix("option:")
                .or_else(|| name.strip_prefix("attribute:"))
                .is_some_and(|rest| !rest.is_empty());
        if !known {
            return Err(invalid(format!("there is no column called `{name}`")));
        }
        if names[..i].contains(name) {
            return Err(invalid(format!("the column `{name}` is there twice")));
        }
    }
    for required in ["product_slug", "sku"] {
        if !names.contains(&required) {
            return Err(invalid(format!("the column `{required}` is missing")));
        }
    }

    let mut products: Vec<Vec<ImportRow>> = Vec::new();
    let mut place: BTreeMap<String, usize> = BTreeMap::new();
    for (count, record) in reader.records().enumerate() {
        if count >= MAX_IMPORT_ROWS {
            return Err(invalid(format!(
                "the file has more than {MAX_IMPORT_ROWS} lines: divide it"
            )));
        }
        let record =
            record.map_err(|error| invalid(format!("the file cannot be read: {error}")))?;
        let row = ImportRow {
            line: record.position().map_or(0, csv::Position::line),
            cells: names
                .iter()
                .zip(record.iter())
                .map(|(name, cell)| ((*name).to_owned(), cell.trim().to_owned()))
                .collect(),
        };
        let slug = row.slug().to_owned();
        if let Some(at) = place.get(&slug) {
            products[*at].push(row);
        } else {
            place.insert(slug, products.len());
            products.push(vec![row]);
        }
    }
    Ok(products)
}

impl ImportRow {
    #[must_use]
    pub fn slug(&self) -> &str {
        self.get("product_slug").unwrap_or_default()
    }

    #[must_use]
    pub fn sku(&self) -> &str {
        self.get("sku").unwrap_or_default()
    }

    /// The price of one unit in minor units, from a number such as `1299.00`.
    pub fn price(&self, exponent: u8) -> Result<Option<i64>, LineError> {
        let Some(text) = self.get("price").filter(|text| !text.is_empty()) else {
            return Ok(None);
        };
        minor_units(text, exponent)
            .filter(|price| *price > 0)
            .map(Some)
            .ok_or_else(|| self.error("`price` must be a number above 0, such as 1299.00"))
    }

    pub fn error(&self, detail: impl Into<String>) -> LineError {
        LineError {
            line: self.line,
            detail: detail.into(),
        }
    }

    /// `None` when the file has no such column.
    fn get(&self, name: &str) -> Option<&str> {
        self.cells.get(name).map(String::as_str)
    }

    fn number(&self, name: &str) -> Result<Option<i32>, LineError> {
        match self.get(name) {
            None | Some("") => Ok(None),
            Some(text) => text
                .parse()
                .map(Some)
                .map_err(|_| self.error(format!("`{name}` must be a whole number"))),
        }
    }

    fn named(&self, prefix: &str) -> impl Iterator<Item = (String, String)> {
        self.cells
            .iter()
            .filter_map(move |(name, value)| Some((name.strip_prefix(prefix)?, value)))
            .map(|(name, value)| (name.to_owned(), value.clone()))
    }

    /// The product that these lines describe, on top of what is stored.
    pub fn product(
        rows: &[Self],
        stored: Option<Product>,
        categories: &[Category],
    ) -> Result<ProductInput, LineError> {
        let Some(first) = rows.first() else {
            return Err(LineError {
                line: 0,
                detail: "no lines".into(),
            });
        };
        let mut input = stored.map_or_else(
            || ProductInput {
                slug: first.slug().to_owned(),
                title: String::new(),
                brand: None,
                description: Vec::new(),
                category_ids: Vec::new(),
                attributes: Vec::new(),
                media_ids: Vec::new(),
                variants: Vec::new(),
                state: ProductState::Draft,
                hsn: None,
                tax_class: "standard".into(),
                country_of_origin: None,
                maker: None,
            },
            ProductInput::from,
        );
        first.describe(&mut input, categories)?;
        for row in rows {
            row.variant(&mut input)?;
        }
        Ok(input)
    }

    fn describe(&self, input: &mut ProductInput, categories: &[Category]) -> Result<(), LineError> {
        if let Some(title) = self.get("title") {
            title.clone_into(&mut input.title);
        }
        for (name, field) in [
            ("brand", &mut input.brand),
            ("hsn", &mut input.hsn),
            ("country_of_origin", &mut input.country_of_origin),
            ("maker", &mut input.maker),
        ] {
            if let Some(value) = self.get(name) {
                *field = Some(value.to_owned()).filter(|value| !value.is_empty());
            }
        }
        if let Some(class) = self.get("tax_class").filter(|class| !class.is_empty()) {
            class.clone_into(&mut input.tax_class);
        }
        if let Some(state) = self.get("state").filter(|state| !state.is_empty()) {
            input.state = ProductState::parse(state)
                .ok_or_else(|| self.error("`state` must be draft, active or archived"))?;
        }
        if let Some(text) = self.get("description") {
            let text = text.replace("\r\n", "\n");
            input.description = text
                .split("\n\n")
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(|text| Block::Paragraph {
                    text: text.to_owned(),
                })
                .collect();
        }
        if let Some(slugs) = self.get("categories") {
            input.category_ids = slugs
                .split('|')
                .map(str::trim)
                .filter(|slug| !slug.is_empty())
                .map(|slug| {
                    categories
                        .iter()
                        .find(|c| c.slug == slug)
                        .map(|c| c.id)
                        .ok_or_else(|| self.error(format!("there is no category `{slug}`")))
                })
                .collect::<Result<_, _>>()?;
        }
        for (name, value) in self.named("attribute:") {
            input.attributes.retain(|(known, _)| *known != name);
            if !value.is_empty() {
                input.attributes.push((name, value));
            }
        }
        Ok(())
    }

    fn variant(&self, input: &mut ProductInput) -> Result<(), LineError> {
        let sku = self.sku();
        let known = input
            .variants
            .iter()
            .position(|v| v.sku.eq_ignore_ascii_case(sku));
        let at = known.unwrap_or_else(|| {
            input.variants.push(VariantInput {
                id: None,
                sku: sku.to_owned(),
                title: String::new(),
                options: BTreeMap::new(),
                barcode: None,
                weight_grams: None,
                pack_size: 1,
                active: true,
            });
            input.variants.len() - 1
        });
        let variant = &mut input.variants[at];
        if let Some(title) = self.get("variant_title") {
            title.clone_into(&mut variant.title);
        }
        if let Some(barcode) = self.get("barcode") {
            variant.barcode = Some(barcode.to_owned()).filter(|barcode| !barcode.is_empty());
        }
        if self.get("weight_grams").is_some() {
            variant.weight_grams = self.number("weight_grams")?;
        }
        if let Some(pack) = self.number("pack_size")? {
            variant.pack_size = pack;
        }
        match self.get("active") {
            None | Some("") => {}
            Some("true" | "yes" | "1") => variant.active = true,
            Some("false" | "no" | "0") => variant.active = false,
            Some(_) => return Err(self.error("`active` must be yes or no")),
        }
        for (name, value) in self.named("option:") {
            if value.is_empty() {
                variant.options.remove(&name);
            } else {
                variant.options.insert(name, value);
            }
        }
        Ok(())
    }
}

/// Exact, because it never becomes a floating-point number.
fn minor_units(text: &str, exponent: u8) -> Option<i64> {
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    let exponent = usize::from(exponent);
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || part.len() > exponent || !digits(whole) || !digits(part) {
        return None;
    }
    format!("{whole}{part:0<exponent$}").parse().ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn prices_are_exact() {
        for (text, exponent, minor) in [
            ("1299", 2, Some(129_900)),
            ("1299.5", 2, Some(129_950)),
            ("0.07", 2, Some(7)),
            ("1299", 0, Some(1_299)),
            ("1.234", 3, Some(1_234)),
            ("1.234", 2, None),
            ("1,299", 2, None),
            ("-1", 2, None),
            ("", 2, None),
            ("1e3", 2, None),
            ("99999999999999999999", 2, None),
        ] {
            assert_eq!(minor_units(text, exponent), minor, "{text}");
        }
    }

    #[test]
    fn lines_of_one_product_come_together() {
        let file = "\u{feff}product_slug,sku,title,option:Size,price\n\
                    tee,T-S,Tee,S,499\nmug,MUG,Mug,,250.50\ntee,T-M,ignored,M,\n";
        let products = read_csv(file.as_bytes()).unwrap();
        assert_eq!(products.len(), 2);
        let tee = ImportRow::product(&products[0], None, &[]).unwrap();
        assert_eq!((tee.title.as_str(), tee.variants.len()), ("Tee", 2));
        assert_eq!(tee.variants[1].options["Size"], "M");
        assert_eq!(products[0][1].line, 4);
        assert_eq!(products[0][1].price(2).unwrap(), None);
        assert_eq!(products[1][0].price(2).unwrap(), Some(25_050));
    }

    #[test]
    fn bad_files_are_refused() {
        for file in [
            "sku\nA\n",
            "product_slug,sku,was_price\na,A,5\n",
            "product_slug,sku,sku\na,A,B\n",
            "product_slug,sku\na\n",
        ] {
            assert!(read_csv(file.as_bytes()).is_err(), "{file}");
        }
    }
}
