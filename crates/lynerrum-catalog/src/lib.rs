// SPDX-License-Identifier: AGPL-3.0-only
//! What a shop sells: products with their variants, a tree of categories, pictures,
//! and search.
//!
//! Text is always plain. A description is a list of blocks, so there is no HTML to
//! clean, and pictures are drawn anew from the uploaded ones, so nothing else that
//! was in the file is kept.
//!
//! **Lock order.** A category change locks the tenant's tree. Everything that
//! changes a product, or what search knows about it, locks the product row first.
//! To change several products in one transaction, go in the order of their ids.

mod category;
mod check;
mod import;
mod lookup;
mod media;
mod product;
mod search;
mod types;

use lynerrum_db::DbError;
use uuid::Uuid;

pub use category::{
    categories, category_by_slug, create_category, delete_category, descendants, update_category,
};
pub use import::{ImportRow, LineError, MAX_IMPORT_ROWS, read_csv};
pub use lookup::{
    Gaps, Label, VariantInfo, gaps, labels, variants, variants_by_sku, variants_of, variants_page,
};
pub use media::{
    File, MAX_PIXELS, MAX_UPLOAD, Picture, WIDTHS, media, media_file, process, store_media,
};
pub use product::{
    archive_product, create_product, lock_for_price, product, product_by_slug, products,
    set_price_from, update_product, usage,
};
pub use search::{Facet, FacetValue, Query, Results, Sort, search};
pub use types::{
    Block, Category, CategoryInput, Media, Product, ProductInput, ProductState, Variant,
    VariantInput,
};

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    /// Something in the input breaks a rule. The text says what, for the caller.
    #[error("{0}")]
    Invalid(String),
    #[error("no such product, category or picture")]
    NotFound,
    #[error("the slug `{0}` is already in use")]
    SlugTaken(String),
    #[error("the SKU `{0}` belongs to another product")]
    SkuTaken(String),
    #[error("there is no category {0}")]
    UnknownCategory(Uuid),
    #[error("there is no picture {0}")]
    UnknownMedia(Uuid),
    #[error("this product has no variant {0}")]
    UnknownVariant(Uuid),
    #[error("the category still has categories inside it")]
    HasChildren,
    #[error("a category cannot be inside itself")]
    Circle,
    /// Another request changed the same things at the same moment.
    #[error("the data changed meanwhile")]
    Conflict,
    #[error("the picture must be a PNG, JPEG or WebP file")]
    NotAPicture,
    #[error("the picture has more than {MAX_PIXELS} pixels")]
    TooManyPixels,
    #[error("the picture could not be written")]
    Encoding,
    #[error(transparent)]
    Db(DbError),
}

impl From<sqlx::Error> for CatalogError {
    fn from(error: sqlx::Error) -> Self {
        // The usual cases are found before writing. What is left are two requests at
        // the same moment.
        let conflict = error
            .as_database_error()
            .is_some_and(|e| e.is_unique_violation() || e.is_foreign_key_violation());
        if conflict {
            Self::Conflict
        } else {
            Self::Db(error.into())
        }
    }
}

impl From<DbError> for CatalogError {
    fn from(error: DbError) -> Self {
        match error {
            DbError::Sql(error) => error.into(),
            other => Self::Db(other),
        }
    }
}
