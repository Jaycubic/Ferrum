// SPDX-License-Identifier: AGPL-3.0-only
//! The chain itself: hashes, seals and how to check them. No database here, so the
//! same code checks a live journal and an exported file.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};
use uuid::Uuid;

pub type Hash = [u8; 32];

/// What a sealed event says.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub seq: i64,
    pub at: String,
    pub kind: String,
    pub entity_id: Uuid,
    pub data: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seal {
    pub seal_no: i64,
    pub first_seq: i64,
    pub last_seq: i64,
    /// Hexadecimal.
    pub hash: String,
    pub previous_hash: String,
    pub sealed_at: String,
    /// Base64url without padding.
    pub signature: String,
}

/// The first line of an export.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Header {
    pub version: u32,
    pub tenant_id: Uuid,
    /// Base64url without padding.
    pub public_key: String,
}

/// One line of an export: first the header, then for each seal its events and the
/// seal itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Record {
    Header(Header),
    Event(Event),
    Seal(Seal),
}

/// Times in the chain, always with six digits after the point.
pub(crate) fn time_text(at: OffsetDateTime) -> String {
    let at = at.to_offset(UtcOffset::UTC);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:06}Z",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second(),
        at.microsecond()
    )
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        // Writing to a String cannot fail.
        let _ = write!(out, "{byte:02x}");
        out
    })
}

pub(crate) fn base64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// JSON as RFC 8785 writes it, for the values that events have: numbers must be
/// whole, and field names are ASCII. `None` for anything else.
fn canonical(value: &Value, out: &mut String) -> Option<()> {
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) => out.push_str(&value.to_string()),
        Value::Number(n) => {
            n.as_i64()?;
            out.push_str(&n.to_string());
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(item, out)?;
            }
            out.push(']');
        }
        Value::Object(fields) => {
            // Sorted here, because the order in memory depends on how the JSON
            // library was built.
            let mut names: Vec<_> = fields.iter().collect();
            names.sort_by_key(|(name, _)| name.as_str());
            out.push('{');
            for (i, (name, item)) in names.into_iter().enumerate() {
                if !name.is_ascii() {
                    return None;
                }
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::from(name.as_str()).to_string());
                out.push(':');
                canonical(item, out)?;
            }
            out.push('}');
        }
    }
    Some(())
}

/// `None` if the event holds something that the canonical form does not allow.
pub(crate) fn event_hash(event: &Event) -> Option<Hash> {
    let mut text = String::new();
    let value = serde_json::json!({
        "at": event.at, "data": event.data, "entity_id": event.entity_id,
        "kind": event.kind, "seq": event.seq,
    });
    canonical(&value, &mut text)?;
    Some(Sha256::digest(text.as_bytes()).into())
}

pub(crate) struct SealParts<'a> {
    pub tenant: Uuid,
    pub seal_no: i64,
    pub first_seq: i64,
    pub last_seq: i64,
    pub sealed_at: &'a str,
    pub previous_hash: &'a str,
}

pub(crate) fn seal_hash(seal: &SealParts<'_>, events: &[Hash]) -> Hash {
    let mut hasher = Sha256::new();
    hasher.update(format!(
        "lynerrum journal seal v1\n{}\n{}\n{}\n{}\n{}\n{}\n",
        seal.tenant,
        seal.seal_no,
        seal.first_seq,
        seal.last_seq,
        seal.sealed_at,
        seal.previous_hash
    ));
    for hash in events {
        hasher.update(hex(hash));
        hasher.update("\n");
    }
    hasher.finalize().into()
}

/// The `previous_hash` of the first seal.
pub(crate) fn no_seal() -> String {
    "0".repeat(64)
}

/// Something wrong with a chain, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub place: String,
    pub problem: &'static str,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.place, self.problem)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub events: u64,
    pub seals: u64,
    /// The hash of the newest seal. Keep it, to notice later if seals were cut off.
    pub last_hash: Option<String>,
    pub findings: Vec<Finding>,
}

/// More would only repeat the same news.
const MAX_FINDINGS: usize = 100;

/// Checks a chain from its beginning. Give it the events of a seal in order of their
/// numbers, then the seal, and so on.
#[derive(Debug)]
pub struct Checker {
    tenant: Uuid,
    public_key: Vec<u8>,
    previous_hash: String,
    next_seal: i64,
    next_seq: i64,
    hashes: Vec<Hash>,
    summary: Summary,
}

