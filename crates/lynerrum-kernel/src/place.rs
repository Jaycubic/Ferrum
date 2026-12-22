// SPDX-License-Identifier: AGPL-3.0-only

/// The states of GST and the first three digits of their pincodes. The state decides
/// between IGST and CGST with SGST, so a wrong one makes a wrong invoice.
///
/// From "State Codes" and "Pincode State Mapping Pattern" at
/// <https://einvoice1.gst.gov.in/Others/MasterCodes>, read on 23 December 2026. The
/// government's own e-invoice service refuses an address that does not fit it. Codes
/// 96, 97 and 99 are left out, because they are not places in India with a pincode,
/// and 25, because Daman and Diu joined 26 in 2020: two codes for one territory would
/// make a sale inside it look like one between states.
///
/// Many ranges overlap, and then every state in them is accepted.
const STATES: [(&str, &[(u16, u16)]); 36] = [
    ("01", &[(180, 194)]),
    ("02", &[(171, 177)]),
    ("03", &[(140, 160)]),
    ("04", &[(160, 160)]),
    ("05", &[(244, 263)]),
    ("06", &[(121, 136)]),
    ("07", &[(110, 110)]),
    ("08", &[(301, 345)]),
    ("09", &[(201, 285)]),
    ("10", &[(800, 855)]),
    ("11", &[(737, 737)]),
    ("12", &[(790, 792)]),
    ("13", &[(797, 798)]),
    ("14", &[(795, 795)]),
    ("15", &[(796, 796)]),
    ("16", &[(799, 799)]),
    ("17", &[(793, 794)]),
    ("18", &[(781, 788)]),
    ("19", &[(700, 743)]),
    ("20", &[(813, 835)]),
    ("21", &[(751, 770)]),
    ("22", &[(490, 497)]),
    ("23", &[(450, 488)]),
    ("24", &[(360, 396)]),
    ("26", &[(362, 362), (396, 396)]),
    ("27", &[(400, 445)]),
    ("29", &[(560, 591)]),
    ("30", &[(403, 403)]),
    ("31", &[(682, 682)]),
    ("32", &[(670, 695)]),
    ("33", &[(600, 643)]),
    // 673 is not in the list. It is Mahe, a part of Puducherry inside Kerala.
    (
        "34",
        &[(533, 533), (605, 605), (607, 607), (609, 609), (673, 673)],
    ),
    ("35", &[(744, 744)]),
    ("36", &[(500, 509)]),
    ("37", &[(500, 535)]),
    ("38", &[(194, 194)]),
];

/// Why a state and a pincode do not belong together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceError {
    /// No state has this code.
    UnknownState,
    /// The pincode is certainly in another state.
    OtherState,
}

/// Refuses a state that does not exist, and one where the pincode certainly is not.
/// A pincode that no state has in the list, such as the army's, says nothing.
pub fn check_place(state: &str, pincode: &str) -> Result<(), PlaceError> {
    let (_, own) = STATES
        .iter()
        .find(|(code, _)| *code == state)
        .ok_or(PlaceError::UnknownState)?;
    let prefix = pincode.get(..3).and_then(|text| text.parse::<u16>().ok());
    let has = |ranges: &[(u16, u16)]| {
        prefix.is_some_and(|prefix| {
            ranges
                .iter()
                .any(|(first, last)| (*first..=*last).contains(&prefix))
        })
    };
    if has(own) || !STATES.iter().any(|(_, ranges)| has(ranges)) {
        Ok(())
    } else {
        Err(PlaceError::OtherState)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_exists_and_fits_the_pincode() {
        for (state, pincode) in [("27", "411001"), ("29", "560001"), ("34", "605001")] {
            assert_eq!(check_place(state, pincode), Ok(()), "{state} {pincode}");
        }
        // 403 is Goa's, inside Maharashtra's range. 900 is the army's.
        assert_eq!(check_place("30", "403001"), Ok(()));
        assert_eq!(check_place("27", "900056"), Ok(()));
        assert_eq!(check_place("27", "560001"), Err(PlaceError::OtherState));
        for state in ["00", "25", "28", "99", "MH", ""] {
            assert_eq!(check_place(state, "560001"), Err(PlaceError::UnknownState));
        }
    }
}
