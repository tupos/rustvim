//! Neovim's character display widths and user overrides.

#![forbid(unsafe_code)]

use std::ops::RangeInclusive;

use rustvim_unicode::decoding::decode;
use rustvim_unicode::decoding::sequence_len;
use rustvim_unicode::graphemes::BoundaryClass;
use rustvim_unicode::graphemes::Properties;
use rustvim_unicode::width::CellWidth;
use rustvim_unicode::width::WidthProperties;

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
pub(super) struct WidthOptions {
    /// Treat East Asian Ambiguous characters as double-width.
    pub(super) double_ambiguous: bool,
    /// Promote eligible emoji above U+1EFFF to double-width.
    pub(super) emoji: bool,
}

/// Applies Neovim's utf_char2cells() policy to a decoded character value.
///
/// ASCII always occupies one cell here; callers handle ASCII escapes separately.
/// C1 controls occupy four cells, and other excluded BMP values occupy six.
/// Printability takes precedence over an override. Otherwise, a supplied user
/// width precedes intrinsic width, ambiguous-width settings, and emoji promotion.
/// Zero intrinsic width still occupies at least one cell as a standalone base.
/// Legacy values beyond Unicode retain the one-cell fallback or a user override.
/// The printability check runs at most once, after the ASCII and C1 shortcuts.
pub(super) fn character_cells_with_printability(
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

/// Shares the ambiguity rules with the C adapter while requesting only needed bytes.
///
/// Lazy input preserves native early exits without scanning a whole C string.
/// One native codepoint occupies at most six bytes; failed decoding retains one
/// byte as its base, so prefetched bytes remain available for the selector check.
pub(super) fn has_ambiguous_width_iter(input: impl Iterator<Item = u8>) -> bool {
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

/// Checks whether a codepoint after the glyph's base takes up a cell on its own.
pub(super) fn has_spacing_tail(glyph: &[u8]) -> bool {
    if glyph.first().is_none_or(|&byte| byte == 0) {
        return false;
    }
    let base_len = decode(glyph).map_or(1, |base| base.len);
    let mut tail = &glyph[base_len..];
    while let Some((&first, rest)) = tail.split_first() {
        if first == 0 {
            break;
        }
        let Ok(codepoint) = decode(tail) else {
            tail = rest;
            continue;
        };
        // Legacy values above Unicode retain the native one-cell fallback.
        let spacing = char::from_u32(codepoint.value)
            .map_or(codepoint.value > u32::from(char::MAX), |character| {
                WidthProperties::from(character).width != CellWidth::Zero
            });
        if spacing {
            return true;
        }
        tail = &tail[codepoint.len..];
    }
    false
}

/// Invalid range endpoints or overlapping user width overrides.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum WidthOverridesError {
    /// Overrides cannot change the width of ASCII values.
    #[error("cell width range starts below U+0080: {start:#x}")]
    Ascii {
        /// Rejected inclusive lower endpoint.
        start: u64,
    },
    /// An inclusive range must contain at least one value.
    #[error("empty cell width range: {start:#x}..={end:#x}")]
    Empty {
        /// Rejected inclusive lower endpoint.
        start: u64,
        /// Rejected inclusive upper endpoint.
        end: u64,
    },
    /// Sorted ranges must not share any value, including an endpoint.
    #[error("cell width ranges overlap at range starting {start:#x}")]
    Overlap {
        /// Start of the later range in sorted order.
        start: u64,
    },
}

/// An invalid numeric prefix in a setcellwidths() list item.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub(crate) enum WidthRangeInputError {
    /// The numeric prefix has fewer or more than three fields.
    #[error("cell width range requires three numbers")]
    NumberCount,
    /// The start is negative or an ASCII value.
    #[error("cell width range starts below 0x80")]
    AsciiStart,
    /// The upper endpoint precedes the lower endpoint.
    #[error("cell width range ends before its start")]
    ReversedRange,
    /// The supplied width is outside the valid choices.
    #[error("cell width override requires one or two cells")]
    InvalidWidth,
}

