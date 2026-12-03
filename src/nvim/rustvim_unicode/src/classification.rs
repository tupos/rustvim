//! Unicode 18 category predicates for grapheme compatibility and environment names.

#![forbid(unsafe_code)]

/// Category groups distinguish only the combinations used by these predicates.
///
/// Nonspacing and enclosing marks also count as alphanumeric. Keeping them in a
/// separate group lets all three predicates share one generated lookup table.
#[derive(Clone, Copy)]
enum CategoryGroup {
    /// Codepoints whose general category is Unassigned (Cn).
    Unassigned,
    /// Letters, spacing marks, and numbers.
    Alphanumeric,
    /// Nonspacing and enclosing marks (Mn and Me), also alphanumeric.
    LegacyComposing,
    /// Assigned codepoints outside the letter, mark, and number categories.
    Other,
}

/// Tables generated at build time from the vendored Unicode category data.
mod data {
    use super::CategoryGroup;
    use crate::tables::BlockTable;

    include!(concat!(env!("OUT_DIR"), "/categories.rs"));
}

/// Reports whether a character is a nonspacing or enclosing mark (Mn or Me).
///
/// This preserves legacy composing rules used by regular expressions and spelling.
/// Spacing marks, joiners, and emoji modifiers follow different grapheme rules.
pub fn is_legacy_composing(character: char) -> bool {
    !character.is_ascii()
        && matches!(
            data::CATEGORIES.get(character),
            CategoryGroup::LegacyComposing
        )
}

/// Reports whether a character is a Unicode letter, mark, or number (L*, M*, N*).
///
/// Unlike char::is_alphanumeric, environment-variable names include every mark
/// category, including spacing and enclosing marks.
pub fn is_alphanumeric(character: char) -> bool {
    if character.is_ascii() {
        character.is_ascii_alphanumeric()
    } else {
        matches!(
            data::CATEGORIES.get(character),
            CategoryGroup::Alphanumeric | CategoryGroup::LegacyComposing
        )
    }
}

/// Reports whether a scalar has a category other than Unassigned (Cn).
///
/// Controls, format characters, and private-use scalars count as assigned.
/// Reserved and noncharacter codepoints do not.
pub fn is_assigned(character: char) -> bool {
    character.is_ascii() || !matches!(data::CATEGORIES.get(character), CategoryGroup::Unassigned)
}

#[cfg(test)]
mod tests {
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

    /// Category and assignment changes at 256-codepoint block edges stay exact.
    #[test]
    fn categories_cross_block_boundaries() {
        for (character, composing, alphanumeric, assigned) in [
            ('\u{2ff}', false, false, true),
            ('\u{300}', true, true, true),
            ('\u{ffff}', false, false, false),
            ('\u{10000}', false, true, true),
            ('\u{e00ff}', false, false, false),
            ('\u{e0100}', true, true, true),
            ('\u{10fffd}', false, false, true),
            ('\u{10fffe}', false, false, false),
            ('\u{10ffff}', false, false, false),
        ] {
            assert_eq!(is_legacy_composing(character), composing, "{character:?}");
            assert_eq!(is_alphanumeric(character), alphanumeric, "{character:?}");
            assert_eq!(is_assigned(character), assigned, "{character:?}");
        }
    }
}
