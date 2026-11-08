//! Intrinsic Unicode 18 widths, preserving utf8proc's property semantics.

#![forbid(unsafe_code)]

use crate::decoding::decode;
use crate::decoding::sequence_len;
use crate::graphemes::state::BoundaryClass;
use crate::graphemes::state::Properties;

/// Intrinsic horizontal width before the editor applies its display policy.
///
/// Combining and control codepoints can have zero intrinsic width. Their final
/// display still depends on cluster context, printability, and editor settings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CellWidth {
    /// No intrinsic horizontal width.
    Zero,
    /// One terminal cell.
    Single,
    /// Two terminal cells.
    Double,
}

impl From<CellWidth> for usize {
    /// Returns the intrinsic number of terminal cells.
    fn from(width: CellWidth) -> Self {
        match width {
            CellWidth::Zero => 0,
            CellWidth::Single => 1,
            CellWidth::Double => 2,
        }
    }
}

/// Intrinsic width and East Asian ambiguity are independent Unicode properties.
///
/// A nonspacing mark can be both zero-width and ambiguous. Reserved codepoints
/// use the native fallback of one cell without the ambiguity flag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WidthProperties {
    /// Intrinsic width before printability, option, or user-override adjustments.
    pub width: CellWidth,
    /// Whether East_Asian_Width is Ambiguous for this assigned scalar.
    pub ambiguous: bool,
}

/// Deduplicated blocks generated from category and East Asian Width data.
mod data {
    use super::CellWidth;
    use super::WidthProperties;
    use crate::tables::BlockTable;

    include!(concat!(env!("OUT_DIR"), "/widths.rs"));
}

impl From<char> for WidthProperties {
    /// Looks up both width properties through the shared block-table implementation.
    #[inline]
    fn from(character: char) -> Self {
        data::WIDTHS.get(character)
    }
}

/// Reports whether the first character or an immediate VS16 can vary terminal width.
///
/// This follows Neovim's ambiguity predicate: assigned ambiguous-width characters,
/// extended pictographs, and regional indicators qualify independently of options.
/// An immediate VS16 qualifies even after ASCII or an invalid one-byte base.
/// NUL ends the input; malformed bases recover as one byte and legacy lengths remain.
pub fn has_ambiguous_width(input: &[u8]) -> bool {
    has_ambiguous_width_iter(input.iter().copied())
}

/// Shares the ambiguity rules with the C adapter while requesting only needed bytes.
///
/// Lazy input preserves native early exits without scanning a whole C string.
/// One native codepoint occupies at most six bytes; failed decoding retains one
/// byte as its base, so prefetched bytes remain available for the selector check.
pub(crate) fn has_ambiguous_width_iter(input: impl Iterator<Item = u8>) -> bool {
    let mut input = input.take_while(|&byte| byte != 0);
    let Some(first) = input.next() else {
        return false;
    };
    let Some(second) = input.next() else {
        return false;
    };
    if first.is_ascii() {
        return second == 0xef && input.next() == Some(0xb8) && input.next() == Some(0x8f);
    }
    // Six bytes cover Neovim's longest supported legacy UTF-8 sequence.
    let mut prefix = [0; 6];
    prefix[0] = first;
    prefix[1] = second;
    let expected = sequence_len(first).unwrap_or(1);
    let mut read = 2;
    while read < expected && prefix[read - 1] & 0xc0 == 0x80 {
        let Some(byte) = input.next() else { break };
        prefix[read] = byte;
        read += 1;
    }
    let decoded = decode(&prefix[..read]).ok();
    if decoded
        .and_then(|decoded| char::from_u32(decoded.value))
        .filter(|character| !character.is_ascii())
        .is_some_and(|character| {
            WidthProperties::from(character).ambiguous
                || matches!(
                    Properties::from(character).boundary,
                    BoundaryClass::ExtendedPictographic | BoundaryClass::RegionalIndicator
                )
        })
    {
        return true;
    }
    let base_len = decoded.map_or(1, |decoded| decoded.len);
    let mut following = prefix[base_len..read].iter().copied().chain(input);
    b"\xef\xb8\x8f"
        .iter()
        .all(|&expected| following.next() == Some(expected))
}

/// Checks category precedence, compatibility defaults, and block boundaries.
#[cfg(test)]
mod tests {
    use super::CellWidth::*;
    use super::WidthProperties;
    use super::has_ambiguous_width;
    use super::has_ambiguous_width_iter;

    /// Category defaults and East Asian overrides retain their native precedence.
    #[test]
    fn categories_and_east_asian_widths() {
        for (character, width, ambiguous) in [
            ('\0', Zero, false),
            ('\n', Zero, false),
            ('A', Single, false),
            ('\u{301}', Zero, true),
            ('\u{903}', Zero, false),
            ('\u{20dd}', Zero, false),
            ('\u{200d}', Zero, false),
            ('\u{3000}', Double, false),
            ('\u{302e}', Double, false),
            ('界', Double, false),
            ('🌾', Double, false),
            ('\u{ff9e}', Single, false),
        ] {
            assert_eq!(
                WidthProperties::from(character),
                WidthProperties { width, ambiguous },
                "{character:?}"
            );
        }
    }