/// One inclusive non-ASCII range with a one- or two-cell user width.
///
/// Endpoints are integer values rather than char: setcellwidths() accepts legacy
/// values and ranges beyond Unicode, which getcellwidths() must retain unchanged.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WidthRange {
    /// Inclusive endpoints, validated by the constructor.
    range: RangeInclusive<u64>,
    /// Positive width selected for every value in the range.
    width: WidthOverride,
}

impl WidthRange {
    /// Validates inclusive endpoints without restricting them to Unicode scalars.
    pub fn new(
        range: RangeInclusive<u64>,
        width: WidthOverride,
    ) -> Result<Self, WidthOverridesError> {
        let start = *range.start();
        let end = *range.end();
        if start < 0x80 {
            return Err(WidthOverridesError::Ascii { start });
        }
        if range.is_empty() {
            return Err(WidthOverridesError::Empty { start, end });
        }
        Ok(Self { range, width })
    }

    /// Validates the leading numbers of one Vimscript list item.
    ///
    /// # Errors
    /// Reports the first field error in list order before checking for extra
    /// numbers, preserving the native validation order.
    pub(crate) fn from_numbers(numbers: &[i64]) -> Result<Self, WidthRangeInputError> {
        use WidthRangeInputError::*;

        let &first = numbers.first().ok_or(NumberCount)?;
        let first = u64::try_from(first)
            .ok()
            .filter(|&value| value >= 0x80)
            .ok_or(AsciiStart)?;
        let &last = numbers.get(1).ok_or(NumberCount)?;
        let last = u64::try_from(last)
            .ok()
            .filter(|&value| value >= first)
            .ok_or(ReversedRange)?;
        let width = match numbers.get(2).ok_or(NumberCount)? {
            1 => WidthOverride::Single,
            2 => WidthOverride::Double,
            _ => return Err(InvalidWidth),
        };
        if numbers.len() != 3 {
            return Err(NumberCount);
        }
        Ok(Self {
            range: first..=last,
            width,
        })
    }

    /// Borrows the original inclusive endpoints without narrowing their values.
    pub fn range(&self) -> &RangeInclusive<u64> {
        &self.range
    }

    /// Returns the width selected for this range.
    pub const fn width(&self) -> WidthOverride {
        self.width
    }
}

/// Sorted, nonoverlapping user width overrides with owned Rust storage.
///
/// Construction validates the complete replacement before callers can install
/// it. An empty default value represents setcellwidths([]). This type does not
/// access editor settings or manage publication and rollback of a replacement.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct WidthOverrides {
    /// Validated ranges in ascending endpoint order.
    ranges: Vec<WidthRange>,
}

impl TryFrom<Vec<WidthRange>> for WidthOverrides {
    type Error = WidthOverridesError;

    /// Sorts a complete replacement and rejects the first overlapping range.
    fn try_from(mut ranges: Vec<WidthRange>) -> Result<Self, Self::Error> {
        ranges.sort_unstable_by_key(|entry| *entry.range.start());
        for pair in ranges.windows(2) {
            if pair[1].range.start() <= pair[0].range.end() {
                return Err(WidthOverridesError::Overlap {
                    start: *pair[1].range.start(),
                });
            }
        }
        Ok(Self { ranges })
    }
}

impl WidthOverrides {
    /// Borrows the sorted ranges for getcellwidths() and native conversion.
    pub fn ranges(&self) -> &[WidthRange] {
        &self.ranges
    }

    /// Finds a decoded value's override with the native early exit and binary search.
    ///
    /// Missing values return None so the caller can apply the Unicode width policy.
    pub fn lookup(&self, value: u32) -> Option<WidthOverride> {
        let value = u64::from(value);
        if self
            .ranges
            .first()
            .is_none_or(|entry| value < *entry.range.start())
        {
            return None;
        }
        let index = self
            .ranges
            .partition_point(|entry| *entry.range.end() < value);
        self.ranges
            .get(index)
            .filter(|entry| *entry.range.start() <= value)
            .map(|entry| entry.width)
    }
}

