// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeSet;

use lynerrum_kernel::Currency;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{StorefrontError, Theme, check, claims, invalid};

const MAX_SECTIONS: usize = 20;
const MAX_BLOCKS: usize = 50;
const MAX_ITEMS: usize = 30;
const MAX_PRODUCTS: u8 = 24;
const MAX_RETURN_DAYS: u16 = 90;

type Check = Result<(), StorefrontError>;

/// Text as blocks, never HTML.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Block {
    Paragraph { text: String },
    Heading { text: String },
    List { items: Vec<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PaymentMethod {
    Test,
    Razorpay,
    Cod,
    Credit,
}

/// One part of the home page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum HomeSection {
    Hero {
        title: String,
        text: String,
        media_id: Option<Uuid>,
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

/// What the law asks a shop to publish about itself. It is public by its nature,
/// so it is not sealed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Legal {
    pub business_name: String,
    pub address: String,
    pub gstin: Option<String>,
    pub support_email: String,
    pub support_phone: String,
    /// Name and contact of the grievance officer.
    pub grievance_officer: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ShopSettings {
    pub name: String,
    pub tagline: Option<String>,
    pub logo_id: Option<Uuid>,
    /// ISO 4217, in capitals.
    pub currency: String,
    /// Language and country, such as `en-IN`.
    pub locale: String,
    pub theme: Theme,
    pub legal: Legal,
    pub payment_methods: Vec<PaymentMethod>,
    /// Days after the delivery in which goods can be returned. 0 is never.
    #[serde(default = "return_days")]
    pub return_days: u16,
    pub home: Vec<HomeSection>,
}

/// For a shop that never said it.
fn return_days() -> u16 {
    7
}

impl ShopSettings {
    /// A shop nobody has set up yet. It names no business and takes no payment.
    #[must_use]
    pub fn unset() -> Self {
        Self {
            name: "Shop".to_owned(),
            tagline: None,
            logo_id: None,
            currency: Currency::INR.code().to_owned(),
            locale: "en-IN".to_owned(),
            theme: Theme::default(),
            legal: Legal::default(),
            payment_methods: Vec::new(),
            return_days: return_days(),
            home: Vec::new(),
        }
    }

    /// Every picture that these settings name.
    #[must_use]
    pub fn media_ids(&self) -> Vec<Uuid> {
        let sections = self.home.iter().filter_map(|section| match section {
            HomeSection::Hero { media_id, .. } => *media_id,
            _ => None,
        });
        self.logo_id.into_iter().chain(sections).collect()
    }

    pub fn currency(&self) -> Result<Currency, StorefrontError> {
        Currency::parse(&self.currency)
            .map_err(|_| invalid("`currency` must be a supported code such as INR"))
    }

    /// Checks every field and brings the theme to one form.
    pub fn checked(mut self) -> Result<Self, StorefrontError> {
        check::text("name", &self.name, 80)?;
        if let Some(tagline) = &self.tagline {
            claim_free("tagline", tagline, 160)?;
        }
        self.currency()?;
        let locale = self.locale.as_bytes();
        let shape = matches!(locale, [a, b, b'-', c, d]
            if [a, b].iter().all(|x| x.is_ascii_lowercase())
                && [c, d].iter().all(|x| x.is_ascii_uppercase()));
        if !shape {
            return Err(invalid("`locale` must be like en-IN"));
        }
        self.theme = self.theme.normalised()?;
        self.legal.check()?;
        if self.return_days > MAX_RETURN_DAYS {
            return Err(invalid("`return_days` must be from 0 to 90"));
        }
        let distinct: BTreeSet<_> = self.payment_methods.iter().collect();
        if distinct.len() != self.payment_methods.len() {
            return Err(invalid("`payment_methods` names one twice"));
        }
        check::at_most("home", self.home.len(), MAX_SECTIONS)?;
        for (i, section) in self.home.iter().enumerate() {
            section.check(&format!("home[{i}]"))?;
        }
        Ok(self)
    }
}

impl Legal {
    fn check(&self) -> Check {
        check::text("legal.business_name", &self.business_name, 200)?;
        check::text("legal.address", &self.address, 500)?;
        if let Some(gstin) = &self.gstin {
            check::gstin("legal.gstin", gstin)?;
        }
        check::email("legal.support_email", &self.support_email)?;
        check::phone("legal.support_phone", &self.support_phone)?;
        check::text("legal.grievance_officer", &self.grievance_officer, 200)
    }
}

impl HomeSection {
    fn check(&self, at: &str) -> Check {
        match self {
            Self::Hero {
                title,
                text,
                link,
                link_label,
                media_id: _,
            } => {
                claim_free(&format!("{at}.title"), title, 120)?;
                claim_free(&format!("{at}.text"), text, 500)?;
                check::link(&format!("{at}.link"), link)?;
                claim_free(&format!("{at}.link_label"), link_label, 40)?;
                // Read together, two harmless halves can make one claim.
                claims::refuse(at, &format!("{title} {text} {link_label}"))
            }
            Self::Products { title, limit, .. } => {
                claim_free(&format!("{at}.title"), title, 120)?;
                if !(1..=MAX_PRODUCTS).contains(limit) {
                    return Err(invalid(format!(
                        "`{at}.limit` must be from 1 to {MAX_PRODUCTS}"
                    )));
                }
                Ok(())
            }
            Self::Categories { title } => claim_free(&format!("{at}.title"), title, 120),
            Self::Text { blocks } => {
                let at = format!("{at}.blocks");
                check::at_most(&at, blocks.len(), MAX_BLOCKS)?;
                blocks.iter().try_for_each(|block| block.check(&at))
            }
        }
    }
}

impl Block {
    fn check(&self, at: &str) -> Check {
        match self {
            Self::Paragraph { text } => claim_free(at, text, 2_000),
            Self::Heading { text } => claim_free(at, text, 120),
            Self::List { items } => {
                check::at_most(at, items.len(), MAX_ITEMS)?;
                items.iter().try_for_each(|item| claim_free(at, item, 300))
            }
        }
    }
}

fn claim_free(field: &str, text: &str, longest: usize) -> Check {
    check::text(field, text, longest)?;
    claims::refuse(field, text)
}
