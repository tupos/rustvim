//! Safe bounded cluster metadata under Neovim's display rules.

#![forbid(unsafe_code)]

use std::ptr;

use rustvim_unicode::decoding::DecodeError;
use rustvim_unicode::decoding::DecodedCodepoint;
use rustvim_unicode::decoding::decode;
use rustvim_unicode::graphemes::BoundaryClass;
use rustvim_unicode::graphemes::Properties;
use rustvim_unicode::graphemes::grapheme_character;
use rustvim_unicode::graphemes::is_boundary;

/// Editor settings needed to measure one display cluster.
///
/// Character widths and Unicode properties are supplied separately so this
/// implementation does not access editor globals or own a second Unicode table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DisplayOptions {
    /// Join adjacent Arabic lam and alef when shaping is active without bidi.
    pub arabic_ligatures: bool,
    /// Allow an emoji variation selector to promote a single-cell base.
    pub emoji: bool,
    /// Stored glyph bytes, excluding its NUL terminator but including any space.
    ///
    /// This only gates spacing-mark width promotion. It never truncates input.
    pub glyph_capacity: usize,
}

/// Width and character facts supplied by the editor's current display policy.
///
/// The provider must use the same Unicode version as the grapheme scanner.
/// The editor supplies widths that account for its overrides and printable
/// settings. Boundary classes come from the shared Unicode tables.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CodepointProperties {
    /// Positive display width of this value, including any escape representation.
    pub cells: usize,
    /// Whether this value is extended pictographic or a regional indicator.
    pub emoji_like: bool,
    /// Whether this value has the Grapheme_Cluster_Break property SpacingMark.
    pub spacing_mark: bool,
}

impl CodepointProperties {
    /// Combines the caller's display width with the shared Unicode properties.
    ///
    /// Surrogates and legacy values beyond Unicode have neither display flag.
    /// The supplied width is preserved, including control-character escapes
    /// and user overrides.
    pub fn new(value: u32, cells: usize) -> Self {
        let boundary = char::from_u32(value).map(|character| Properties::from(character).boundary);
        Self {
            cells,
            emoji_like: matches!(
                boundary,
                Some(BoundaryClass::ExtendedPictographic | BoundaryClass::RegionalIndicator)
            ),
            spacing_mark: boundary == Some(BoundaryClass::SpacingMark),
        }
    }
}

/// Metadata for the first bounded display cluster.
///
/// An invalid first sequence remains a one-byte base with a four-cell escape
/// width. Its error is retained rather than encoded as a negative codepoint.
/// Valid combining marks may still follow it, as in Neovim's native decoder.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClusterInfo {
    /// First decoded value and source width, or the original decoding error.
    pub first: Result<DecodedCodepoint, DecodeError>,
    /// Total source bytes consumed, including all accepted combining characters.
    pub len: usize,
    /// Display cells occupied under the supplied policy and options.
    pub cells: usize,
    /// Whether a space must precede this cluster when it is stored for display.
    pub first_compose: bool,
}

/// Measures the first display cluster without reading beyond the input slice.
///
/// Empty input and a leading NUL return None. Malformed following sequences
/// end the cluster and remain unconsumed. This intentionally differs from the
/// legacy length API, which can use malformed trailing bytes as codepoint values.
///
/// The property provider returns display facts for a decoded value. It must
/// honor the same editor settings as options, including the emoji setting.
/// The scanner allocates no buffers and accesses no editor globals directly.
pub fn first_cluster(
    input: &[u8],
    options: DisplayOptions,
    properties: impl Fn(u32) -> CodepointProperties,
) -> Option<ClusterInfo> {
    if input.first().is_none_or(|&byte| byte == 0) {
        return None;
    }

    cluster_info(input, options, properties)
}

/// Measures one counted cluster, treating a leading NUL as an ordinary codepoint.
///
/// Empty input returns None. A NUL consumes one byte, takes its width from the
/// supplied display policy, and does not join following combining marks.
/// This is the counted-input counterpart to first_cluster(), which stops at NUL.
/// The same malformed-input and width rules apply to both entry points.
pub fn cluster_info(
    input: &[u8],
    options: DisplayOptions,
    properties: impl Fn(u32) -> CodepointProperties,
) -> Option<ClusterInfo> {
    let mut scanner = ClusterScanner::new(input, options, &properties)?;
    while scanner.extend(input, &properties) {}
    Some(scanner.info())
}

