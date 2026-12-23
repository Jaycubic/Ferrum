// SPDX-License-Identifier: AGPL-3.0-only
//! Finds claims that need evidence in a shop's own text.
//!
//! Lynerrum shows discounts, low stock and delivery dates itself, from data. A shop
//! must not write them by hand, because then nothing ties them to the truth. This
//! list catches the usual English and Hindi wordings. It cannot catch every way to
//! say such a thing, nor text inside a picture.

use crate::StorefrontError;

/// `#` stands for any number, `%` also for "percent", and `₹` for "Rs" and "INR".
const CLAIMS: &[&str] = &[
    // Haste
    "hurry",
    "last chance",
    "act now",
    "limited time",
    "limited period",
    "today only",
    "only today",
    "ends today",
    "ends tonight",
    "ends tomorrow",
    "ends soon",
    "ending soon",
    "ends in #",
    "offer ends",
    // Scarcity
    "selling fast",
    "going fast",
    "almost gone",
    "almost sold out",
    "nearly sold out",
    "few left",
    "only # left",
    "just # left",
    "last # left",
    "# left in stock",
    "only # in stock",
    "# people are",
    "# people viewing",
    "# people bought",
    // Discounts
    "# % off",
    "# % discount",
    "# % less",
    "# % cheaper",
    "flat # %",
    "flat ₹ #",
    "save # %",
    "save ₹ #",
    "₹ # off",
    "was ₹ #",
    "half price",
    "half off",
    "lowest price",
    "lowest prices",
    "best price",
    "best prices",
    "cheapest",
    // Delivery
    "same day delivery",
    "next day delivery",
    "one day delivery",
    "fast delivery",
    "fastest delivery",
    "express delivery",
    "delivery in #",
    "delivered in #",
    "delivery within #",
    "delivered within #",
    "delivered today",
    "delivered tomorrow",
    // Hindi
    "जल्दी करें",
    "सीमित समय",
    "आखिरी मौका",
    "अंतिम मौका",
    "आज ही",
    "# % छूट",
    "# % की छूट",
    "सबसे सस्ता",
    "सबसे कम दाम",
];

/// Words in one form: lower case, numbers as `#`, punctuation gone.
fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut number = false;
    let mut end = |word: &mut String, number: bool| {
        if word.is_empty() {
            return;
        }
        let plain = std::mem::take(word);
        words.push(match plain.as_str() {
            _ if number => "#".to_owned(),
            "percent" | "प्रतिशत" => "%".to_owned(),
            "rs" | "inr" | "rupees" => "₹".to_owned(),
            _ => plain,
        });
    };
    let mut chars = text.chars().flat_map(char::to_lowercase).peekable();
    while let Some(c) = chars.next() {
        // Invisible marks must not split a word that people read as one.
        if matches!(
            c,
            '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}' | '\u{ad}'
        ) {
            continue;
        }
        if c.is_numeric() {
            if !number {
                end(&mut word, false);
            }
            number = true;
            word.push(c);
        } else if number && matches!(c, ',' | '.') && chars.peek().is_some_and(|n| n.is_numeric()) {
            word.push(c);
        } else if c == '%' || c == '₹' {
            end(&mut word, number);
            number = false;
            word.push(c);
            end(&mut word, false);
        } else if letter(c) {
            if number {
                end(&mut word, true);
                number = false;
            }
            word.push(c);
        } else {
            end(&mut word, number);
            number = false;
        }
    }
    end(&mut word, number);
    words
}

/// Letters, and the vowel signs of Indian scripts, which are not letters by
/// themselves.
fn letter(c: char) -> bool {
    c.is_alphabetic() || matches!(c, '\u{900}'..='\u{dff}')
}

/// Refuses text with a claim that only Lynerrum may make.
pub fn refuse(field: &str, text: &str) -> Result<(), StorefrontError> {
    let words = words(text);
    for claim in CLAIMS {
        let claim: Vec<&str> = claim.split(' ').collect();
        if words.windows(claim.len()).any(|part| part == claim) {
            return Err(StorefrontError::Claim {
                field: field.to_owned(),
                words: claim.join(" "),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_without_evidence_are_found() {
        for bad in [
            "Hurry!",
            "Only 3 left",
            "ONLY  3,000 LEFT in stock",
            "Flat 50% off",
            "50 percent off everything",
            "Save Rs. 200 now",
            "was ₹1,299.00",
            "Was INR 1299",
            "Lim\u{200b}ited time",
            "Sale: ends-today",
            "Same-day delivery",
            "Delivered in 10 minutes",
            "जल्दी करें!",
            "५०% छूट",
        ] {
            assert!(refuse("t", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn ordinary_text_is_left_alone() {
        for good in [
            "Handmade cotton shirts",
            "100% cotton, 40 colours",
            "10 left-handed scissors",
            "Made since 1984 in Jaipur",
            "Turn left at gate 3",
            "हाथ से बने कपड़े",
            "",
        ] {
            assert!(refuse("t", good).is_ok(), "{good}");
        }
    }
}