    /// Soft hyphen and reserved wide ranges preserve the native compatibility defaults.
    #[test]
    fn compatibility_exceptions_and_unassigned_defaults() {
        assert_eq!(
            WidthProperties::from('\u{ad}'),
            WidthProperties {
                width: Single,
                ambiguous: true
            },
        );
        for character in ['\u{2028}', '\u{2029}'] {
            assert_eq!(
                WidthProperties::from(character).width,
                Zero,
                "{character:?}"
            );
        }
        for character in [
            '\u{378}',
            '\u{1f02c}',
            '\u{2a6e0}',
            '\u{ffff}',
            '\u{10ffff}',
        ] {
            assert_eq!(
                WidthProperties::from(character),
                WidthProperties {
                    width: Single,
                    ambiguous: false
                },
                "{character:?}"
            );
        }
    }

    /// Ambiguity includes private use and can coexist with an intrinsic zero width.
    #[test]
    fn ambiguity_is_independent_of_intrinsic_width() {
        for character in ['¡', 'α', '€', '\u{e000}', '\u{10fffd}'] {
            assert_eq!(
                WidthProperties::from(character),
                WidthProperties {
                    width: Single,
                    ambiguous: true
                },
                "{character:?}"
            );
        }
        let combining = WidthProperties::from('\u{301}');
        assert_eq!(combining.width, Zero);
        assert!(combining.ambiguous);
    }

    /// Category changes, holes, and variation selectors survive block boundaries.
    #[test]
    fn properties_cross_block_boundaries() {
        for (character, width, ambiguous) in [
            ('\u{2ff}', Single, false),
            ('\u{300}', Zero, true),
            ('\u{feff}', Zero, false),
            ('\u{ff00}', Single, false),
            ('\u{ff01}', Double, false),
            ('\u{e00ff}', Single, false),
            ('\u{e0100}', Zero, true),
        ] {
            assert_eq!(
                WidthProperties::from(character),
                WidthProperties { width, ambiguous },
                "{character:?}"
            );
        }
    }

    /// Each native source of width uncertainty is independent of display options.
    #[test]
    fn ambiguity_query_covers_native_properties() {
        for (input, expected) in [
            ("", false),
            ("A", false),
            ("AB", false),
            ("界", false),
            ("α", true),
            ("¡", true),
            ("©", true),
            ("®", true),
            ("❤", true),
            ("🌾", true),
            ("🇦", true),
            ("\u{1f3fb}", false),
            ("\u{e000}", true),
            ("\u{1f02c}", false),
        ] {
            assert_eq!(has_ambiguous_width(input.as_bytes()), expected, "{input:?}");
        }
    }

    /// Only an immediate VS16 changes a non-ambiguous base's result.
    #[test]
    fn ambiguity_query_checks_only_the_immediate_selector() {
        for (input, expected) in [
            ("A\u{fe0f}", true),
            ("界\u{fe0f}", true),
            ("A\u{fe0e}", false),
            ("A\u{301}\u{fe0f}", false),
            ("AB\u{fe0f}", false),
            ("©\u{fe0e}", true),
            ("A\0\u{fe0f}", false),
            ("\0α", false),
        ] {
            assert_eq!(has_ambiguous_width(input.as_bytes()), expected, "{input:?}");
        }
        for bytes in [b"A\xef".as_slice(), b"A\xef\xb8"] {
            assert!(!has_ambiguous_width(bytes), "{bytes:x?}");
        }
    }

    /// Invalid bases recover as one byte; legacy values retain their decoded lengths.
    #[test]
    fn ambiguity_query_preserves_native_byte_recovery() {
        for (input, expected) in [
            (b"\xff\xef\xb8\x8f".as_slice(), true),
            (b"\x80\xef\xb8\x8f", true),
            (b"\xf0\xef\xb8\x8f", true),
            (b"\xe0\x8e\xb1", true),
            (b"\xf8\x80\x80\x8e\xb1", true),
            (b"\xfc\x80\x80\x80\x8e\xb1", true),
            (b"\xc0\x80\xef\xb8\x8f", true),
            (b"\xc1\xa1\xef\xb8\x8f", true),
            (b"\xf4\x90\x80\x80\xef\xb8\x8f", true),
            (b"\xed\xa0\x80", false),
            (b"\xfd\xbf\xbf\xbf\xbf\xbf", false),
            (b"\xe2\x82", false),
            (b"\xe2\x82\0\xef\xb8\x8f", false),
            (b"\xff", false),
        ] {
            assert_eq!(has_ambiguous_width(input), expected, "{input:x?}");
        }
    }

    /// Early answers do not consume a terminator or unrelated following bytes.
    #[test]
    fn ambiguity_iterator_stops_at_the_required_prefix() {
        for (prefix, expected) in [
            (b"\0".as_slice(), false),
            (b"A\0", false),
            (b"AB", false),
            ("α".as_bytes(), true),
            ("©".as_bytes(), true),
            ("🌾".as_bytes(), true),
            ("界\0".as_bytes(), false),
            (b"\xf0\xef\xb8\x8f", true),
            (b"A\xef\xb8X", false),
        ] {
            let input = prefix.iter().copied().chain(std::iter::from_fn(|| {
                panic!("read beyond required prefix {prefix:x?}")
            }));
            assert_eq!(has_ambiguous_width_iter(input), expected, "{prefix:x?}");
        }
    }
}
