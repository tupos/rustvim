//! Unicode 18 width properties and Neovim's character display policy.

#![forbid(unsafe_code)]

/// Owned and validated setcellwidths() ranges, independent of editor globals.
pub mod overrides;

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

/// A validated setcellwidths() entry can select only one or two cells.
///
/// Intrinsic CellWidth also permits zero, which is not a valid user override.
/// Keeping the choices separate prevents a supplied override from hiding a base.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WidthOverride {
    /// Display the character in one terminal cell.
    Single,
    /// Display the character in two terminal cells.
    Double,
}

impl From<WidthOverride> for usize {
    /// Returns the positive cell count selected by a user override.
    fn from(width: WidthOverride) -> Self {
        match width {
            WidthOverride::Single => 1,
            WidthOverride::Double => 2,
        }
    }
}

/// Editor options that affect an individual non-ASCII character's display width.
///
/// These are copied values; reading native settings belongs to the FFI boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WidthOptions {
    /// Treat East Asian Ambiguous characters as double-width.
    pub double_ambiguous: bool,
    /// Promote eligible emoji above U+1EFFF to double-width.
    pub emoji: bool,
}

/// Applies Neovim's utf_char2cells() policy to a decoded character value.
///
/// ASCII always occupies one cell here; callers handle ASCII escapes separately.
/// C1 controls occupy four cells, and other excluded BMP values occupy six.
/// Printability takes precedence over an override. Otherwise, a supplied user
/// width precedes intrinsic width, ambiguous-width settings, and emoji promotion.
/// Zero intrinsic width still occupies at least one cell as a standalone base.
/// Legacy values beyond Unicode retain the one-cell fallback or a user override.
pub fn character_cells(
    value: u32,
    options: WidthOptions,
    override_width: Option<WidthOverride>,
) -> usize {
    character_cells_with_printability(value, options, override_width, || {
        crate::printability::scalar(value)
    })
}