/// Measures every byte in a counted string, including embedded NULs.
///
/// Each cluster keeps its supplied display width. Malformed bases occupy
/// four cells, and ASCII controls use their escape widths.
pub fn string_cells(
    mut input: &[u8],
    options: DisplayOptions,
    properties: impl Fn(u32) -> CodepointProperties,
) -> usize {
    let mut cells = 0;
    while let Some(cluster) = cluster_info(input, options, &properties) {
        cells += cluster.cells;
        input = &input[cluster.len..];
    }
    cells
}

/// Measures a string up to its first raw NUL byte, including escape widths.
pub fn string_cells_until_nul(
    mut input: &[u8],
    options: DisplayOptions,
    properties: impl Fn(u32) -> CodepointProperties,
) -> usize {
    let mut cells = 0;
    while let Some(cluster) = first_cluster(input, options, &properties) {
        cells += cluster.cells;
        input = &input[cluster.len..];
    }
    cells
}

/// Resumes cluster measurement as the caller exposes more of one immutable source.
///
/// Borrowing the accepted prefix preserves Unicode context without copying or
/// allocating a buffer. The caller can expose one candidate at a time, allowing
/// C adapters to establish readable bytes before passing slices to safe Rust.
#[derive(Debug)]
pub struct ClusterScanner<'a> {
    /// Accepted source bytes, retained for contextual Unicode boundary rules.
    prefix: &'a [u8],
    /// Decoding and display metadata for the accepted prefix.
    info: ClusterInfo,
    /// Last accepted value, including the replacement value for an invalid base.
    previous: u32,
    /// Accepted length after canonical encoding for the Unicode cursor.
    utf8_len: usize,
    /// Settings captured for the complete scan.
    options: DisplayOptions,
    /// Whether the first joined codepoint may promote an emoji base.
    check_emoji: bool,
}

impl<'a> ClusterScanner<'a> {
    /// Starts a counted cluster, returning None for empty input.
    ///
    /// The first sequence is decoded once. An invalid or incomplete first
    /// sequence becomes a one-byte error base and is not retried. A leading
    /// NUL is an ordinary codepoint, as it is for cluster_info().
    pub fn new(
        input: &'a [u8],
        options: DisplayOptions,
        properties: impl Fn(u32) -> CodepointProperties,
    ) -> Option<Self> {
        if input.is_empty() {
            return None;
        }
        let first = decode(input);
        let base = first.unwrap_or(DecodedCodepoint {
            value: 0xfffd,
            len: 1,
        });
        let mut cells = 4;
        let mut first_compose = false;
        let mut check_emoji = false;
        if first.is_ok() {
            let display = properties(base.value);
            cells = display.cells;
            first_compose = base.value >= 0x80
                && !is_boundary(
                    b" ",
                    1,
                    grapheme_character(base.value),
                    |_| 0xfffd,
                    grapheme_character,
                );
            check_emoji = cells == 1 && options.emoji && display.emoji_like;
        }
        Some(Self {
            prefix: &input[..base.len],
            info: ClusterInfo {
                first,
                len: base.len,
                cells,
                first_compose,
            },
            previous: base.value,
            utf8_len: grapheme_character(base.value).len_utf8(),
            options,
            check_emoji,
        })
    }

    /// Includes the next complete candidate when it belongs to this cluster.
    ///
    /// Supply an enlarged view of the same immutable source and the same
    /// property policy. Missing, incomplete, unrelated, or nonjoining candidates
    /// return false without changing the accepted prefix.
    pub fn extend(
        &mut self,
        input: &'a [u8],
        properties: impl Fn(u32) -> CodepointProperties,
    ) -> bool {
        if !ptr::eq(self.prefix.as_ptr(), input.as_ptr()) {
            return false;
        }
        let Some(&byte) = input.get(self.info.len) else {
            return false;
        };
        if byte < 0x80 {
            return false;
        }
        let Ok(next) = decode(&input[self.info.len..]) else {
            return false;
        };
        let character = grapheme_character(next.value);
        let arabic_pair = self.options.arabic_ligatures
            && self.previous == 0x0644
            && matches!(next.value, 0x0622 | 0x0623 | 0x0625 | 0x0627);
        if is_boundary(
            self.prefix,
            self.utf8_len,
            character,
            |_| 0xfffd,
            grapheme_character,
        ) && !arabic_pair
        {
            return false;
        }

        self.info.len += next.len;
        self.utf8_len += character.len_utf8();
        if self.check_emoji {
            if next.value == 0xfe0f {
                self.info.cells = 2;
            }
            self.check_emoji = false;
        }
        if self.info.cells == 1
            && self.info.first.is_ok_and(|first| first.len != 1)
            && self.info.len
                < self
                    .options
                    .glyph_capacity
                    .saturating_sub(usize::from(self.info.first_compose))
            && ((next.value & !1) == 0xff9e || properties(next.value).spacing_mark)
        {
            self.info.cells = 2;
        }
        self.previous = next.value;
        self.prefix = &input[..self.info.len];
        true
    }

