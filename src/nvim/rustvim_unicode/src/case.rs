//! Unicode case mapping and folding with Neovim's single-codepoint result rule.

#![forbid(unsafe_code)]

/// Mapping offsets generated from the vendored Unicode case data.
mod data {
    use crate::tables::BlockTable;

    include!(concat!(env!("OUT_DIR"), "/case_folding.rs"));
    include!(concat!(env!("OUT_DIR"), "/simple_case.rs"));
}

/// Returns the full case fold when it contains exactly one Unicode scalar.
///
/// Expanding folds retain the original character, including sharp S, dotted
/// capital I, and ligatures. Simple-only and Turkic mappings are excluded.
/// The lookup uses immutable blocks and allocates no storage.
pub fn fold(character: char) -> char {
    if character.is_ascii() {
        return character.to_ascii_lowercase();
    }
    apply_offset(character, data::CASE_FOLD_DELTAS.get(character))
}

/// Returns the simple uppercase mapping, preserving Neovim's `ß` to `ẞ` behavior.
pub fn uppercase(character: char) -> char {
    apply_offset(character, data::UPPERCASE_DELTAS.get(character))
}

/// Returns the simple lowercase mapping, or the input if no mapping exists.
pub fn lowercase(character: char) -> char {
    apply_offset(character, data::LOWERCASE_DELTAS.get(character))
}

/// Applies an offset generated from a validated source and target scalar.
fn apply_offset(character: char, offset: i32) -> char {
    let value = u32::from(character)
        .checked_add_signed(offset)
        .expect("generated case offsets stay within Unicode");
    char::from_u32(value).expect("generated case targets are Unicode scalars")
}

#[cfg(test)]
mod tests {
    use super::fold;
    use super::lowercase;
    use super::uppercase;
    use crate::ffi::utf_fold;

    /// Simple mappings return one scalar, including titlecase and supplementary letters.
    #[test]
    fn simple_case_mappings_follow_unicode18_and_editor_rules() {
        for (character, upper, lower) in [
            ('A', 'A', 'a'),
            ('z', 'Z', 'z'),
            ('ß', 'ẞ', 'ß'),
            ('ẞ', 'ẞ', 'ß'),
            ('İ', 'İ', 'i'),
            ('ǅ', 'Ǆ', 'ǆ'),
            ('ᾀ', 'ᾈ', 'ᾀ'),
            ('ﬀ', 'ﬀ', 'ﬀ'),
            ('\u{10400}', '\u{10400}', '\u{10428}'),
            ('\u{10428}', '\u{10400}', '\u{10428}'),
        ] {
            assert_eq!(uppercase(character), upper, "{character:?}");
            assert_eq!(lowercase(character), lower, "{character:?}");
        }
    }

    /// Common full folds preserve nonletters and cover BMP and supplementary scripts.
    #[test]
    fn single_codepoint_folds_follow_unicode18() {
        for (character, expected) in [
            ('\0', '\0'),
            ('A', 'a'),
            ('Z', 'z'),
            ('a', 'a'),
            ('[', '['),
            ('É', 'é'),
            ('µ', 'μ'),
            ('ſ', 's'),
            ('Σ', 'σ'),
            ('ς', 'σ'),
            ('K', 'k'),
            ('\u{10400}', '\u{10428}'),
            ('\u{10ffff}', '\u{10ffff}'),
        ] {
            assert_eq!(fold(character), expected, "{character:?}");
        }
    }

    /// An expanding full fold stays unchanged even when a simple fold also exists.
    #[test]
    fn expanding_full_folds_preserve_the_original_character() {
        for character in ['ß', 'İ', 'ẞ', '\u{1f88}', 'ﬀ', 'և'] {
            assert_eq!(fold(character), character, "{character:?}");
        }
    }

    /// The C boundary preserves signed values and values outside the scalar range.
    #[test]
    fn native_folding_preserves_invalid_values() {
        for value in [
            i32::MIN,
            -1,
            0,
            0xd800,
            0xdbff,
            0xdc00,
            0xdfff,
            0x110000,
            9_000_000,
            i32::MAX,
        ] {
            assert_eq!(utf_fold(value), value, "{value:#x}");
        }
    }
}
