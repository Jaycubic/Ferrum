// SPDX-License-Identifier: AGPL-3.0-only
//! Lines copied out of a spreadsheet or a mail.

use std::collections::BTreeMap;

use lynerrum_db::TenantTx;
use lynerrum_identity::CustomerId;
use lynerrum_kernel::Qty;
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::TradeError;
use crate::member::Acting;

const MAX_LINES: usize = 200;
const MAX_TEXT: usize = 20_000;

#[derive(Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct PastedLine {
    pub sku: String,
    pub quantity: u32,
    pub variant_id: Uuid,
}

#[derive(Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct Pasted {
    /// Each product once, in the order it first came.
    pub lines: Vec<PastedLine>,
    /// Lines without a quantity, or with a SKU that is not sold.
    pub unknown: Vec<String>,
}

fn separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, ',' | ';')
}

/// The SKU and the quantity of one line. The quantity is the last word, so a SKU may
/// hold spaces.
fn split(line: &str) -> Option<(&str, u32)> {
    let line = line.trim_matches(separator);
    let (sku, quantity) = line.rsplit_once(separator)?;
    let sku = sku.trim_end_matches(separator).trim_matches('"');
    let quantity = quantity.trim_matches('"').parse().ok()?;
    (!sku.is_empty() && (1..=Qty::MAX).contains(&quantity)).then_some((sku, quantity))
}

/// Finds the products of pasted `SKU quantity` lines. It prices nothing.
pub async fn paste(tx: &mut TenantTx, who: CustomerId, text: &str) -> Result<Pasted, TradeError> {
    Acting::read(tx, who).await?.organisation.must_buy()?;
    if text.len() > MAX_TEXT {
        return Err(TradeError::Invalid("`text` is longer than 20,000 bytes"));
    }
    let rows: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(MAX_LINES + 1)
        .collect();
    if rows.len() > MAX_LINES {
        return Err(TradeError::Invalid("`text` has more than 200 lines"));
    }
    let read: Vec<(&str, Option<(&str, u32)>)> =
        rows.into_iter().map(|line| (line, split(line))).collect();
    let skus: Vec<String> = read
        .iter()
        .filter_map(|(_, parts)| parts.map(|(sku, _)| sku.to_owned()))
        .collect();
    let known: BTreeMap<String, (Uuid, String)> = lynerrum_catalog::variants_by_sku(tx, &skus)
        .await?
        .into_iter()
        .filter(|info| info.sold)
        .map(|info| (info.sku.to_ascii_lowercase(), (info.id.0, info.sku)))
        .collect();
    let mut lines: Vec<PastedLine> = Vec::new();
    let mut unknown = Vec::new();
    for (line, parts) in read {
        let found = parts.and_then(|(sku, quantity)| {
            let (id, sku) = known.get(&sku.to_ascii_lowercase())?;
            Some((*id, sku, quantity))
        });
        let Some((id, sku, quantity)) = found else {
            unknown.push(line.chars().take(200).collect());
            continue;
        };
        match lines.iter_mut().find(|one| one.variant_id == id) {
            None => lines.push(PastedLine {
                sku: sku.clone(),
                quantity,
                variant_id: id,
            }),
            // Both are at most a million, so the sum always fits.
            Some(one) if one.quantity + quantity <= Qty::MAX => one.quantity += quantity,
            Some(_) => unknown.push(line.chars().take(200).collect()),
        }
    }
    Ok(Pasted { lines, unknown })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_read_as_people_write_it() {
        for line in [
            "AB-1 12",
            "AB-1\t12",
            "AB-1, 12",
            " AB-1 ; 12 ;",
            "\"AB-1\",\"12\"",
        ] {
            assert_eq!(split(line), Some(("AB-1", 12)), "{line}");
        }
        assert_eq!(split("BIG BOX 7 3"), Some(("BIG BOX 7", 3)));
    }

    #[test]
    fn what_is_no_quantity_is_not_guessed() {
        for line in [
            "AB-1",
            "AB-1 0",
            "AB-1 -2",
            "AB-1 1.5",
            "SKU quantity",
            "12",
            "A 99999999999",
        ] {
            assert_eq!(split(line), None, "{line}");
        }
    }
}