/// Applies the same width policy using the caller's printability backend.
///
/// The check must report printability for value. It runs at most once and only
/// after the ASCII and C1 shortcuts, allowing native callers to retain the
/// accelerated dispatcher while the standalone API uses the scalar backend.
pub fn character_cells_with_printability(
    value: u32,
    options: WidthOptions,
    override_width: Option<WidthOverride>,
    printable: impl FnOnce() -> bool,
) -> usize {
    if value < 0x80 {
        return 1;
    }
    if value < 0xa0 {
        return 4;
    }
    if !printable() {
        return 6;
    }
    if let Some(width) = override_width {
        return width.into();
    }
    let Some(character) = char::from_u32(value) else {
        return 1;
    };
    let properties = WidthProperties::from(character);
    if properties.width == CellWidth::Double || (options.double_ambiguous && properties.ambiguous) {
        return 2;
    }
    if options.emoji
        && value >= 0x1f000
        && !properties.ambiguous
        && matches!(
            Properties::from(character).boundary,
            BoundaryClass::ExtendedPictographic | BoundaryClass::RegionalIndicator
        )
    {
        return 2;
    }
    1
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

/// Checks intrinsic properties, editor policy, compatibility defaults, and byte handling.
#[cfg(test)]
mod tests {
    use super::CellWidth::*;
    use super::WidthOptions;
    use super::WidthOverride;
    use super::WidthProperties;
    use super::character_cells;
    use super::character_cells_with_printability;
    use super::has_ambiguous_width;
    use super::has_ambiguous_width_iter;

    /// Option combinations in single/noemoji, single/emoji, double/noemoji, double/emoji order.
    const OPTIONS: [WidthOptions; 4] = [
        WidthOptions {
            double_ambiguous: false,
            emoji: false,
        },
        WidthOptions {
            double_ambiguous: false,
            emoji: true,
        },
        WidthOptions {
            double_ambiguous: true,
            emoji: false,
        },
        WidthOptions {
            double_ambiguous: true,
            emoji: true,
        },
    ];

    /// Backend dispatch is skipped for native shortcuts and precedes user overrides.
    #[test]
    fn custom_printability_preserves_shortcuts_and_precedence() {
        let options = WidthOptions {
            double_ambiguous: false,
            emoji: false,
        };
        for (value, expected) in [(0, 1), (0x7f, 1), (0x80, 4), (0x9f, 4)] {
            assert_eq!(
                character_cells_with_printability(
                    value,
                    options,
                    Some(WidthOverride::Double),
                    || panic!("printability queried before the shortcut for {value:#x}"),
                ),
                expected,
            );
        }
        let calls = std::cell::Cell::new(0);
        assert_eq!(
            character_cells_with_printability(0x200d, options, Some(WidthOverride::Double), || {
                calls.set(calls.get() + 1);
                false
            }),
            6,
        );
        assert_eq!(calls.get(), 1);
        assert_eq!(
            character_cells_with_printability(0x754c, options, Some(WidthOverride::Single), || {
                true
            }),
            1,
        );
    }

    /// ASCII and unprintable values keep their caller-specific or escape widths.
    #[test]
    fn character_width_shortcuts_precede_overrides() {
        for options in OPTIONS {
            for value in 0..0x80 {
                assert_eq!(
                    character_cells(value, options, Some(WidthOverride::Double)),
                    1,
                    "ASCII {value:#x}, {options:?}",
                );
            }
            for value in 0x80..0xa0 {
                assert_eq!(
                    character_cells(value, options, Some(WidthOverride::Single)),
                    4,
                    "C1 control {value:#x}, {options:?}",
                );
            }
            for value in [
                0x070f, 0x180b, 0x200b, 0x200d, 0x202a, 0x2060, 0xd800, 0xdfff, 0xfeff, 0xfff9,
                0xfffe, 0xffff,
            ] {
                assert_eq!(
                    character_cells(value, options, Some(WidthOverride::Double)),
                    6,
                    "excluded BMP value {value:#x}, {options:?}",
                );
            }
        }
    }

    /// Ambiguity, emoji eligibility, and standalone combining marks retain native results.
    #[test]
    fn character_width_respects_option_combinations() {
        for (character, expected) in [
            ('\u{a0}', [1, 1, 1, 1]),
            ('é', [1, 1, 2, 2]),
            ('¡', [1, 1, 2, 2]),
            ('\u{ad}', [1, 1, 2, 2]),
            ('\u{301}', [1, 1, 2, 2]),
            ('\u{903}', [1, 1, 1, 1]),
            ('©', [1, 1, 1, 1]),
            ('❤', [1, 1, 1, 1]),
            ('🇦', [1, 2, 1, 2]),
            ('🌡', [1, 2, 1, 2]),
            ('🅰', [1, 1, 2, 2]),
            ('界', [2, 2, 2, 2]),
            ('🌾', [2, 2, 2, 2]),
            ('\u{378}', [1, 1, 1, 1]),
            ('\u{1f02c}', [1, 1, 1, 1]),
        ] {
            for (options, expected) in OPTIONS.into_iter().zip(expected) {
                assert_eq!(
                    character_cells(u32::from(character), options, None),
                    expected,
                    "{character:?}, {options:?}",
                );
            }
        }
    }

    /// User widths precede Unicode width, ambiguous settings, and emoji promotion.
    #[test]
    fn character_width_overrides_precede_unicode_policy() {
        for character in ['\u{a0}', '¡', '\u{ad}', '\u{301}', '🇦', '🌡', '界', '🌾'] {
            for options in OPTIONS {
                for (width, expected) in [(WidthOverride::Single, 1), (WidthOverride::Double, 2)] {
                    assert_eq!(
                        character_cells(u32::from(character), options, Some(width)),
                        expected,
                        "{character:?}, {options:?}, {width:?}",
                    );
                }
            }
        }
    }

    /// Positive legacy values stay printable and can still match user width overrides.
    #[test]
    fn character_width_preserves_legacy_values() {
        for value in [0x110000, 0x1fffff, 0x200000, 0x7fffffff, u32::MAX] {
            for options in OPTIONS {
                assert_eq!(character_cells(value, options, None), 1);
                assert_eq!(
                    character_cells(value, options, Some(WidthOverride::Single)),
                    1,
                );
                assert_eq!(
                    character_cells(value, options, Some(WidthOverride::Double)),
                    2,
                );
            }
        }
    }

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
