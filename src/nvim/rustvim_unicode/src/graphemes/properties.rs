//! Unicode 18 property lookup for the native-compatible grapheme state machine.

#![forbid(unsafe_code)]

use std::ops::RangeInclusive;

use super::state::BoundaryClass;
use super::state::IndicClass;
use super::state::Properties;
use crate::classification::is_assigned;

/// One inclusive codepoint interval sharing the same Unicode property value.
struct PropertyRange<T> {
    /// Inclusive interval from the generated Unicode data.
    codepoints: RangeInclusive<u32>,
    /// Typed grapheme boundary class or Indic conjunct role.
    value: T,
}

/// Typed tables generated from the vendored Unicode property files.
mod data {
    use super::BoundaryClass;
    use super::IndicClass;
    use super::PropertyRange;

    include!(concat!(env!("OUT_DIR"), "/grapheme_properties.rs"));
}

impl From<char> for Properties {
    /// Looks up both properties, preserving native defaults for unassigned scalars.
    fn from(character: char) -> Self {
        if !is_assigned(character) {
            return Self {
                boundary: BoundaryClass::Other,
                indic: IndicClass::None,
            };
        }
        Self {
            boundary: lookup(data::BOUNDARY, character).unwrap_or(BoundaryClass::Other),
            indic: lookup(data::INDIC, character).unwrap_or(IndicClass::None),
        }
    }
}

/// Finds a scalar's property in a sorted table of disjoint inclusive ranges.
fn lookup<T: Copy>(ranges: &[PropertyRange<T>], character: char) -> Option<T> {
    let value = u32::from(character);
    let index = ranges.partition_point(|range| *range.codepoints.end() < value);
    ranges
        .get(index)
        .filter(|range| range.codepoints.contains(&value))
        .map(|range| range.value)
}

#[cfg(test)]
mod tests {
    use super::BoundaryClass::*;
    use super::IndicClass;
    use super::Properties;

    /// Unicode classes, emoji overrides, and independent Indic roles retain their meanings.
    #[test]
    fn properties_cover_boundary_and_indic_classes() {
        for (character, boundary, indic) in [
            ('A', Other, IndicClass::None),
            ('\r', CarriageReturn, IndicClass::None),
            ('\n', LineFeed, IndicClass::None),
            ('\0', Control, IndicClass::None),
            ('\u{301}', Extend, IndicClass::Extend),
            ('\u{1100}', HangulL, IndicClass::None),
            ('\u{1160}', HangulV, IndicClass::None),
            ('\u{11a8}', HangulT, IndicClass::None),
            ('\u{ac00}', HangulLv, IndicClass::None),
            ('\u{ac01}', HangulLvt, IndicClass::None),
            ('\u{1f1e6}', RegionalIndicator, IndicClass::None),
            ('\u{903}', SpacingMark, IndicClass::None),
            ('\u{600}', Prepend, IndicClass::None),
            ('\u{200d}', Zwj, IndicClass::Extend),
            ('\u{200c}', Extend, IndicClass::None),
            ('🌾', ExtendedPictographic, IndicClass::None),
            ('\u{1f3fb}', Extend, IndicClass::Extend),
            ('क', Other, IndicClass::Consonant),
            ('\u{94d}', Extend, IndicClass::Linker),
            ('\u{1cf5}', Other, IndicClass::Linker),
            ('\u{11a3a}', Other, IndicClass::Linker),
            ('\u{2065}', Other, IndicClass::None),
            ('\u{1f02c}', Other, IndicClass::None),
            ('\u{e000}', Other, IndicClass::None),
            ('\u{10ffff}', Other, IndicClass::None),
        ] {
            assert_eq!(
                Properties::from(character),
                Properties { boundary, indic },
                "{character:?}"
            );
        }
    }
}