impl Checker {
    #[must_use]
    pub fn new(tenant: Uuid, public_key: Vec<u8>) -> Self {
        Self {
            tenant,
            public_key,
            previous_hash: no_seal(),
            next_seal: 1,
            next_seq: 1,
            hashes: Vec::new(),
            summary: Summary::default(),
        }
    }

    pub(crate) fn found(&mut self, place: String, problem: &'static str) {
        if self.summary.findings.len() < MAX_FINDINGS {
            self.summary.findings.push(Finding { place, problem });
        }
    }

    pub fn event(&mut self, event: &Event) {
        self.summary.events += 1;
        if event.seq != self.next_seq {
            self.found(
                format!("event {}", event.seq),
                "is out of order, or others are missing before it",
            );
        }
        self.next_seq = event.seq.saturating_add(1);
        match event_hash(event) {
            Some(hash) => self.hashes.push(hash),
            None => self.found(
                format!("event {}", event.seq),
                "holds values that Lynerrum never writes",
            ),
        }
    }

    pub fn seal(&mut self, seal: &Seal) {
        self.summary.seals += 1;
        let place = format!("seal {}", seal.seal_no);
        let hashes = std::mem::take(&mut self.hashes);
        if seal.seal_no != self.next_seal {
            self.found(
                place.clone(),
                "is out of order, or others are missing before it",
            );
        }
        if seal.previous_hash != self.previous_hash {
            self.found(place.clone(), "does not follow from the seal before it");
        }
        let count = i64::try_from(hashes.len()).unwrap_or(i64::MAX);
        if seal.last_seq.checked_add(1) != Some(self.next_seq)
            || seal.last_seq.checked_sub(seal.first_seq) != Some(count - 1)
        {
            self.found(place.clone(), "does not cover exactly its events");
        }
        let parts = SealParts {
            tenant: self.tenant,
            seal_no: seal.seal_no,
            first_seq: seal.first_seq,
            last_seq: seal.last_seq,
            sealed_at: &seal.sealed_at,
            previous_hash: &seal.previous_hash,
        };
        let hash = seal_hash(&parts, &hashes);
        if hex(&hash) != seal.hash {
            self.found(
                place.clone(),
                "has another hash than its events: something was changed",
            );
        }
        let signed = URL_SAFE_NO_PAD
            .decode(&seal.signature)
            .is_ok_and(|signature| lynerrum_vault::verify(&self.public_key, &hash, &signature));
        if !signed {
            self.found(place, "is not signed by this shop's key");
        }
        self.previous_hash.clone_from(&seal.hash);
        self.next_seal = seal.seal_no.saturating_add(1);
        self.next_seq = seal.last_seq.saturating_add(1);
        self.summary.last_hash = Some(seal.hash.clone());
    }

    #[must_use]
    pub fn finish(mut self) -> Summary {
        if !self.hashes.is_empty() {
            self.found("the end".to_owned(), "has events that no seal covers");
        }
        self.summary
    }
}

