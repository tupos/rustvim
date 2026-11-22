//! Case mappings backed by the generated Unicode tables.

#![forbid(unsafe_code)]

/// Mapping offsets generated from the vendored Unicode case data.
mod data {
    use crate::tables::BlockTable;

    include!(concat!(env!("OUT_DIR"), "/case_folding.rs"));
    include!(concat!(env!("OUT_DIR"), "/simple_case.rs"));
}

/// Returns a different scalar when the full Unicode fold has one scalar.
///
/// An expanding or identity fold has no entry in this lookup.
pub fn single_scalar_fold(character: char) -> Option<char> {
    let offset = data::CASE_FOLD_DELTAS.get(character);
    (offset != 0).then(|| apply_offset(character, offset))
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
    use super::lowercase;
    use super::uppercase;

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
}