/// Checks display width decisions, range validation, and lookup coverage.
#[cfg(test)]
mod tests {
    use super::super::printability;
    use super::WidthOptions;
    use super::WidthOverride;
    use super::WidthOverride::*;
    use super::WidthOverrides;
    use super::WidthOverridesError;
    use super::WidthRange;
    use super::WidthRangeInputError;
    use super::character_cells_with_printability;
    use super::has_ambiguous_width_iter;
    use super::has_spacing_tail;

    /// Applies the editor width policy with scalar printability.
    fn character_cells(
        value: u32,
        options: WidthOptions,
        override_width: Option<WidthOverride>,
    ) -> usize {
        character_cells_with_printability(value, options, override_width, || {
            printability::scalar(value)
        })
    }

    /// Checks ambiguity from a counted input in tests.
    fn has_ambiguous_width(input: &[u8]) -> bool {
        has_ambiguous_width_iter(input.iter().copied())
    }

    /// Only spacing codepoints after the base can trigger cursor repositioning.
    #[test]
    fn spacing_tail_uses_intrinsic_width() {
        for (glyph, expected) in [
            (b"".as_slice(), false),
            ("µ".as_bytes(), false),
            ("µ\u{333}".as_bytes(), false),
            ("क्ष".as_bytes(), true),
            ("क्‍ष".as_bytes(), true),
            (b"a\0b", false),
            (b"a\xff", false),
            (b"a\xffb", true),
            (b"a\xed\xa0\x80", false),
            (b"a\xf4\x90\x80\x80", true),
        ] {
            assert_eq!(has_spacing_tail(glyph), expected, "{glyph:x?}");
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

    /// Constructs a valid fixture while retaining constructor checks.
    fn range(bounds: std::ops::RangeInclusive<u64>, width: super::WidthOverride) -> WidthRange {
        WidthRange::new(bounds, width).unwrap()
    }

    /// ASCII is rejected before checking the order of the endpoints.
    #[test]
    fn range_validation_preserves_native_precedence() {
        for start in [0, 0x20, 0x7f] {
            assert_eq!(
                WidthRange::new(start..=0, Double),
                Err(WidthOverridesError::Ascii { start }),
            );
        }
        assert_eq!(
            WidthRange::new(std::ops::RangeInclusive::new(0x81, 0x80), Single),
            Err(WidthOverridesError::Empty {
                start: 0x81,
                end: 0x80,
            }),
        );
        let entry = range(0x80..=0x80, Single);
        assert_eq!(entry.range(), &(0x80..=0x80));
        assert_eq!(entry.width(), Single);
    }

    /// A field error takes precedence over missing or extra numbers.
    #[test]
    fn range_input_preserves_field_error_order() {
        use WidthRangeInputError::*;

        let cases: &[(&[i64], WidthRangeInputError)] = &[
            (&[], NumberCount),
            (&[-1], AsciiStart),
            (&[0x33], AsciiStart),
            (&[0x81, 0x80], ReversedRange),
            (&[0x80, 0x80], NumberCount),
            (&[0x80, 0x80, 3, 4], InvalidWidth),
            (&[0x80, 0x80, 2, 4], NumberCount),
        ];
        for (numbers, expected) in cases {
            assert_eq!(
                WidthRange::from_numbers(numbers).as_ref().unwrap_err(),
                expected
            );
        }
        assert_eq!(
            WidthRange::from_numbers(&[0x80, i64::MAX, 2]),
            Ok(range(0x80..=0x7fff_ffff_ffff_ffff, Double)),
        );
    }

    /// An empty replacement has no overrides for ASCII, Unicode, or legacy values.
    #[test]
    fn empty_table_has_no_matching_values() {
        for table in [
            WidthOverrides::default(),
            WidthOverrides::try_from(Vec::new()).unwrap(),
        ] {
            assert!(table.ranges().is_empty());
            for value in [0, 0x7f, 0x80, 0x301, 0x10ffff, 0x110000, u32::MAX] {
                assert_eq!(table.lookup(value), None, "{value:#x}");
            }
        }
    }

    /// Unsorted input becomes the same sorted ranges returned by getcellwidths().
    #[test]
    fn construction_sorts_without_changing_range_widths() {
        let table = WidthOverrides::try_from(vec![
            range(0x1337..=0x1339, Double),
            range(9999..=10000, Single),
            range(0x1330..=0x1330, Double),
        ])
        .unwrap();
        assert_eq!(
            table.ranges(),
            [
                range(0x1330..=0x1330, Double),
                range(0x1337..=0x1339, Double),
                range(9999..=10000, Single),
            ],
        );
    }

    /// Lookup includes both endpoints and leaves gaps and neighboring values unmatched.
    #[test]
    fn lookup_preserves_inclusive_endpoints_and_gaps() {
        let table = WidthOverrides::try_from(vec![
            range(0x1330..=0x1330, Double),
            range(0x1337..=0x1339, Double),
            range(9999..=10000, Single),
        ])
        .unwrap();
        for (value, expected) in [
            (0x7f, None),
            (0x132f, None),
            (0x1330, Some(Double)),
            (0x1331, None),
            (0x1336, None),
            (0x1337, Some(Double)),
            (0x1338, Some(Double)),
            (0x1339, Some(Double)),
            (0x133a, None),
            (9998, None),
            (9999, Some(Single)),
            (10000, Some(Single)),
            (10001, None),
        ] {
            assert_eq!(table.lookup(value), expected, "{value:#x}");
        }
    }

    /// Adjacent intervals are valid, but a shared endpoint, nesting, or duplication is not.
    #[test]
    fn construction_rejects_inclusive_overlaps() {
        let adjacent =
            WidthOverrides::try_from(vec![range(0x80..=0x81, Single), range(0x82..=0x83, Double)])
                .unwrap();
        assert_eq!(adjacent.lookup(0x81), Some(Single));
        assert_eq!(adjacent.lookup(0x82), Some(Double));

        for (first, second, start) in [
            (0x111..=0x122, 0x115..=0x116, 0x115),
            (0x122..=0x123, 0x111..=0x122, 0x122),
            (0x111..=0x122, 0x111..=0x122, 0x111),
        ] {
            assert_eq!(
                WidthOverrides::try_from(vec![range(first, Single), range(second, Double)]),
                Err(WidthOverridesError::Overlap { start }),
            );
        }
    }

    /// Stored endpoints remain intact even when they exceed every decoded character value.
    #[test]
    fn legacy_and_large_endpoints_are_not_clamped_to_unicode() {
        let last = i64::MAX as u64;
        let table = WidthOverrides::try_from(vec![
            range(0xd800..=0xdfff, Single),
            range(0x110000..=0x7fffffff, Double),
            range(0x1_0000_0000..=last, Single),
        ])
        .unwrap();
        assert_eq!(table.lookup(0xd800), Some(Single));
        assert_eq!(table.lookup(0x10ffff), None);
        assert_eq!(table.lookup(0x110000), Some(Double));
        assert_eq!(table.lookup(0x7fffffff), Some(Double));
        assert_eq!(table.lookup(u32::MAX), None);
        assert_eq!(table.ranges()[2].range(), &(0x1_0000_0000..=last));
    }

    /// Binary search agrees with a linear membership oracle across many ranges and gaps.
    #[test]
    fn lookup_matches_linear_membership() {
        let table = WidthOverrides::try_from(
            (0..128)
                .rev()
                .map(|index| {
                    let start = 0x80 + index * 0x101;
                    let width = if index % 2 == 0 { Single } else { Double };
                    range(start..=start + index % 17, width)
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
        for value in 0..=0xffff {
            let expected = table
                .ranges()
                .iter()
                .find(|entry| entry.range().contains(&u64::from(value)))
                .map(WidthRange::width);
            assert_eq!(table.lookup(value), expected, "{value:#x}");
        }
    }
}
