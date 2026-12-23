// SPDX-License-Identifier: Apache-2.0
//! Ten percent off a product from three units on.

use serde::{Deserialize, Serialize};

const FROM: u32 = 3;
const PERCENT: i64 = 10;

#[derive(Deserialize)]
struct Input {
    lines: Vec<Line>,
}

#[derive(Deserialize)]
struct Line {
    variant_id: String,
    quantity: u32,
    /// Whole minor units, such as paise.
    total: i64,
}

#[derive(Serialize)]
struct Output {
    discounts: Vec<Discount>,
}

#[derive(Serialize)]
struct Discount {
    variant_id: String,
    label: String,
    amount: i64,
}

/// The rule itself, free of WebAssembly, so that it can be tested anywhere.
pub fn answer(input: &[u8]) -> Option<Vec<u8>> {
    let input: Input = serde_json::from_slice(input).ok()?;
    let discounts = input
        .lines
        .into_iter()
        .filter(|line| line.quantity >= FROM)
        // Rounds down, so the discount is never more than the label says.
        .map(|line| Discount {
            amount: line.total / 100 * PERCENT + line.total % 100 * PERCENT / 100,
            variant_id: line.variant_id,
            label: format!("{PERCENT}% off for {FROM} or more"),
        })
        .filter(|discount| discount.amount > 0)
        .collect();
    serde_json::to_vec(&Output { discounts }).ok()
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    /// Gives Lynerrum room for the input. Memory is thrown away after each call, so
    /// nothing has to be freed.
    #[unsafe(no_mangle)]
    pub extern "C" fn lynerrum_alloc(length: u32) -> *mut u8 {
        Box::leak(vec![0; length as usize].into_boxed_slice()).as_mut_ptr()
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn lynerrum_run_v1(address: *const u8, length: u32) -> u64 {
        // SAFETY: Lynerrum passes the address that `lynerrum_alloc` gave for this
        // length, and has filled those bytes.
        let input = unsafe { core::slice::from_raw_parts(address, length as usize) };
        let output = super::answer(input).unwrap_or_default().leak();
        (output.as_ptr() as u64) << 32 | output.len() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::answer;

    fn run(quantity: u32, total: i64) -> String {
        let input = format!(
            r#"{{"hook":"discount","currency":"INR","coupon":null,"pincode":null,"shipping":null,
                "lines":[{{"variant_id":"v","sku":"s","quantity":{quantity},"unit":1,"total":{total}}}]}}"#
        );
        String::from_utf8(answer(input.as_bytes()).unwrap()).unwrap()
    }

    #[test]
    fn three_units_cost_ten_percent_less() {
        assert_eq!(
            run(3, 1_005),
            r#"{"discounts":[{"variant_id":"v","label":"10% off for 3 or more","amount":100}]}"#
        );
    }

    #[test]
    fn two_units_cost_the_same() {
        assert_eq!(run(2, 1_000), r#"{"discounts":[]}"#);
    }
}