    /// Returns owned metadata for the currently accepted cluster.
    pub fn info(&self) -> ClusterInfo {
        self.info
    }
}

/// Checks native display fixtures independently of editor globals and FFI.
#[cfg(test)]
mod tests {
    use rustvim_unicode::decoding::DecodeError;
    use rustvim_unicode::decoding::DecodedCodepoint;

    use super::ClusterScanner;
    use super::CodepointProperties;
    use super::DisplayOptions;
    use super::cluster_info;
    use super::first_cluster;
    use super::string_cells;
    use super::string_cells_until_nul;

    /// Native screen glyph storage includes one final NUL byte.
    const GLYPH_STORAGE_SIZE: usize = 32;

    /// Native default settings with Arabic shaping and emoji width enabled.
    const OPTIONS: DisplayOptions = DisplayOptions {
        arabic_ligatures: true,
        emoji: true,
        glyph_capacity: GLYPH_STORAGE_SIZE - 1,
    };

    /// Supplies only the character facts used by these native compatibility fixtures.
    ///
    /// This is fixture data, not a replacement Unicode property implementation.
    fn properties(value: u32) -> CodepointProperties {
        CodepointProperties {
            cells: match value {
                0..=0x1f | 0x7f => 2,
                0x80..=0x9f => 4,
                0x4e00..=0x9fff | 0x1f1e6..=0x1f1ff | 0x1f600 => 2,
                _ => 1,
            },
            emoji_like: matches!(value, 0x2764 | 0x1f1e6..=0x1f1ff | 0x1f600),
            spacing_mark: matches!(value, 0x903 | 0x93e | 0xe33),
        }
    }

    /// Unicode flags are independent of the supplied width and reject non-scalars.
    #[test]
    fn display_properties_preserve_widths_and_unicode_flags() {
        for (value, emoji_like, spacing_mark) in [
            (0x61, false, false),
            (0x301, false, false),
            (0x2764, true, false),
            (0x1f1e6, true, false),
            (0xe33, false, true),
            (0x93e, false, true),
            (0xff9e, false, false),
            (0xd800, false, false),
            (0x10ffff, false, false),
            (0x110000, false, false),
            (u32::MAX, false, false),
        ] {
            for cells in [1, 2, 4, 6] {
                assert_eq!(
                    CodepointProperties::new(value, cells),
                    CodepointProperties {
                        cells,
                        emoji_like,
                        spacing_mark,
                    },
                    "value {value:#x}, width {cells}",
                );
            }
        }
    }

    /// Empty input and a leading NUL must not query display properties.
    #[test]
    fn empty_input_and_nul_have_no_cluster() {
        for input in [b"".as_slice(), b"\0later"] {
            assert_eq!(
                first_cluster(input, OPTIONS, |_| panic!("no character is present")),
                None
            );
        }
    }

    /// Counted strings consume NUL while renderer strings stop before it.
    #[test]
    fn counted_nuls_have_a_byte_length_and_display_width() {
        assert_eq!(cluster_info(b"", OPTIONS, properties), None);
        for input in [b"\0a".as_slice(), b"\0\xcc\x81"] {
            let cluster = cluster_info(input, OPTIONS, properties).unwrap();
            assert_eq!(cluster.first, Ok(DecodedCodepoint { value: 0, len: 1 }));
            assert_eq!(
                (cluster.len, cluster.cells, cluster.first_compose),
                (1, 2, false)
            );
            assert_eq!(first_cluster(input, OPTIONS, properties), None);
        }
    }

    /// Counted NUL escape widths follow the same supplied policy as other values.
    #[test]
    fn counted_nul_width_is_supplied_by_the_caller() {
        let cluster = cluster_info(b"\0", OPTIONS, |value| {
            assert_eq!(value, 0);
            CodepointProperties {
                cells: 4,
                emoji_like: false,
                spacing_mark: false,
            }
        })
        .unwrap();
        assert_eq!((cluster.len, cluster.cells), (1, 4));
    }

