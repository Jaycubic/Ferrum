// SPDX-License-Identifier: AGPL-3.0-only
//! What product data may look like. Everything has a limit.

use std::collections::BTreeSet;

use crate::{Block, CatalogError, CategoryInput, ProductInput, VariantInput};

const MAX_VARIANTS: usize = 200;
const MAX_CATEGORIES: usize = 20;
const MAX_MEDIA: usize = 30;
const MAX_ATTRIBUTES: usize = 50;
const MAX_BLOCKS: usize = 100;
const MAX_ITEMS: usize = 50;
const MAX_OPTIONS: usize = 5;
/// All text of a description together.
const MAX_DESCRIPTION: usize = 20_000;

type Check = Result<(), CatalogError>;

fn invalid(reason: impl Into<String>) -> CatalogError {
    CatalogError::Invalid(reason.into())
}

/// Plain text without control characters, and without the marks that reverse the
/// direction of text, which can make a line read as something else.
pub(crate) fn text(name: &str, value: &str, longest: usize) -> Check {
    if value.trim() != value || value.is_empty() {
        return Err(invalid(format!(
            "{name} must not be empty or have spaces around it"
        )));
    }
    readable(name, value, longest)
}

fn readable(name: &str, value: &str, longest: usize) -> Check {
    if value.chars().count() > longest {
        return Err(invalid(format!(
            "{name} is longer than {longest} characters"
        )));
    }
    let hidden = |c: char| {
        (c.is_control() && c != '\n')
            || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    if value.chars().any(hidden) {
        return Err(invalid(format!(
            "{name} contains an invisible control character"
        )));
    }
    Ok(())
}

fn optional(name: &str, value: Option<&String>, longest: usize) -> Check {
    value.map_or(Ok(()), |value| text(name, value, longest))
}

fn at_most(name: &str, count: usize, most: usize) -> Check {
    if count > most {
        return Err(invalid(format!("{name} has more than {most} entries")));
    }
    Ok(())
}

fn distinct<T: Ord>(name: &str, values: impl IntoIterator<Item = T>) -> Check {
    let mut seen = BTreeSet::new();
    if values.into_iter().all(|value| seen.insert(value)) {
        Ok(())
    } else {
        Err(invalid(format!("{name} has the same entry twice")))
    }
}

pub(crate) fn slug(value: &str) -> Check {
    let part = |p: &str| {
        !p.is_empty()
            && p.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    };
    if value.len() <= 100 && value.split('-').all(part) {
        Ok(())
    } else {
        Err(invalid(
            "`slug` must be lower-case letters and digits with single hyphens between, \
             at most 100 characters",
        ))
    }
}

pub(crate) fn category(input: &CategoryInput) -> Check {
    text("`name`", &input.name, 100)?;
    slug(&input.slug)
}

/// The name of an option or attribute. It becomes a filter, written "Name:Value".
fn facet_name(name: &str) -> Check {
    text("the name of an option or attribute", name, 50)?;
    if name.contains(':') || name == "brand" {
        return Err(invalid(
            "an option or attribute cannot be called `brand` or have a colon in its name",
        ));
    }
    Ok(())
}

pub(crate) fn product(input: &ProductInput) -> Check {
    slug(&input.slug)?;
    text("`title`", &input.title, 200)?;
    optional("`brand`", input.brand.as_ref(), 100)?;
    optional("`country_of_origin`", input.country_of_origin.as_ref(), 100)?;
    optional("`maker`", input.maker.as_ref(), 500)?;
    text("`tax_class`", &input.tax_class, 30)?;
    if let Some(hsn) = &input.hsn
        && !((4..=8).contains(&hsn.len()) && hsn.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(invalid("`hsn` must be 4 to 8 digits"));
    }

    at_most("`description`", input.description.len(), MAX_BLOCKS)?;
    let mut length = 0;
    for block in &input.description {
        let texts = match block {
            Block::Paragraph { text } | Block::Heading { text } => std::slice::from_ref(text),
            Block::List { items } => {
                at_most("a list in `description`", items.len(), MAX_ITEMS)?;
                items
            }
        };
        for value in texts {
            text("a text in `description`", value, 5_000)?;
            length += value.chars().count();
        }
    }
    if length > MAX_DESCRIPTION {
        return Err(invalid(format!(
            "`description` has more than {MAX_DESCRIPTION} characters"
        )));
    }

    at_most("`category_ids`", input.category_ids.len(), MAX_CATEGORIES)?;
    distinct("`category_ids`", &input.category_ids)?;
    at_most("`media_ids`", input.media_ids.len(), MAX_MEDIA)?;
    distinct("`media_ids`", &input.media_ids)?;
    at_most("`attributes`", input.attributes.len(), MAX_ATTRIBUTES)?;
    for (name, value) in &input.attributes {
        facet_name(name)?;
        text("an attribute", value, 500)?;
    }

    at_most("`variants`", input.variants.len(), MAX_VARIANTS)?;
    distinct("`variants`", input.variants.iter().filter_map(|v| v.id))?;
    distinct(
        "`variants`, by SKU,",
        input.variants.iter().map(|v| v.sku.to_ascii_lowercase()),
    )?;
    input.variants.iter().try_for_each(variant)
}

fn variant(input: &VariantInput) -> Check {
    if !(1..=64).contains(&input.sku.len()) || !input.sku.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(invalid(
            "`sku` must be 1 to 64 letters, digits and signs without spaces",
        ));
    }
    // A product with one variant needs no name for it.
    readable("the title of a variant", &input.title, 200)?;
    at_most("`options`", input.options.len(), MAX_OPTIONS)?;
    for (name, value) in &input.options {
        facet_name(name)?;
        text("an option", value, 100)?;
    }
    if let Some(barcode) = &input.barcode
        && !((1..=64).contains(&barcode.len()) && barcode.bytes().all(|b| b.is_ascii_graphic()))
    {
        return Err(invalid("`barcode` must be 1 to 64 letters and digits"));
    }
    if input
        .weight_grams
        .is_some_and(|w| !(0..=10_000_000).contains(&w))
    {
        return Err(invalid("`weight_grams` must be from 0 to 10,000,000"));
    }
    if !(1..=10_000).contains(&input.pack_size) {
        return Err(invalid("`pack_size` must be from 1 to 10,000"));
    }
    Ok(())
}
