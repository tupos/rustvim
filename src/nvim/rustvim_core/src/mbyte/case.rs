//! Neovim's single-codepoint case folding and byte comparison.

#![forbid(unsafe_code)]

use std::cmp::Ordering;

use rustvim_unicode::case::single_scalar_fold;
use rustvim_unicode::decoding::decode_after_first;
use rustvim_unicode::encoding::EncodedCodepoint;

/// Returns the full case fold when it contains exactly one Unicode scalar.
///
/// Expanding folds retain the original character, including sharp S, dotted
/// capital I, and ligatures. Simple-only and Turkic mappings are excluded.
/// The lookup uses immutable blocks and allocates no storage.
pub(super) fn fold(character: char) -> char {
    if character.is_ascii() {
        return character.to_ascii_lowercase();
    }
    single_scalar_fold(character).unwrap_or(character)
}

/// Describes the point at which two inputs compare differently or end.
///
/// Keeping the mismatched values lets the C adapter preserve its exact return
/// value. End-of-input comparisons already have an ordering.
#[derive(Debug, Eq, PartialEq)]
pub(super) enum Comparison {
    /// At least one input ended before a mismatch.
    EndOfInput(Ordering),
    /// The first unequal pair of folded codepoints or unsigned bytes.
    Mismatch {
        /// Value from the first input.
        first: i32,
        /// Value from the second input.
        second: i32,
    },
}

/// The next codepoint relevant to the comparison.
enum ComparisonCodepoint {
    /// The input or a decoded zero ended the scan.
    End,
    /// A decoded nonzero value.
    Value(i32),
    /// A byte sequence that must be compared as raw bytes.
    Malformed,
}

/// Compares inputs that stop before NUL, requesting bytes only when needed.
pub(super) fn compare_ignore_case(
    mut first: impl Iterator<Item = u8> + Clone,
    mut second: impl Iterator<Item = u8> + Clone,
) -> Comparison {
    use ComparisonCodepoint::End;
    use ComparisonCodepoint::Malformed;
    use ComparisonCodepoint::Value;

    loop {
        // Keep the unread suffixes in case either codepoint fails to decode.
        let first_suffix = first.clone();
        let second_suffix = second.clone();
        match (
            read_comparison_codepoint(&mut first),
            read_comparison_codepoint(&mut second),
        ) {
            (End, End) => return Comparison::EndOfInput(Ordering::Equal),
            (End, _) => return Comparison::EndOfInput(Ordering::Less),
            (_, End) => return Comparison::EndOfInput(Ordering::Greater),
            (Value(a), Value(b)) => {
                if a == b {
                    continue;
                }
                let first = map_case(a, fold);
                let second = map_case(b, fold);
                if first != second {
                    return Comparison::Mismatch { first, second };
                }
            }
            (Value(value), Malformed) => {
                let folded = EncodedCodepoint::new(map_case(value, fold));
                return compare_bytes(folded.as_bytes().iter().copied(), second_suffix);
            }
            (Malformed, Value(value)) => {
                let folded = EncodedCodepoint::new(map_case(value, fold));
                return compare_bytes(first_suffix, folded.as_bytes().iter().copied());
            }
            (Malformed, Malformed) => return compare_bytes(first_suffix, second_suffix),
        }
    }
}

/// Reads one codepoint using Neovim's comparison-specific decoding rules.
fn read_comparison_codepoint(mut bytes: impl Iterator<Item = u8>) -> ComparisonCodepoint {
    use ComparisonCodepoint::End;
    use ComparisonCodepoint::Malformed;
    use ComparisonCodepoint::Value;

    let Some(first) = bytes.next() else {
        return End;
    };
    if first.is_ascii() {
        return Value(i32::from(first));
    }
    let Ok(decoded) = decode_after_first(first, bytes) else {
        return Malformed;
    };
    match decoded.value {
        0 => End,
        // Legacy comparison rejects overlong encodings equal to their lead
        // byte. C3 83 is a valid encoding of U+00C3 and compares normally.
        value if value == u32::from(first) && first != 0xc3 => Malformed,
        value => Value(i32::try_from(value).expect("legacy UTF-8 uses at most 31 value bits")),
    }
}

/// Finds the first unequal byte or the end of an input.
fn compare_bytes(
    mut first: impl Iterator<Item = u8>,
    mut second: impl Iterator<Item = u8>,
) -> Comparison {
    loop {
        match (first.next(), second.next()) {
            (Some(a), Some(b)) if a != b => {
                return Comparison::Mismatch {
                    first: i32::from(a),
                    second: i32::from(b),
                };
            }
            (Some(_), Some(_)) => {}
            (a, b) => return Comparison::EndOfInput(a.cmp(&b)),
        }
    }
}

/// Maps one scalar and passes non-scalar integer values through unchanged.
pub(super) fn map_case(value: i32, mapping: impl FnOnce(char) -> char) -> i32 {
    let Some(character) = u32::try_from(value).ok().and_then(char::from_u32) else {
        return value;
    };
    i32::try_from(u32::from(mapping(character))).expect("Unicode scalars fit in i32")
}

#[cfg(test)]
mod tests {
    use super::Comparison;
    use super::compare_ignore_case;
    use super::fold;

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

    /// An early mismatch reports the folded values and leaves the tails unread.
    #[test]
    fn comparison_stops_after_first_difference() {
        let first = std::iter::once(b'A').chain(std::iter::once_with(|| panic!("overread")));
        let second = std::iter::once(b'Z').chain(std::iter::once_with(|| panic!("overread")));
        assert_eq!(
            compare_ignore_case(first, second),
            Comparison::Mismatch {
                first: i32::from(b'a'),
                second: i32::from(b'z'),
            }
        );
    }
}