/// Checks an export line by line. `known_key` is the shop's public key from a
/// source you trust; without it the file is only checked against the key it brings,
/// which shows damage but not a forgery made from nothing.
///
/// # Errors
///
/// The number of the first line that is not part of an export.
pub fn check_lines<E>(
    lines: impl Iterator<Item = Result<String, E>>,
    known_key: Option<&str>,
) -> Result<Summary, String> {
    let mut checker: Option<Checker> = None;
    for (i, line) in lines.enumerate() {
        let number = i + 1;
        let line = line.map_err(|_| format!("line {number} cannot be read"))?;
        if line.trim().is_empty() {
            continue;
        }
        let record: Record = serde_json::from_str(&line)
            .map_err(|_| format!("line {number} is not a journal record"))?;
        match (record, checker.as_mut()) {
            (Record::Header(header), None) => {
                if header.version != 1 {
                    return Err(format!("version {} is not known here", header.version));
                }
                let key = URL_SAFE_NO_PAD
                    .decode(known_key.unwrap_or(&header.public_key))
                    .map_err(|_| "the public key cannot be read".to_owned())?;
                checker = Some(Checker::new(header.tenant_id, key));
            }
            (Record::Event(event), Some(checker)) => {
                let exact = OffsetDateTime::parse(&event.at, &Rfc3339)
                    .is_ok_and(|at| time_text(at) == event.at);
                if !exact {
                    checker.found(format!("event {}", event.seq), "has a malformed time");
                }
                checker.event(&event);
            }
            (Record::Seal(seal), Some(checker)) => checker.seal(&seal),
            (Record::Header(_), Some(_)) => {
                return Err(format!("line {number} is a second header"));
            }
            (_, None) => return Err("the first line is not a header".to_owned()),
        }
    }
    checker
        .map(Checker::finish)
        .ok_or_else(|| "the file is empty".to_owned())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use lynerrum_kernel::TenantId;
    use lynerrum_vault::{Signer, Vault};
    use serde_json::json;

    use super::*;

    const TENANT: Uuid = Uuid::from_u128(0x0190_0000_0000_7000_8000_0000_0000_0001);

    fn signer() -> Signer {
        let vault = Vault::from_hex(&"5a".repeat(32)).unwrap();
        vault.tenant(TenantId(TENANT)).signer("journal").unwrap()
    }

    fn event(seq: i64) -> Event {
        Event {
            seq,
            at: format!("2026-01-31T09:30:0{seq}.000000Z"),
            kind: "order.placed".to_owned(),
            entity_id: Uuid::from_u128(7),
            data: json!({ "units": seq, "method": "cod" }),
        }
    }

    fn sealed(seal_no: i64, previous: &str, events: &[Event]) -> Seal {
        let hashes: Vec<Hash> = events.iter().map(|e| event_hash(e).unwrap()).collect();
        let (first_seq, last_seq) = (events[0].seq, events[events.len() - 1].seq);
        let sealed_at = "2026-01-31T09:31:00.000000Z";
        let parts = SealParts {
            tenant: TENANT,
            seal_no,
            first_seq,
            last_seq,
            sealed_at,
            previous_hash: previous,
        };
        let hash = seal_hash(&parts, &hashes);
        Seal {
            seal_no,
            first_seq,
            last_seq,
            hash: hex(&hash),
            previous_hash: previous.to_owned(),
            sealed_at: sealed_at.to_owned(),
            signature: base64url(&signer().sign(&hash)),
        }
    }

    /// Header, events 1 to 3, seal 1, events 4 and 5, seal 2, event 6, seal 3.
    fn chain() -> Vec<Record> {
        let events: Vec<Event> = (1..=6).map(event).collect();
        let one = sealed(1, &no_seal(), &events[..3]);
        let two = sealed(2, &one.hash, &events[3..5]);
        let three = sealed(3, &two.hash, &events[5..]);
        let mut records = vec![Record::Header(Header {
            version: 1,
            tenant_id: TENANT,
            public_key: base64url(&signer().public_key()),
        })];
        records.extend(events[..3].iter().cloned().map(Record::Event));
        records.push(Record::Seal(one));
        records.extend(events[3..5].iter().cloned().map(Record::Event));
        records.push(Record::Seal(two));
        records.push(Record::Event(events[5].clone()));
        records.push(Record::Seal(three));
        records
    }

    fn check(records: &[Record]) -> Summary {
        let lines = records
            .iter()
            .map(|r| Ok::<_, ()>(serde_json::to_string(r).unwrap()));
        check_lines(lines, None).unwrap()
    }

    #[test]
    fn an_untouched_chain_is_sound() {
        let summary = check(&chain());
        assert_eq!((summary.events, summary.seals), (6, 3));
        assert_eq!(summary.findings, []);
    }

    /// Other programs may check exports, so these values must never change.
    #[test]
    fn the_canonical_form_has_not_changed() {
        let mut text = String::new();
        let value = json!({ "b": [1, true, null], "a": "é\"\n\u{1f}", "A": { "z": -5, "y": "" } });
        canonical(&value, &mut text).unwrap();
        assert_eq!(
            text,
            r#"{"A":{"y":"","z":-5},"a":"é\"\n\u001f","b":[1,true,null]}"#
        );
        assert!(canonical(&json!(1.5), &mut String::new()).is_none());

        let hash = event_hash(&event(1)).unwrap();
        let expected = concat!(
            r#"{"at":"2026-01-31T09:30:01.000000Z","data":{"method":"cod","units":1},"#,
            r#""entity_id":"00000000-0000-0000-0000-000000000007","kind":"order.placed","seq":1}"#
        );
        assert_eq!(hash, Hash::from(Sha256::digest(expected)));
        assert_eq!(hex(&hash), EVENT_VECTOR);
        assert_eq!(sealed(1, &no_seal(), &[event(1)]).hash, SEAL_VECTOR);
    }
    const EVENT_VECTOR: &str = "7d70597560b37c3dc7a771f62cc1ff457ccbadab768c7ce0412b977f6077fb93";
    const SEAL_VECTOR: &str = "3c4893f0d64735689556facf71a793dc1532e64670758b7fe39493afdcb71965";

    #[test]
    fn a_changed_event_is_found() {
        for (position, field) in [(1, 0), (2, 1), (5, 2), (8, 3)] {
            let mut records = chain();
            let Record::Event(event) = &mut records[position] else {
                unreachable!()
            };
            match field {
                0 => event.data["units"] = json!(99),
                1 => "order.paid".clone_into(&mut event.kind),
                2 => event.entity_id = Uuid::from_u128(8),
                _ => "2026-01-31T09:30:09.000000Z".clone_into(&mut event.at),
            }
            assert!(!check(&records).findings.is_empty(), "{position}");
        }
    }

    #[test]
    fn a_removed_record_is_found() {
        // All but the header, and the last seal with its event, which only a copy
        // kept elsewhere can prove.
        for position in 1..chain().len() - 1 {
            let mut records = chain();
            records.remove(position);
            assert!(!check(&records).findings.is_empty(), "{position}");
        }
        let mut whole_seal = chain();
        whole_seal.drain(5..8);
        assert!(!check(&whole_seal).findings.is_empty());
    }

    #[test]
    fn a_cut_off_end_changes_the_last_hash() {
        let mut records = chain();
        let before = check(&records).last_hash;
        records.truncate(8);
        let after = check(&records);
        assert_eq!(after.findings, []);
        assert_ne!(after.last_hash, before);
    }

    #[test]
    fn reordered_records_are_found() {
        for (a, b) in [(1, 2), (2, 3), (3, 5), (4, 7), (5, 6)] {
            let mut records = chain();
            records.swap(a, b);
            assert!(!check(&records).findings.is_empty(), "{a} and {b}");
        }
        // Also when the numbers are changed to look right.
        let mut records = chain();
        records.swap(1, 2);
        for (position, seq) in [(1, 1), (2, 2)] {
            if let Record::Event(event) = &mut records[position] {
                event.seq = seq;
            }
        }
        assert!(!check(&records).findings.is_empty());
    }

    #[test]
    fn an_inserted_record_is_found() {
        for position in 1..=chain().len() {
            let mut records = chain();
            records.insert(position, Record::Event(event(4)));
            assert!(!check(&records).findings.is_empty(), "{position}");
        }
    }

    /// Somebody who can write to the database but has no key makes a new chain.
    #[test]
    fn a_chain_made_with_another_key_is_found() {
        let other = Vault::from_hex(&"77".repeat(32)).unwrap();
        let other = other.tenant(TenantId(TENANT)).signer("journal").unwrap();
        let key = base64url(&other.public_key());
        let lines = chain();
        let lines = lines
            .iter()
            .map(|r| Ok::<_, ()>(serde_json::to_string(r).unwrap()));
        let summary = check_lines(lines, Some(&key)).unwrap();
        assert_eq!(summary.findings.len(), 3);
    }

    #[test]
    fn a_file_that_is_no_export_is_an_error() {
        let check = |text: &str| check_lines(text.lines().map(|l| Ok::<_, ()>(l.to_owned())), None);
        assert!(check("").is_err());
        assert!(check("hello").is_err());
        let event = serde_json::to_string(&chain()[1]).unwrap();
        assert!(check(&event).is_err());
        let header = serde_json::to_string(&chain()[0]).unwrap();
        assert!(check(&format!("{header}\n{header}")).is_err());
        assert!(check(&format!("{header}\n{{\"type\":\"event\"}}")).is_err());
    }
}