    /// Counted and terminated widths differ in how they handle a raw NUL.
    #[test]
    fn string_widths_preserve_control_and_error_conventions() {
        for (input, counted, terminated) in [
            (b"".as_slice(), 0, 0),
            (b"a\0b", 4, 1),
            (b"\0\0", 4, 0),
            (b"\t", 2, 2),
            (b"\r\n", 4, 4),
            (b"\xff", 4, 4),
            (b"\xe2\x82", 8, 8),
            (b"e\xcc", 5, 5),
            (b"\xff\xcc\x81x", 5, 5),
            (b"\xc0\x80x", 3, 3),
            (b"\xc0\x89", 2, 2),
        ] {
            assert_eq!(
                string_cells(input, OPTIONS, properties),
                counted,
                "{input:x?}"
            );
            assert_eq!(
                string_cells_until_nul(input, OPTIONS, properties),
                terminated,
                "{input:x?}"
            );
        }
    }

    /// Summation preserves combining, emoji, Indic, and Arabic cluster context.
    #[test]
    fn string_widths_measure_complete_clusters() {
        for (text, cells) in [
            ("e\u{301}漢", 3),
            ("❤\u{fe0f}x", 3),
            ("😀\u{200d}😀x", 3),
            ("🇦🇽🇦", 4),
            ("काx", 3),
            ("ｶﾞx", 3),
            ("سلام", 3),
        ] {
            assert_eq!(string_cells(text.as_bytes(), OPTIONS, properties), cells);
            assert_eq!(
                string_cells_until_nul(text.as_bytes(), OPTIONS, properties),
                cells
            );
        }
        let options = DisplayOptions {
            arabic_ligatures: false,
            ..OPTIONS
        };
        assert_eq!(string_cells("سلام".as_bytes(), options, properties), 4);
    }

    /// Whole-string measurement honors the caller's codepoint-width policy.
    #[test]
    fn string_widths_use_supplied_widths() {
        for width in [1, 2, 4, 6] {
            let policy = |value| {
                let mut display = properties(value);
                if value == 0xe9 {
                    display.cells = width;
                }
                display
            };
            let input = "é\u{301}é".as_bytes();
            assert_eq!(string_cells(input, OPTIONS, policy), width * 2);
            assert_eq!(string_cells_until_nul(input, OPTIONS, policy), width * 2);
        }
    }

    /// Empty input and a terminated suffix never query absent character properties.
    #[test]
    fn string_widths_stop_before_absent_input() {
        assert_eq!(
            string_cells(b"", OPTIONS, |_| panic!("empty input has no properties")),
            0
        );
        assert_eq!(
            string_cells_until_nul(b"\0\xff", OPTIONS, |_| panic!("NUL ends the string")),
            0
        );
        assert_eq!(
            string_cells_until_nul(b"a\0\xff", OPTIONS, |value| {
                assert_eq!(value, u32::from(b'a'));
                properties(value)
            }),
            1
        );
    }

    /// Partial emoji candidates can be retried without losing the joining context.
    #[test]
    fn incremental_candidates_preserve_emoji_context() {
        let input = "😀\u{200d}😀x".as_bytes();
        let mut scanner = ClusterScanner::new(&input[..4], OPTIONS, properties).unwrap();
        let initial = scanner.info();
        assert!(!scanner.extend(&input[..5], properties));
        assert_eq!(scanner.info(), initial);
        assert!(scanner.extend(&input[..7], properties));
        assert!(scanner.extend(&input[..11], properties));
        assert!(!scanner.extend(input, properties));
        assert_eq!(
            scanner.info(),
            first_cluster(input, OPTIONS, properties).unwrap()
        );
    }

    /// Byte-by-byte views preserve shaping, variation-selector, and Indic rules.
    #[test]
    fn incremental_views_match_complete_slices() {
        for text in ["❤\u{fe0f}x", "क्‍षx", "\u{94d}\u{915}x", "لاَx", "ｶﾞx"] {
            let input = text.as_bytes();
            let first_len = text.chars().next().unwrap().len_utf8();
            let mut scanner =
                ClusterScanner::new(&input[..first_len], OPTIONS, properties).unwrap();
            for end in first_len..=input.len() {
                while scanner.extend(&input[..end], properties) {}
            }
            assert_eq!(
                scanner.info(),
                first_cluster(input, OPTIONS, properties).unwrap(),
                "{text:?}"
            );
        }
    }

