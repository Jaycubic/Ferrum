// SPDX-License-Identifier: AGPL-3.0-only
//! Lines for spreadsheets.

use lynerrum_kernel::Currency;

/// One line. Cells are separated by commas and the line ends as RFC 4180 says.
#[derive(Debug, Default)]
pub struct Line {
    text: String,
    begun: bool,
}

impl Line {
    fn next(&mut self) {
        if self.begun {
            self.text.push(',');
        }
        self.begun = true;
    }

    /// Text from people. A spreadsheet runs a cell that begins like a formula, also
    /// when it is quoted, so such a cell gets an apostrophe in front (T18).
    pub fn text(mut self, text: &str) -> Self {
        self.next();
        let runs = |text: &str| text.starts_with(['=', '+', '-', '@', '\t', '\r', '\n']);
        self.text.push('"');
        // Some programs drop spaces before they look.
        if runs(text) || runs(text.trim_start()) {
            self.text.push('\'');
        }
        self.text.push_str(&text.replace('"', "\"\""));
        self.text.push('"');
        self
    }

    pub fn maybe(self, text: Option<&str>) -> Self {
        self.text(text.unwrap_or_default())
    }

    /// A number of our own, which may be below zero.
    pub fn number(mut self, number: i64) -> Self {
        self.next();
        self.text.push_str(&number.to_string());
        self
    }

    /// An amount with its decimals: 12345 paise are `123.45`. No float is used, so
    /// nothing is rounded.
    pub fn amount(mut self, minor: i64, currency: Currency) -> Self {
        self.next();
        self.text.push_str(&decimal(minor, currency.exponent()));
        self
    }

    pub fn end(mut self) -> String {
        self.text.push_str("\r\n");
        self.text
    }
}

fn decimal(minor: i64, exponent: u8) -> String {
    let sign = if minor < 0 { "-" } else { "" };
    let places = usize::from(exponent);
    let digits = format!("{:0>width$}", minor.unsigned_abs(), width = places + 1);
    let (whole, part) = digits.split_at(digits.len() - places);
    if part.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{part}")
    }
}

/// The first line. Spreadsheets need the mark in front to read UTF-8.
pub fn header(names: &[&str]) -> String {
    format!("\u{feff}{}\r\n", names.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(text: &str) -> String {
        Line::default().text(text).end()
    }

    /// T18.
    #[test]
    fn a_formula_stays_text() {
        for bad in [
            "=1+1",
            "+1",
            "-1",
            "@SUM(A1)",
            "\t=1",
            "\r=1",
            "\n=1",
            " =1+1",
            "=HYPERLINK(\"https://bad.example.test\")",
        ] {
            assert!(cell(bad).starts_with("\"'"), "{bad:?}");
        }
        assert_eq!(cell("Shirt, \"M\"\n=x"), "\"Shirt, \"\"M\"\"\n=x\"\r\n");
        assert_eq!(cell("a-b=c"), "\"a-b=c\"\r\n");
        assert_eq!(cell(""), "\"\"\r\n");
    }

    #[test]
    fn text_cannot_leave_its_cell() {
        // Whatever it holds, a quote inside is always a pair.
        for bad in ["\"", "\",=1", "\"\"\",\"=1", "\"\r\n=1"] {
            let line = cell(bad);
            let inner = &line[1..line.len() - 3];
            assert_eq!(inner.replace("\"\"", "").matches('"').count(), 0, "{bad:?}");
        }
    }

    #[test]
    fn amounts_are_exact() {
        for (minor, text) in [
            (0, "0.00"),
            (5, "0.05"),
            (-5, "-0.05"),
            (12_345, "123.45"),
            (i64::MAX, "92233720368547758.07"),
            (i64::MIN, "-92233720368547758.08"),
        ] {
            assert_eq!(decimal(minor, 2), text);
        }
        assert_eq!(decimal(-7, 0), "-7");
        assert_eq!(decimal(1_234, 3), "1.234");
        let line = Line::default()
            .number(-3)
            .amount(150, Currency::INR)
            .maybe(None);
        assert_eq!(line.end(), "-3,1.50,\"\"\r\n");
    }
}
