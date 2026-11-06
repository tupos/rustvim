//! Unicode 18 category predicates for grapheme compatibility and environment names.

#![forbid(unsafe_code)]

use std::ops::RangeInclusive;

/// Tables generated at build time from the vendored Unicode category data.
mod data {
    include!(concat!(env!("OUT_DIR"), "/categories.rs"));
}

/// Reports whether a character is a nonspacing or enclosing mark (Mn or Me).
///
/// This preserves legacy composing rules used by regular expressions and spelling.
/// Spacing marks, joiners, and emoji modifiers follow different grapheme rules.
pub fn is_legacy_composing(character: char) -> bool {
    !character.is_ascii() && contains(data::LEGACY_COMPOSING, character)
}

/// Reports whether a character is a Unicode letter, mark, or number (L*, M*, N*).
///
/// Unlike char::is_alphanumeric, environment-variable names include every mark
/// category, including spacing and enclosing marks.
pub fn is_alphanumeric(character: char) -> bool {
    if character.is_ascii() {
        character.is_ascii_alphanumeric()
    } else {
        contains(data::ALPHANUMERIC, character)
    }
}

/// Reports whether a scalar has a category other than Unassigned (Cn).
///
/// Controls, format characters, and private-use scalars count as assigned.
/// Reserved and noncharacter codepoints do not.
pub fn is_assigned(character: char) -> bool {
    character.is_ascii() || !contains(data::UNASSIGNED, character)
}

/// Finds a scalar value in sorted, disjoint inclusive ranges.
fn contains(ranges: &[RangeInclusive<u32>], character: char) -> bool {
    let value = u32::from(character);
    let index = ranges.partition_point(|range| *range.end() < value);
    ranges
        .get(index)
        .is_some_and(|range| range.contains(&value))
}

#[cfg(test)]
mod tests {
    use super::contains;
    use super::data;
    use super::is_alphanumeric;
    use super::is_assigned;
    use super::is_legacy_composing;

    /// Letters, marks, and numbers retain the distinct native category rules.
    #[test]
    fn category_groups_preserve_legacy_rules() {
        for (character, composing, alphanumeric) in [
            ('A', false, true),
            ('é', false, true),
            ('ǅ', false, true),
            ('ʰ', false, true),
            ('あ', false, true),
            ('\u{301}', true, true),
            ('\u{34f}', true, true),
            ('\u{20dd}', true, true),
            ('\u{903}', false, true),
            ('\u{93e}', false, true),
            ('٣', false, true),
            ('Ⅷ', false, true),
            ('²', false, true),
            ('\u{200d}', false, false),
            ('\u{1f3fb}', false, false),
            ('_', false, false),
            (' ', false, false),
            ('\0', false, false),
            ('\u{378}', false, false),
            ('\u{e000}', false, false),
            ('🌾', false, false),
            ('\u{10ffff}', false, false),
        ] {
            assert_eq!(is_legacy_composing(character), composing, "{character:?}");
            assert_eq!(is_alphanumeric(character), alphanumeric, "{character:?}");
        }
    }

    /// Assignment includes private-use and control scalars but excludes reserved values.
    #[test]
    fn assignment_preserves_unicode_categories() {
        for character in [
            '\0',
            'A',
            '\u{301}',
            '\u{600}',
            '\u{200d}',
            '\u{e000}',
            '\u{f0000}',
            '\u{fffd}',
            '🌾',
        ] {
            assert!(is_assigned(character), "{character:?}");
        }
        for character in [
            '\u{378}',
            '\u{2065}',
            '\u{1f02c}',
            '\u{fdd0}',
            '\u{ffff}',
            '\u{10ffff}',
        ] {
            assert!(!is_assigned(character), "{character:?}");
        }
    }

    /// Generated tables are ordered, merged, and recognize exact range boundaries.
    #[test]
    fn generated_ranges_have_exact_boundaries() {
        for ranges in [data::LEGACY_COMPOSING, data::ALPHANUMERIC, data::UNASSIGNED] {
            assert!(!ranges.is_empty());
            for pair in ranges.windows(2) {
                assert!(*pair[0].end() + 1 < *pair[1].start());
            }
            for range in ranges {
                let first = char::from_u32(*range.start()).unwrap();
                let last = char::from_u32(*range.end()).unwrap();
                assert!(contains(ranges, first), "{first:?}");
                assert!(contains(ranges, last), "{last:?}");
                if let Some(before) = range.start().checked_sub(1).and_then(char::from_u32) {
                    assert!(!contains(ranges, before), "{before:?}");
                }
                if let Some(after) = char::from_u32(range.end() + 1) {
                    assert!(!contains(ranges, after), "{after:?}");
                }
            }
        }
    }
}