    /// An unrelated buffer cannot replace the scanner's borrowed Unicode context.
    #[test]
    fn incremental_views_keep_the_original_source() {
        let input = "e\u{301}x".as_bytes();
        let other = input.to_vec();
        let mut scanner = ClusterScanner::new(&input[..1], OPTIONS, properties).unwrap();
        let initial = scanner.info();
        assert!(!scanner.extend(&other, properties));
        assert_eq!(scanner.info(), initial);
        assert!(scanner.extend(input, properties));
        assert_eq!(scanner.info().len, 3);
    }

    /// Matches bounded C results for combining marks, spacing marks, emoji, and Indic.
    #[test]
    fn metadata_matches_native_fixtures() {
        for (text, len, cells, first_compose) in [
            ("a", 1, 1, false),
            ("a\0\u{301}", 1, 1, false),
            ("\r\n", 1, 2, false),
            ("\t", 1, 2, false),
            ("\u{80}", 2, 4, false),
            ("e\u{301}x", 3, 1, false),
            ("\u{301}a", 2, 1, true),
            ("漢x", 3, 2, false),
            ("काx", 6, 2, false),
            ("ทำx", 6, 2, false),
            ("ำx", 3, 1, true),
            ("ｶﾞx", 6, 2, false),
            ("ﾊﾟx", 6, 2, false),
            ("❤\u{fe0f}x", 6, 2, false),
            ("🇦🇽🇦", 8, 2, false),
            ("\u{94d}\u{915}x", 6, 1, true),
            ("\u{94d}\u{93c}\u{915}x", 9, 1, true),
        ] {
            let cluster = first_cluster(text.as_bytes(), OPTIONS, properties).unwrap();
            let first = text.chars().next().unwrap();
            assert_eq!(
                cluster.first,
                Ok(DecodedCodepoint {
                    value: u32::from(first),
                    len: first.len_utf8(),
                }),
                "{text:?}"
            );
            assert_eq!(
                (cluster.len, cluster.cells, cluster.first_compose),
                (len, cells, first_compose),
                "{text:?}"
            );
        }
    }

    /// Preserves supplied ambiguous-width overrides and printable escape widths.
    #[test]
    fn supplied_widths_are_preserved() {
        for cells in [1, 2, 4, 6] {
            let cluster = first_cluster("é\u{301}".as_bytes(), OPTIONS, |value| {
                let mut display = properties(value);
                if value == 0xe9 {
                    display.cells = cells;
                }
                display
            })
            .unwrap();
            assert_eq!((cluster.len, cluster.cells), (4, cells));
        }
    }

    /// Unlike legacy length fallback, display scanning leaves malformed tails alone.
    #[test]
    fn malformed_tails_end_the_current_cluster() {
        for (input, expected) in [
            (b"\xd8\x80\xff".as_slice(), 2),
            (b"e\xcc\x81\xfd", 3),
            (b"e\xe2A", 1),
        ] {
            let cluster = first_cluster(input, OPTIONS, properties).unwrap();
            assert_eq!(cluster.len, expected);
            assert!(cluster.first.is_ok());
        }
    }

    /// Preserves the first decoding error while accepting valid following marks.
    #[test]
    fn malformed_first_byte_keeps_its_error_and_combining_marks() {
        for (input, error) in [
            (
                b"\xa9\xcc\x81".as_slice(),
                DecodeError::InvalidLeadingByte { byte: 0xa9 },
            ),
            (
                b"\xe2\xcc\x81",
                DecodeError::InvalidContinuationByte {
                    offset: 1,
                    byte: 0xcc,
                },
            ),
        ] {
            let cluster = first_cluster(input, OPTIONS, properties).unwrap();
            assert_eq!(cluster.first, Err(error));
            assert_eq!(
                (cluster.len, cluster.cells, cluster.first_compose),
                (3, 4, false)
            );
        }
    }

    /// An invalid copyright byte must not acquire extended-pictographic context.
    #[test]
    fn malformed_first_byte_has_other_grapheme_properties() {
        let input = b"\xa9\xe2\x80\x8d\xf0\x9f\x98\x80";
        let cluster = first_cluster(input, OPTIONS, properties).unwrap();
        assert_eq!(
            cluster.first,
            Err(DecodeError::InvalidLeadingByte { byte: 0xa9 })
        );
        assert_eq!((cluster.len, cluster.cells), (4, 4));
    }

