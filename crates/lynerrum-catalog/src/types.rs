// SPDX-License-Identifier: AGPL-3.0-only
//! The shapes of `contract.ts`, section "catalogue".

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

/// A piece of a description. Text is plain: a `<` is shown as a `<`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Block {
    Paragraph { text: String },
    Heading { text: String },
    List { items: Vec<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProductState {
    Draft,
    Active,
    Archived,
}

impl ProductState {
    pub const ALL: [Self; 3] = [Self::Draft, Self::Active, Self::Archived];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Active => "active",
            Self::Archived => "archived",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == s)
    }
}

/// A picture. `url` is the largest file and ends in `-{width}` and an extension;
/// put 320, 640 or 1280 there for a smaller one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Media {
    pub id: Uuid,
    pub url: String,
    pub alt: String,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct Variant {
    pub id: Uuid,
    pub sku: String,
    pub title: String,
    pub options: BTreeMap<String, String>,
    pub barcode: Option<String>,
    pub weight_grams: Option<i32>,
    /// Orders are multiples of this.
    pub pack_size: i32,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct VariantInput {
    /// Leave it out for a new variant.
    pub id: Option<Uuid>,
    pub sku: String,
    pub title: String,
    pub options: BTreeMap<String, String>,
    pub barcode: Option<String>,
    pub weight_grams: Option<i32>,
    #[schema(minimum = 1, maximum = 10_000)]
    pub pack_size: i32,
    pub active: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct Product {
    pub id: Uuid,
    pub slug: String,
    pub title: String,
    pub brand: Option<String>,
    pub description: Vec<Block>,
    pub category_ids: Vec<Uuid>,
    #[schema(value_type = Vec<Vec<String>>)]
    pub attributes: Vec<(String, String)>,
    pub media: Vec<Media>,
    pub variants: Vec<Variant>,
    pub state: ProductState,
    pub hsn: Option<String>,
    pub tax_class: String,
    pub country_of_origin: Option<String>,
    pub maker: Option<String>,
    #[serde(with = "time::serde::rfc3339")]
    #[schema(value_type = String, format = DateTime)]
    pub updated_at: OffsetDateTime,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProductInput {
    pub slug: String,
    pub title: String,
    pub brand: Option<String>,
    pub description: Vec<Block>,
    pub category_ids: Vec<Uuid>,
    /// Pairs of a name and a value.
    #[schema(value_type = Vec<Vec<String>>)]
    pub attributes: Vec<(String, String)>,
    pub media_ids: Vec<Uuid>,
    /// All variants. One that is left out is no longer sold.
    pub variants: Vec<VariantInput>,
    pub state: ProductState,
    pub hsn: Option<String>,
    pub tax_class: String,
    pub country_of_origin: Option<String>,
    pub maker: Option<String>,
}

impl From<Product> for ProductInput {
    fn from(p: Product) -> Self {
        Self {
            slug: p.slug,
            title: p.title,
            brand: p.brand,
            description: p.description,
            category_ids: p.category_ids,
            attributes: p.attributes,
            media_ids: p.media.into_iter().map(|m| m.id).collect(),
            variants: p
                .variants
                .into_iter()
                .map(|v| VariantInput {
                    id: Some(v.id),
                    sku: v.sku,
                    title: v.title,
                    options: v.options,
                    barcode: v.barcode,
                    weight_grams: v.weight_grams,
                    pack_size: v.pack_size,
                    active: v.active,
                })
                .collect(),
            state: p.state,
            hsn: p.hsn,
            tax_class: p.tax_class,
            country_of_origin: p.country_of_origin,
            maker: p.maker,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, sqlx::FromRow, ToSchema)]
pub struct Category {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub slug: String,
    pub position: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CategoryInput {
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub slug: String,
    pub position: i32,
}