    /// Every truncated slice stays bounded, including an incomplete first sequence.
    #[test]
    fn bounded_prefixes_do_not_consume_partial_sequences() {
        let input = "e\u{301}x".as_bytes();
        for (limit, expected) in [(1, 1), (2, 1), (3, 3), (4, 3)] {
            let cluster = first_cluster(&input[..limit], OPTIONS, properties).unwrap();
            assert_eq!(cluster.len, expected);
        }
        let input = "😀".as_bytes();
        for available in 1..input.len() {
            let cluster = first_cluster(&input[..available], OPTIONS, properties).unwrap();
            assert_eq!(
                cluster.first,
                Err(DecodeError::IncompleteSequence {
                    required: 4,
                    available,
                })
            );
            assert_eq!((cluster.len, cluster.cells), (1, 4));
        }
    }

    /// VS16 promotes only an emoji base and only as its first joined codepoint.
    #[test]
    fn emoji_width_uses_the_first_joined_codepoint_and_setting() {
        for (text, emoji, expected) in [
            ("❤\u{fe0f}", true, 2),
            ("❤\u{301}\u{fe0f}", true, 1),
            ("❤\u{fe0f}", false, 1),
            ("❤\u{fe0e}", true, 1),
            ("a\u{fe0f}", true, 1),
            ("😀\u{fe0f}", true, 2),
        ] {
            let options = DisplayOptions { emoji, ..OPTIONS };
            let cluster = first_cluster(text.as_bytes(), options, properties).unwrap();
            assert_eq!(cluster.len, text.len());
            assert_eq!(cluster.cells, expected, "{text:?}, emoji={emoji}");
        }
    }

    /// ASCII source bases stay single-width, while legacy multibyte bases may widen.
    #[test]
    fn spacing_mark_promotion_uses_the_original_base_width() {
        let ascii = first_cluster("a\u{93e}".as_bytes(), OPTIONS, properties).unwrap();
        assert_eq!((ascii.len, ascii.cells), (4, 1));
        let legacy = first_cluster(b"\xc1\xa1\xe0\xa4\xbe", OPTIONS, properties).unwrap();
        assert_eq!(
            legacy.first,
            Ok(DecodedCodepoint {
                value: u32::from(b'a'),
                len: 2,
            })
        );
        assert_eq!((legacy.len, legacy.cells), (5, 2));
    }

    /// Storage limits affect promotion but never truncate cluster consumption.
    #[test]
    fn spacing_marks_respect_glyph_storage_and_leading_space() {
        for (base, marks, expected) in [
            ("क", 12, 2),
            ("क", 13, 1),
            ("\u{93e}", 11, 2),
            ("\u{93e}", 12, 1),
        ] {
            let text = format!("{base}{}\u{93e}", "\u{301}".repeat(marks));
            let cluster = first_cluster(text.as_bytes(), OPTIONS, properties).unwrap();
            assert_eq!(cluster.len, text.len());
            assert_eq!(cluster.cells, expected, "{text:?}");
        }

        let options = DisplayOptions {
            glyph_capacity: 0,
            ..OPTIONS
        };
        let cluster = first_cluster("\u{93e}\u{93e}".as_bytes(), options, properties).unwrap();
        assert_eq!(
            (cluster.len, cluster.cells, cluster.first_compose),
            (6, 1, true)
        );
    }

    /// Applies the same adjacent lam-alef shaping exception as native cluster scanning.
    #[test]
    fn arabic_ligatures_obey_the_supplied_setting() {
        for alef in ['\u{622}', '\u{623}', '\u{625}', '\u{627}'] {
            let text = format!("ل{alef}\u{64e}x");
            for (arabic_ligatures, expected) in [(true, 6), (false, 2)] {
                let options = DisplayOptions {
                    arabic_ligatures,
                    ..OPTIONS
                };
                let cluster = first_cluster(text.as_bytes(), options, properties).unwrap();
                assert_eq!((cluster.len, cluster.cells), (expected, 1));
            }
        }
    }

    /// Screen storage capacity does not impose a limit on accepted combining marks.
    #[test]
    fn long_clusters_are_fully_consumed() {
        let text = format!("e{}x", "\u{301}".repeat(4096));
        let cluster = first_cluster(text.as_bytes(), OPTIONS, properties).unwrap();
        assert_eq!((cluster.len, cluster.cells), (text.len() - 1, 1));
    }
}
