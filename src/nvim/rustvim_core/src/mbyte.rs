// vim: sw=4
//! Renderer access to shared Unicode decoding and the native display policy.

mod case;
mod clusters;
mod encoding_names;
mod ffi;
mod graphemes;
mod iconv;
mod latin;
mod printability;
mod punctuation;
/// Editor display-width policy and user override ranges.
pub(crate) mod width;

use std::ffi::CStr;
use std::io::Write as _;

use rustvim_unicode::decoding::decode;
use rustvim_unicode::decoding::sequence_len;
/// Shared encoder for native code and Rust rendering.
pub(crate) use rustvim_unicode::encoding::EncodedCodepoint;
use rustvim_unicode::encoding::encoded_len;
use rustvim_unicode::latin::LatinEncoding;
use rustvim_unicode::words;
use rustvim_unicode::words::WordClass;

pub(crate) use self::clusters::ClusterInfo;
pub(crate) use self::clusters::CodepointProperties;
pub(crate) use self::clusters::DisplayOptions;
use self::encoding_names::EncodingKind;
pub(crate) use self::ffi::codepoint_properties;
pub(crate) use self::ffi::display_options;
pub(crate) use self::ffi::mb_get_class;
pub(crate) use self::ffi::rustvim_script_iconv;
use self::latin::Converter as LatinConverter;
use self::width::WidthOptions;
use self::width::character_cells_with_printability;
use crate::context::registered_context;
use crate::pos::Pos;

/// Returns the BOM byte count used for a buffer's file encoding.
/// An empty name uses the editor's internal UTF-8 encoding.
fn bom_size_for_encoding(name: &str) -> u8 {
    let name = if name.is_empty() { "utf-8" } else { name };
    encoding_names::kind(name)
        .map_or_else(|| bom_size_for_wide_prefix(name), EncodingKind::bom_size)
}

/// Applies the native prefix fallback to names such as `utf-16-private`.
fn bom_size_for_wide_prefix(name: &str) -> u8 {
    ["ucs-2", "utf-16", "ucs-4"]
        .into_iter()
        .find(|&prefix| name.starts_with(prefix))
        .and_then(encoding_names::kind)
        .map_or(0, EncodingKind::bom_size)
}

impl EncodingKind {
    /// Resolves the effective encoding for the caller's wide-encoding policy.
    fn for_conversion(self, wide_as_utf8: bool) -> Self {
        if !wide_as_utf8 {
            return self;
        }
        match self {
            Self::Ucs2Be
            | Self::Ucs2Le
            | Self::Utf16Be
            | Self::Utf16Le
            | Self::Ucs4Be
            | Self::Ucs4Le => Self::Utf8,
            encoding => encoding,
        }
    }

    /// Returns the marker width for this encoding.
    fn bom_size(self) -> u8 {
        match self {
            Self::Utf8 => 3,
            Self::Ucs2Be | Self::Ucs2Le | Self::Utf16Be | Self::Utf16Le => 2,
            Self::Ucs4Be | Self::Ucs4Le => 4,
            Self::SingleByte | Self::DoubleByte | Self::Latin1 | Self::Latin9 | Self::MacRoman => 0,
        }
    }
}

/// Converter for two different, nonempty canonical encoding names.
enum Conversion {
    /// Use the built-in Latin converter.
    Latin(LatinConverter),
    /// Open an iconv descriptor using the effective encodings.
    Iconv {
        /// Effective source class, if recognized by Neovim.
        source: Option<EncodingKind>,
        /// Effective destination class, if recognized by Neovim.
        destination: Option<EncodingKind>,
    },
}

/// Selects the converter for the given encoding classes and wide-encoding options.
fn select_conversion(
    from: Option<EncodingKind>,
    from_unicode_is_utf8: bool,
    to: Option<EncodingKind>,
    to_unicode_is_utf8: bool,
) -> Conversion {
    use EncodingKind::Latin1;
    use EncodingKind::Latin9;
    use EncodingKind::Utf8;

    let source = from.map(|kind| kind.for_conversion(from_unicode_is_utf8));
    let destination = to.map(|kind| kind.for_conversion(to_unicode_is_utf8));
    match (source, destination) {
        (Some(Latin1), Some(Utf8)) => {
            Conversion::Latin(LatinConverter::ToUtf8(LatinEncoding::Latin1))
        }
        (Some(Latin9), Some(Utf8)) => {
            Conversion::Latin(LatinConverter::ToUtf8(LatinEncoding::Latin9))
        }
        (Some(Utf8), Some(Latin1)) => {
            Conversion::Latin(LatinConverter::FromUtf8(LatinEncoding::Latin1))
        }
        (Some(Utf8), Some(Latin9)) => {
            Conversion::Latin(LatinConverter::FromUtf8(LatinEncoding::Latin9))
        }
        _ => Conversion::Iconv {
            source,
            destination,
        },
    }
}

/// Classifies a single byte using the buffer's keyword membership.
fn word_class_for_byte(byte: u8, is_keyword: impl FnOnce(u8) -> bool) -> WordClass {
    if matches!(byte, b'\0' | b'\t' | b' ') {
        WordClass::Blank
    } else if is_keyword(byte) {
        WordClass::Word
    } else {
        WordClass::Punctuation
    }
}

/// Classifies a decoded value, including the fixed blank U+00A0 and legacy values.
fn word_class_for_codepoint(value: i32, is_keyword: impl FnOnce(u8) -> bool) -> WordClass {
    match u8::try_from(value) {
        Ok(0xa0) => WordClass::Blank,
        Ok(byte) => word_class_for_byte(byte, is_keyword),
        Err(_) => match u32::try_from(value) {
            Ok(value) => char::from_u32(value).map_or(WordClass::Word, words::lookup),
            Err(_) => WordClass::Punctuation,
        },
    }
}

/// Classifies the leading sequence, falling back to its first raw byte on a decoding error.
/// An empty prefix has the blank class.
fn word_class_for_prefix(input: &[u8], is_keyword: impl FnOnce(u8) -> bool) -> WordClass {
    let Some((&first, remaining)) = input.split_first() else {
        return WordClass::Blank;
    };
    if remaining.is_empty() {
        return word_class_for_byte(first, is_keyword);
    }

    match decode(input) {
        Ok(decoded) => {
            let value = i32::try_from(decoded.value).expect("Neovim codepoints fit in i32");
            word_class_for_codepoint(value, is_keyword)
        }
        Err(_) => word_class_for_byte(first, is_keyword),
    }
}

/// Measures a decoded value using the Rust width policy and active overrides.
///
/// The supplied options are copied values from the native editor.
fn character_cells(value: u32, options: WidthOptions) -> usize {
    let width = registered_context().lock_cell_widths().lookup(value);
    character_cells_with_printability(value, options, width, || ffi::is_printable(value))
}

/// Measures the first cluster, treating every raw ASCII byte as one cell.
pub fn utf_ptr2cells(text: &CStr) -> i32 {
    let input = text.to_bytes_with_nul();
    if input[0] < 0x80 {
        return 1;
    }
    let cluster = first_cluster(input).expect("a non-ASCII first byte starts a cluster");
    i32::try_from(cluster.cells).expect("native display widths fit in an i32")
}

/// Measures an exact byte slice under the current native display policy.
pub(crate) fn string_cells(text: &[u8]) -> usize {
    clusters::string_cells(
        text,
        ffi::display_options(crate::grid::MAX_SCHAR_SIZE - 1),
        ffi::codepoint_properties,
    )
}

/// Decodes renderer metadata using the current native options and width policy.
pub(crate) fn first_cluster(text: &[u8]) -> Option<ClusterInfo> {
    if text.first().is_none_or(|&byte| byte == 0) {
        return None;
    }
    let options = ffi::display_options(crate::grid::MAX_SCHAR_SIZE - 1);
    clusters::first_cluster(text, options, ffi::codepoint_properties)
}

/// The historical g8 cutoff was IOSIZE - 20 (1025 - 20).
const G8_MESSAGE_CUTOFF: usize = 1005;
/// Room for the last separator, hex byte, and terminator after the cutoff.
const G8_MESSAGE_CAPACITY: usize = G8_MESSAGE_CUTOFF + b"+ 00 \0".len();

/// Formats the first cluster for g8 into a NUL-terminated stack buffer.
/// Invalid sequences occupy one byte, and the line buffer's newline byte
/// represents a stored NUL.
fn format_utf8_under_cursor(input: &[u8], arabic_ligatures: bool) -> [u8; G8_MESSAGE_CAPACITY] {
    let mut message = [0; G8_MESSAGE_CAPACITY];
    let mut output = message.as_mut_slice();
    let len = graphemes::cluster_len(input, arabic_ligatures).unwrap_or(1);
    if len == 0 {
        output
            .write_all(b"NUL")
            .expect("NUL fits the message buffer");
        return message;
    }

    let mut cluster = &input[..len];
    while !cluster.is_empty() {
        let width = decode(cluster).map_or(1, |decoded| decoded.len);
        let (sequence, remaining) = cluster.split_at(width);
        if output.len() != G8_MESSAGE_CAPACITY {
            output
                .write_all(b"+ ")
                .expect("separator fits the message buffer");
        }
        for &byte in sequence {
            let value = if byte == b'\n' { 0 } else { byte };
            write!(output, "{value:02x} ").expect("hex byte fits the message buffer");
            if G8_MESSAGE_CAPACITY - output.len() > G8_MESSAGE_CUTOFF {
                return message;
            }
        }
        cluster = remaining;
    }
    message
}

/// Finds the first malformed or overlong sequence in the supplied line suffix.
fn first_illegal_byte(input: &[u8]) -> Option<usize> {
    let mut offset = 0;
    while offset < input.len() {
        let Ok(decoded) = decode(&input[offset..]) else {
            return Some(offset);
        };
        let value = i32::try_from(decoded.value).expect("decoded values fit in 31 bits");
        if decoded.len != encoded_len(value) {
            return Some(offset);
        }
        offset += decoded.len;
    }
    None
}

/// Returns the buffer byte offset of the next illegal sequence for 8g8.
/// The legacy 8-bit conversion path advances one original codepoint for
/// each byte preceding the match in the converted text. Invalid original
/// sequences occupy one byte, and the result stops at the end of the line.
fn illegal_byte_offset(input: &[u8], converted: Option<&[u8]>) -> Option<usize> {
    let offset = first_illegal_byte(converted.unwrap_or(input))?;
    if converted.is_none() {
        return Some(offset);
    }

    let mut remaining = input;
    for _ in 0..offset {
        if remaining.is_empty() {
            break;
        }
        let width = decode(remaining).map_or(1, |decoded| decoded.len);
        remaining = &remaining[width..];
    }
    Some(input.len() - remaining.len())
}

/// Adjusts the cursor after a normal command or a terminal buffer update.
///
/// The line excludes its terminating NUL. A position at that terminator
/// is valid, and one farther along moves back to the final cluster. Column
/// zero takes the native shortcut and keeps its virtual offset.
fn adjust_cursor_columns(
    line: &[u8],
    cursor: Pos,
    options: clusters::DisplayOptions,
    properties: impl Fn(u32) -> clusters::CodepointProperties,
) -> Pos {
    if cursor.col == 0 {
        return cursor;
    }

    let column = match usize::try_from(cursor.col) {
        Ok(column) if column <= line.len() => column,
        Ok(_) => line.len().saturating_sub(1),
        Err(_) => 0,
    };
    adjust_position_at_column(line, cursor, column, options, properties)
}

/// Moves a normalized byte column to its cluster start and corrects its virtual offset.
/// Column is an index in the line or the position of its terminating NUL.
pub(crate) fn adjust_position_at_column(
    line: &[u8],
    mut position: Pos,
    column: usize,
    options: clusters::DisplayOptions,
    properties: impl Fn(u32) -> clusters::CodepointProperties,
) -> Pos {
    let backward = graphemes::head_offset(line, column, options.arabic_ligatures).unwrap_or(0);
    let column = column - backward;
    position.col = i32::try_from(column).expect("the adjusted column fits the native position");

    let tail = &line[column..];
    if position.col_add == 1
        && let Some(&first) = tail.first()
    {
        let value = decode(tail).map_or(u32::from(first), |decoded| decoded.value);
        // Preserve vim_isprintc's ASCII and Latin-1 rules.
        let printable = match value {
            0x20..=0x7e | 0xa0..=0xff => true,
            0x100.. => ffi::is_printable(value),
            _ => false,
        };
        if printable
            && clusters::first_cluster(tail, options, properties)
                .is_some_and(|cluster| cluster.cells > 1)
        {
            position.col_add = 0;
        }
    }
    position
}

/// One multibyte key and the length of its original representation.
struct UnescapedKey {
    /// Original character bytes with key escapes removed, padded with zeroes.
    bytes: [u8; 4],
    /// Number of bytes consumed from the key stream, including escapes.
    consumed: usize,
}

/// Extracts one multibyte character from a Neovim key stream.
///
/// The key stream escapes literal K_SPECIAL bytes as K_SPECIAL KS_SPECIAL
/// KE_FILLER. Other special keys, incomplete or malformed sequences, and
/// one-byte or legacy five- and six-byte characters return None.
fn unescape_multibyte(input: impl Iterator<Item = u8>) -> Option<UnescapedKey> {
    const ESCAPED_K_SPECIAL: [u8; 3] = [0x80, 0xfe, b'X'];

    let mut input = input.take_while(|&byte| byte != 0);
    let first = input.next()?;
    let width = sequence_len(first).ok()?;
    if !(2..=4).contains(&width) {
        return None;
    }

    let mut bytes = [0; 4];
    bytes[0] = first;
    let mut consumed = 1;
    for byte in &mut bytes[1..width] {
        *byte = input.next()?;
        consumed += 1;
        if *byte == ESCAPED_K_SPECIAL[0] {
            let suffix = &ESCAPED_K_SPECIAL[1..];
            if !input.by_ref().take(suffix.len()).eq(suffix.iter().copied()) {
                return None;
            }
            consumed += suffix.len();
        }
    }

    decode(&bytes[..width]).ok()?;
    Some(UnescapedKey { bytes, consumed })
}

#[cfg(test)]
mod tests {
    use std::ffi::c_int;

    use rustvim_unicode::decoding::DecodeError;

    use super::Conversion;
    use super::EncodingKind;
    use super::WordClass::*;
    use super::adjust_cursor_columns;
    use super::bom_size_for_encoding;
    use super::clusters::CodepointProperties;
    use super::clusters::DisplayOptions;
    use super::ffi::codepoints::mb_cptr2char_adv;
    use super::ffi::codepoints::utf_isalnum;
    use super::ffi::codepoints::utf_iscomposing_legacy;
    use super::ffi::graphemes::mb_charlen;
    use super::ffi::graphemes::mb_charlen_len;
    use super::ffi::graphemes::mb_off_next;
    use super::ffi::graphemes::mb_prevptr;
    use super::ffi::graphemes::mb_ptr2char_adv;
    use super::ffi::graphemes::utf_composinglike;
    use super::ffi::graphemes::utf_composinglike_pair;
    use super::ffi::graphemes::utf_has_composing_char;
    use super::ffi::graphemes::utf_head_off;
    use super::ffi::graphemes::utf_iscomposing;
    use super::ffi::graphemes::utf_last_composing_char;
    use super::ffi::utf_printable;
    use super::format_utf8_under_cursor;
    use super::illegal_byte_offset;
    use super::printability;
    use super::unescape_multibyte;
    use super::word_class_for_codepoint;
    use crate::pos::Pos;

    /// Iconv receives each effective class after applying the wide-encoding policy.
    #[test]
    fn iconv_selection_resolves_wide_encodings_independently() {
        let Conversion::Iconv {
            source,
            destination,
        } = super::select_conversion(
            Some(EncodingKind::Utf16Le),
            true,
            Some(EncodingKind::Utf16Be),
            false,
        )
        else {
            panic!("a conversion between Unicode encodings uses iconv");
        };
        assert_eq!(source, Some(EncodingKind::Utf8));
        assert_eq!(destination, Some(EncodingKind::Utf16Be));
    }

    /// g8 preserves native byte groups, including an invalid byte after a Prepend.
    #[test]
    fn byte_display_preserves_native_grouping() {
        let cases: &[(&[u8], &[u8])] = &[
            (b"", b"NUL\0"),
            (b"\0", b"NUL\0"),
            (b"\n", b"00 \0"),
            ("öx".as_bytes(), b"c3 b6 \0"),
            ("a\u{302}x".as_bytes(), b"61 + cc 82 \0"),
            (b"\xffx", b"ff \0"),
            (b"\xd8\x80\xe2\0", b"d8 80 + e2 \0"),
        ];
        for &(input, expected) in cases {
            let message = format_utf8_under_cursor(input, false);
            assert_eq!(&message[..expected.len()], expected);
        }
        let arabic = format_utf8_under_cursor("لا".as_bytes(), true);
        assert!(arabic.starts_with(b"d9 84 + d8 a7 \0"));
    }

    /// The legacy cutoff may leave the last composing sequence partly formatted.
    #[test]
    fn byte_display_stops_after_crossing_the_native_cutoff() {
        let input = format!("a{}", "\u{302}".repeat(130));
        let expected = format!("61 {}+ cc \0", "+ cc 82 ".repeat(125));
        let message = format_utf8_under_cursor(input.as_bytes(), false);
        assert_eq!(&message[..expected.len()], expected.as_bytes());
    }

    /// The 8g8 scan rejects malformed and overlong sequences and accepts legacy widths.
    #[test]
    fn illegal_byte_search_preserves_native_utf8_rules() {
        let cases: &[(&[u8], Option<usize>)] = &[
            (b"", None),
            ("café".as_bytes(), None),
            (b"\xed\xa0\x80", None),             // Surrogate U+D800.
            (b"\xf8\x88\x80\x80\x80", None),     // First five-byte value.
            (b"\xfc\x84\x80\x80\x80\x80", None), // First six-byte value.
            (b"a\xff", Some(1)),
            (b"a\xe2\x82", Some(1)),
            (b"a\xc0\x80", Some(1)),
            (b"\xc3\xa9\xf0\x82\x82\xac", Some(2)),
        ];
        for &(input, expected) in cases {
            assert_eq!(illegal_byte_offset(input, None), expected, "{input:x?}");
        }
    }

    /// Converted offsets are counted in original codepoints, with one-byte fallback.
    #[test]
    fn illegal_byte_search_maps_converted_offsets_to_the_buffer() {
        assert_eq!(
            illegal_byte_offset("Ã©é".as_bytes(), Some(b"\xc3\xa9\xe9")),
            Some(4)
        );
        assert_eq!(illegal_byte_offset(b"\xe2\x82", Some(b"a\xff")), Some(1));
        assert_eq!(illegal_byte_offset(b"a", Some(b"abcd\xff")), Some(1));
    }

    /// Cursor correction preserves cluster starts and virtual columns.
    #[test]
    fn cursor_columns_follow_native_rules() {
        let options = DisplayOptions {
            arabic_ligatures: false,
            emoji: true,
            glyph_capacity: crate::grid::MAX_SCHAR_SIZE - 1,
        };
        let properties = |value| {
            let cells = match value {
                0x09 | 0x754c => 2,
                _ => 1,
            };
            CodepointProperties::new(value, cells)
        };
        for (line, col, col_add, expected_col, expected_col_add) in [
            ("ae\u{301}z".as_bytes(), 3, 0, 1, 0),
            ("a界".as_bytes(), 2, 1, 1, 0),
            ("a界".as_bytes(), 6, 1, 1, 0),
            ("a界".as_bytes(), 4, 1, 4, 1),
            (b"a\t", 1, 1, 1, 1),
            ("界".as_bytes(), 0, 1, 0, 1),
            ("界".as_bytes(), -1, 1, 0, 0),
            (b"", 5, 1, 0, 1),
            (b"a\xff", 1, 1, 1, 0),
            (b"a\x80", 1, 1, 1, 1),
        ] {
            let cursor = Pos {
                line_num: 3,
                col,
                col_add,
            };
            let expected = Pos {
                col: expected_col,
                col_add: expected_col_add,
                ..cursor
            };
            assert_eq!(
                adjust_cursor_columns(line, cursor, options, properties),
                expected,
                "{line:x?}, column {col}, virtual offset {col_add}"
            );
        }
    }

    /// Key unescaping preserves source byte counts and legacy encodings.
    #[test]
    fn unescapes_multibyte_key_and_counts_input() {
        let cases: &[(&[u8], [u8; 4], usize)] = &[
            (b"\xc3\xa9next", [0xc3, 0xa9, 0, 0], 2),
            (b"\xe2\x80\xfeX\xa6\x80\xfd,", [0xe2, 0x80, 0xa6, 0], 5),
            (b"\xf0\x90\x80\xfeX\x80\xfeX", [0xf0, 0x90, 0x80, 0x80], 8),
            (b"\xc0\x80\xfeX", [0xc0, 0x80, 0, 0], 4),
        ];

        for &(input, bytes, consumed) in cases {
            let key = unescape_multibyte(input.iter().copied()).expect("one multibyte key");
            assert_eq!(key.bytes, bytes, "{input:x?}");
            assert_eq!(key.consumed, consumed, "{input:x?}");
        }
    }

    /// Other keys and partial sequences must fall back to the caller.
    #[test]
    fn skips_other_or_invalid_key_prefixes() {
        let inputs: &[&[u8]] = &[
            b"",
            b"ascii",
            b"\x80\xfeX",
            b"\xe2\x80\xfd,",
            b"\xe2\x80\xfe",
            b"\xe2\x80\0X\xa6",
            b"\xe2\0\xa6",
            b"\xc3a",
            b"\xf8\x88\x81\x81\x81",
            b"\xfc\x84\x81\x81\x81\x81",
        ];

        for &input in inputs {
            assert!(
                unescape_multibyte(input.iter().copied()).is_none(),
                "{input:x?}"
            );
        }
    }

    /// Buffer accounting follows the default and the native encoding prefixes.
    #[test]
    fn returns_native_bom_byte_counts() {
        for (name, expected) in [
            ("", 3),
            ("utf-8", 3),
            ("ucs-2", 2),
            ("ucs-2le", 2),
            ("utf-16", 2),
            ("utf-16be", 2),
            ("utf-16le", 2),
            ("utf-16-legacy", 2),
            ("ucs-4", 4),
            ("ucs-4le", 4),
            ("latin1", 0),
            ("iso-8859-15", 0),
            ("macroman", 0),
            ("big5", 0),
            ("iso-8859-2", 0),
            ("utf-8-legacy", 0),
        ] {
            assert_eq!(bom_size_for_encoding(name), expected, "{name:?}");
        }
    }

    /// Latin-1 membership follows the buffer except for the four forced blanks.
    #[test]
    fn latin1_uses_buffer_keyword_membership() {
        for value in [0, 9, 0x20, 0xa0] {
            assert_eq!(
                word_class_for_codepoint(value, |_| false),
                Blank,
                "{value:#x}"
            );
            assert_eq!(
                word_class_for_codepoint(value, |_| true),
                Blank,
                "{value:#x}"
            );
        }
        for character in ['A', '-', 'é', '\n', '\u{85}'] {
            let value = i32::try_from(u32::from(character)).unwrap();
            assert_eq!(
                word_class_for_codepoint(value, |_| false),
                Punctuation,
                "{character:?}"
            );
            assert_eq!(
                word_class_for_codepoint(value, |_| true),
                Word,
                "{character:?}"
            );
        }
    }

    /// Every Unicode value has the same printability through the C ABI and scalar Rust policy.
    #[test]
    fn printability_export_matches_scalar_policy() {
        for value in 0..=0x10ffff {
            assert_eq!(
                utf_printable(value),
                printability::scalar(value as u32),
                "U+{value:04X}"
            );
        }
    }

    /// Native integer inputs outside the scalar range cannot acquire category membership.
    #[test]
    fn category_exports_reject_invalid_codepoints() {
        for value in [
            i32::MIN,
            -1,
            0xd800,
            0xdbff,
            0xdc00,
            0xdfff,
            0x110000,
            i32::MAX,
        ] {
            assert!(!utf_iscomposing_legacy(value), "{value:#x}");
            assert!(!utf_isalnum(value), "{value:#x}");
        }
    }

    /// Stateful and null-state calls retain their distinct emoji, flag, and Indic rules.
    #[test]
    fn native_grapheme_queries_preserve_context() {
        for (text, stateful, stateless) in [
            (
                "e\u{301}漢",
                [true, false].as_slice(),
                [true, false].as_slice(),
            ),
            (
                "🧑\u{301}\u{200d}🌾漢",
                &[true, true, true, false],
                &[true, true, false, false],
            ),
            ("🇦🇽🇦🇽", &[true, false, true], &[true, true, true]),
            ("क्ष漢", &[true, true, false], &[true, false, false]),
            (
                "\u{94d}\u{93c}क漢",
                &[true, true, false],
                &[true, false, false],
            ),
            ("각漢", &[true, true, false], &[true, true, false]),
        ] {
            let characters: Vec<_> = text.char_indices().collect();
            assert_eq!(characters.len() - 1, stateful.len());
            assert_eq!(stateful.len(), stateless.len());
            let mut scalar_state = 0_i32;
            let mut byte_state = 0_i32;
            for (index, pair) in characters.windows(2).enumerate() {
                let (first_offset, first) = pair[0];
                let (second_offset, second) = pair[1];
                // SAFETY: All pointers begin complete UTF-8 sequences, both states
                // are aligned writable slots, and native options are not changed.
                unsafe {
                    assert_eq!(
                        utf_iscomposing(first as c_int, second as c_int, &mut scalar_state),
                        stateful[index],
                        "{text:?} pair {index}"
                    );
                    assert_eq!(
                        utf_composinglike(
                            text.as_ptr().add(first_offset).cast(),
                            text.as_ptr().add(second_offset).cast(),
                            &mut byte_state
                        ),
                        stateful[index],
                        "{text:?} pair {index}"
                    );
                    assert_eq!(scalar_state, byte_state, "{text:?} pair {index}");
                    assert_eq!(
                        utf_iscomposing(first as c_int, second as c_int, std::ptr::null_mut()),
                        stateless[index],
                        "{text:?} pair {index}"
                    );
                    assert_eq!(
                        utf_composinglike(
                            text.as_ptr().add(first_offset).cast(),
                            text.as_ptr().add(second_offset).cast(),
                            std::ptr::null_mut()
                        ),
                        stateless[index],
                        "{text:?} pair {index}"
                    );
                }
            }
        }
    }

    /// Copying state preserves pending context independently of resetting the original.
    #[test]
    fn native_grapheme_state_can_resume_after_copy() {
        for (prefix, next, continued, reset) in [
            ([0x1f9d1, 0x301, 0x200d].as_slice(), 0x1f33e, true, false),
            ([0x1f1e6, 0x1f1fd].as_slice(), 0x1f1e6, false, true),
            ([0x915, 0x94d, 0x93c].as_slice(), 0x937, true, false),
        ] {
            let mut state = 0_i32;
            for pair in prefix.windows(2) {
                // SAFETY: The state slot is aligned and writable; options remain stable.
                assert!(unsafe { utf_iscomposing(pair[0], pair[1], &mut state) });
            }
            let mut saved = state;
            state = 0;
            let first = *prefix.last().unwrap();
            // SAFETY: Both state slots are independent, aligned, and writable.
            unsafe {
                assert_eq!(utf_iscomposing(first, next, &mut saved), continued);
                assert_eq!(utf_iscomposing(first, next, &mut state), reset);
            }
        }
    }

    /// Raw ASCII bypasses state only in the pointer API; overlong ASCII still decodes.
    #[test]
    fn native_grapheme_pointer_query_preserves_ascii_shortcuts() {
        let mut state = 0_i32;
        // SAFETY: The scalar pair and aligned state slot satisfy the native ABI.
        assert!(unsafe { utf_iscomposing(0x1f9d1, 0x200d, &mut state) });
        let saved = state;
        assert_ne!(saved, 0);
        for (first, second) in [(c"\r", c"\n"), (c"\u{600}", c"a"), (c"\u{600}", c"")] {
            // SAFETY: These strings expose complete sequences; state is writable.
            assert!(!unsafe { utf_composinglike(first.as_ptr(), second.as_ptr(), &mut state) });
            assert_eq!(state, saved);
        }
        let mut fresh = 0_i32;
        // SAFETY: Native scalar queries accept these codepoints and writable state.
        assert!(unsafe { utf_iscomposing(0x0d, 0x0a, &mut fresh) });
        fresh = 0;
        // SAFETY: A null state requests the documented stateless scalar behavior.
        assert!(unsafe { utf_iscomposing(0x600, 0x61, std::ptr::null_mut()) });
        let overlong_ascii = b"\xc1\xa1\0";
        // SAFETY: Both complete encodings and the aligned state slot are readable.
        assert!(unsafe {
            utf_composinglike(
                c"\u{600}".as_ptr(),
                overlong_ascii.as_ptr().cast(),
                &mut fresh,
            )
        });
        assert_ne!(fresh, 0);
    }

    /// The C state retains its low boundary byte and high Indic byte.
    #[test]
    fn grapheme_exports_preserve_native_state_encoding() {
        for (first, second, combines, stored) in [
            (0x1f9d1, 0x200d, true, 0x314),
            (0x1f1e6, 0x1f1fd, true, 0x001),
            (0x915, 0x94d, true, 0x105),
            (0x94d, 0x915, true, 0x201),
            (0x61, 0x1f9d1, false, 0x013),
        ] {
            let mut state = 0;
            // SAFETY: State is an independent, aligned, initialized writable slot.
            assert_eq!(
                unsafe { utf_iscomposing(first, second, &mut state) },
                combines
            );
            assert_eq!(state, stored);
        }
    }

    /// Pair exports accept independent, overlapping, and nonadjacent positions.
    #[test]
    fn pair_export_preserves_independent_positions() {
        for (first, second, expected) in [
            (c"a", c"\u{301}", true),
            (c"\u{94d}", c"क", false),
            (c"🇦", c"🇽", true),
            (c"\u{200d}", c"🌾", false),
            (c"\u{600}", c"a", false),
            (c"\u{2065}", c"\u{301}", true),
            (c"", c"\u{301}", false),
            (c"e", c"", false),
        ] {
            // SAFETY: Each literal exposes a complete, immutable terminated character.
            assert_eq!(
                unsafe { utf_composinglike_pair(first.as_ptr(), second.as_ptr()) },
                expected
            );
        }
        let input = c"ᄀaᅡ";
        let overlong_ascii = b"\xc1\xa1\0";
        let mark = c"\u{301}";
        // SAFETY: The positions select complete sequences in immutable storage.
        unsafe {
            assert!(utf_composinglike_pair(
                input.as_ptr(),
                input.as_ptr().add(4)
            ));
            assert!(!utf_has_composing_char(
                input.as_ptr(),
                input.to_bytes().len()
            ));
            assert!(utf_composinglike_pair(mark.as_ptr(), mark.as_ptr()));
            assert!(utf_composinglike_pair(
                c"\u{600}".as_ptr(),
                overlong_ascii.as_ptr().cast()
            ));
        }
    }

    /// The counted predicate preserves null-state decisions and accepts empty null input.
    #[test]
    fn composing_pair_export_preserves_native_decisions() {
        // SAFETY: Empty input returns before reading the pointer or native options.
        assert!(!unsafe { utf_has_composing_char(std::ptr::null(), 0) });
        for (input, expected) in [
            ("🇦🇽".as_bytes(), true),
            ("🧑\u{200d}🌾".as_bytes(), true),
            ("क्ष".as_bytes(), true),
            ("\u{94d}क".as_bytes(), false),
            ("\u{2065}\u{301}".as_bytes(), true),
            (b"\xff\xcc\x81", true),
            (b"\xd8\x80\xe2", true),
            (b"e\xcc", false),
            (b"e\0\xcc\x81", false),
        ] {
            // SAFETY: The exact input slice is readable and native options stay stable.
            assert_eq!(
                unsafe { utf_has_composing_char(input.as_ptr().cast(), input.len()) },
                expected,
                "{input:x?}"
            );
        }
    }

    /// The counted export returns a borrowed position and accepts null empty input.
    #[test]
    fn last_composing_export_returns_borrowed_positions() {
        // SAFETY: Empty input returns before reading the pointer or native options.
        assert!(unsafe { utf_last_composing_char(std::ptr::null(), 0) }.is_null());
        for (input, offset) in [
            ("🇦🇽!".as_bytes(), Some(4)),
            ("🧑\u{200d}🌾!".as_bytes(), Some(7)),
            ("क्ष!".as_bytes(), Some(6)),
            ("\u{2065}\u{301}".as_bytes(), Some(3)),
            ("\u{1f02c}\u{200d}🌾".as_bytes(), Some(4)),
            (b"\xff\xcc\x81!", Some(1)),
            (b"\xd8\x80\xe2", Some(2)),
            (b"e\0\xcc\x81", None),
            (b"abc", None),
        ] {
            // SAFETY: The exact input slice is readable and native options stay stable.
            unsafe {
                let expected =
                    offset.map_or(std::ptr::null(), |offset| input.as_ptr().add(offset).cast());
                assert_eq!(
                    utf_last_composing_char(input.as_ptr().cast(), input.len()),
                    expected
                );
            }
        }
    }

    /// Returned values and advances distinguish clusters, codepoints, NULs, and bad bytes.
    #[test]
    fn character_advance_exports_preserve_values_and_byte_counts() {
        for (input, value, codepoint_len, cluster_len) in [
            (b"a\0".as_slice(), 0x61, 1, 1),
            (b"\0\xcc\x81", 0, 0, 0),
            ("e\u{301}x\0".as_bytes(), 0x65, 1, 3),
            ("\u{301}\u{308}x\0".as_bytes(), 0x301, 2, 4),
            ("漢x\0".as_bytes(), 0x6f22, 3, 3),
            ("🧑‍🌾x\0".as_bytes(), 0x1f9d1, 4, 11),
            ("🇦🇽x\0".as_bytes(), 0x1f1e6, 4, 8),
            ("क्षx\0".as_bytes(), 0x915, 3, 9),
            ("각x\0".as_bytes(), 0x1100, 3, 9),
            (b"\r\n\0", 0x0d, 1, 1),
            (b"\xff\xcc\x81\0", 0xff, 1, 1),
            (b"\x80\0", 0x80, 1, 1),
            (b"\xe2\x82\0", 0xe2, 1, 1),
            (b"\xe2A\0", 0xe2, 1, 1),
            (b"\xd8\x80\xff\0", 0x600, 2, 3),
            (b"\xc0\x80\xcc\x81\0", 0, 2, 2),
            (b"\xc1\xa1\xcc\x81\0", 0x61, 2, 4),
            (b"\xc0\x8d\xc0\x8a\0", 0x0d, 2, 4),
            (b"\xc3\x83\0", 0xc3, 2, 2),
            (b"\xed\xa0\x80\xcc\x81\0", 0xd800, 3, 5),
            (b"\xfd\xbf\xbf\xbf\xbf\xbf\xcc\x81\0", i32::MAX, 6, 8),
        ] {
            let base = input.as_ptr().cast();
            let mut cursor = base;
            // SAFETY: Each input is terminated at a readable NUL, and cursor is
            // an aligned writable pointer slot separate from the immutable source.
            unsafe {
                assert_eq!(mb_ptr2char_adv(&mut cursor), value, "{input:x?}");
                assert_eq!(cursor, base.add(cluster_len), "{input:x?}");
                cursor = base;
                assert_eq!(mb_cptr2char_adv(&mut cursor), value, "{input:x?}");
                assert_eq!(cursor, base.add(codepoint_len), "{input:x?}");
            }
        }
    }

    /// Repeated reads use the updated pointer, and remain at NUL on later calls.
    #[test]
    fn character_advance_exports_support_successive_reads() {
        let base = c"é漢".as_ptr();
        let mut cursor = base;
        for (value, offset) in [(0x65, 3), (0x6f22, 6), (0, 6), (0, 6)] {
            // SAFETY: cursor remains inside the immutable terminated string;
            // its stack slot is writable and every expected offset is in bounds.
            unsafe {
                assert_eq!(mb_ptr2char_adv(&mut cursor), value);
                assert_eq!(cursor, base.add(offset));
            }
        }
        cursor = base;
        for (value, offset) in [(0x65, 1), (0x301, 3), (0x6f22, 6), (0, 6), (0, 6)] {
            // SAFETY: Each preceding read leaves cursor within this terminated string.
            unsafe {
                assert_eq!(mb_cptr2char_adv(&mut cursor), value);
                assert_eq!(cursor, base.add(offset));
            }
        }
    }

    /// Both adapters preserve cluster boundaries at every byte position.
    #[test]
    fn navigation_exports_follow_cluster_boundaries() {
        for (text, lengths) in [
            ("abc", [1_usize, 1, 1].as_slice()),
            ("e\u{301}漢", &[3, 3]),
            ("🧑‍🌾!", &[11, 1]),
            ("🇦🇽🇦", &[8, 4]),
            ("क्षx", &[9, 1]),
            ("\u{94d}\u{93c}कx", &[9, 1]),
            ("각x", &[9, 1]),
            ("\u{600}a", &[2, 1]),
            ("\r\n", &[1, 1]),
        ] {
            let mut input = text.as_bytes().to_vec();
            input.push(0);
            let base = input.as_mut_ptr().cast();
            let mut start = 0;
            for &len in lengths {
                for offset in 0..len {
                    let index = start + offset;
                    let expected_next = if offset == 0 { 0 } else { len - offset };
                    // SAFETY: The string is terminated; all pointers and their prefixes
                    // belong to this allocation, including the one-past cluster position.
                    unsafe {
                        assert_eq!(
                            mb_off_next(base, base.add(index)),
                            expected_next as i32,
                            "{text:?} byte {index}"
                        );
                        assert_eq!(
                            mb_prevptr(base, base.add(index + 1)),
                            base.add(start),
                            "{text:?} byte {index}"
                        );
                    }
                }
                start += len;
            }
            assert_eq!(start, text.len());
            // SAFETY: The first byte and final NUL belong to this terminated allocation.
            unsafe {
                assert_eq!(mb_prevptr(base, base), base);
                assert_eq!(mb_off_next(base, base.add(text.len())), 0);
            }
        }
    }

    /// Malformed bytes, embedded NULs, and legacy encodings retain native navigation rules.
    #[test]
    fn navigation_exports_preserve_native_recovery() {
        for (input, next, previous) in [
            (
                b"\xff\xcc\x81\0".as_slice(),
                [0, 0, 1, 0].as_slice(),
                [0_usize, 1, 1, 3].as_slice(),
            ),
            (b"a\0\xcc\x81\0", &[0, 0, 0, 1, 0], &[0, 1, 2, 2, 4]),
            (b"\xd8\x80\xff\0", &[0, 2, 0, 0], &[0, 0, 2, 3]),
            (b"\xc0\x80\xcc\x81\0", &[0, 1, 0, 1, 0], &[0, 0, 2, 2, 4]),
            (b"\xc0\x8d\xc0\x8a\0", &[0, 3, 0, 1, 0], &[0, 0, 2, 2, 4]),
            (b"\xe2\x82\0", &[0, 0, 0], &[0, 1, 2]),
            (
                b"\xfd\xbf\xbf\xbf\xbf\xbf\0",
                &[0, 5, 4, 3, 2, 1, 0],
                &[0, 0, 0, 0, 0, 0, 6],
            ),
        ] {
            let mut input = input.to_vec();
            let base = input.as_mut_ptr().cast();
            assert_eq!(input.len(), next.len());
            assert_eq!(input.len(), previous.len());
            for index in 0..input.len() {
                // SAFETY: Every target and expected result belongs to the terminated
                // allocation; the final previous-pointer argument is one-past its end.
                unsafe {
                    assert_eq!(
                        mb_off_next(base, base.add(index)),
                        next[index],
                        "{input:x?} byte {index}"
                    );
                    assert_eq!(
                        mb_prevptr(base, base.add(index + 1)),
                        base.add(previous[index]),
                        "{input:x?} byte {index}"
                    );
                }
            }
        }
    }

    /// Empty/reversed prefixes need no reads, and ASCII/NUL need no base pointer.
    #[test]
    fn navigation_exports_keep_no_read_fast_paths() {
        let mut input = [b'a', 0];
        let base = input.as_mut_ptr().cast();
        // SAFETY: Equal/reversed addresses require no access; ASCII and NUL
        // provide their single readable byte and never inspect the null base.
        unsafe {
            assert_eq!(
                mb_prevptr(std::ptr::null_mut(), std::ptr::null_mut()),
                std::ptr::null_mut()
            );
            assert_eq!(mb_prevptr(base, base), base);
            assert_eq!(mb_prevptr(base.add(1), base), base);
            assert_eq!(mb_off_next(std::ptr::null(), base), 0);
            assert_eq!(mb_off_next(std::ptr::null(), base.add(1)), 0);
        }
    }

    /// Nullable strings, empty strings, and nonpositive bounds return zero.
    #[test]
    fn cluster_count_exports_accept_empty_inputs() {
        // SAFETY: Null is supported by the nullable export and by nonpositive bounds.
        unsafe {
            assert_eq!(mb_charlen(std::ptr::null()), 0);
            assert_eq!(mb_charlen(c"".as_ptr()), 0);
            assert_eq!(mb_charlen_len(c"".as_ptr(), c_int::MAX), 0);
            assert_eq!(mb_charlen_len(std::ptr::null(), 0), 0);
            assert_eq!(mb_charlen_len(std::ptr::null(), c_int::MIN), 0);
        }
    }

    /// Completes final codepoints, including malformed continuations just beyond the bound.
    #[test]
    fn bounded_cluster_count_preserves_final_codepoint_context() {
        for (input, counts) in [
            (b"e\xcc\x81x\0".as_slice(), [0, 1, 1, 1, 2, 2].as_slice()),
            ("漢x\0".as_bytes(), &[0, 1, 1, 1, 2, 2]),
            (b"\xd8\x80\xe2\0", &[0, 1, 1, 1, 1]),
            (b"\xfd\xbf\xbf\xbf\xbf\xbfx\0", &[0, 1, 1, 1, 1, 1, 1, 2, 2]),
        ] {
            for (limit, &expected) in counts.iter().enumerate() {
                // SAFETY: Each array is terminated, including tails beyond the byte bound.
                let actual = unsafe { mb_charlen_len(input.as_ptr().cast(), limit as c_int) };
                assert_eq!(actual, expected, "{input:x?} limit {limit}");
            }
        }
    }

    /// Both exports stop at the first raw NUL, even when the byte limit is larger.
    #[test]
    fn cluster_count_exports_stop_at_nul() {
        for (input, expected) in [
            (b"e\0ignored".as_slice(), 1),
            (b"\xd8\x80\xe2\0", 1),
            (b"\xc0\x80\xcc\x81\0", 2),
            (b"\xff\xcc\x81\0", 2),
        ] {
            // SAFETY: All arrays are immutable NUL-terminated strings.
            unsafe {
                assert_eq!(mb_charlen(input.as_ptr().cast()), expected, "{input:x?}");
                assert_eq!(
                    mb_charlen_len(input.as_ptr().cast(), c_int::MAX),
                    expected,
                    "{input:x?}"
                );
            }
        }
    }

    /// Count adapters stop at the bound or NUL without scanning an unreadable suffix.
    #[test]
    #[cfg(unix)]
    fn cluster_count_stays_before_a_protected_page() {
        // SAFETY: sysconf reads the process's fixed page size.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        assert!(page_size > 0);
        let page_size = page_size as usize;
        // SAFETY: Creates two private pages unrelated to existing memory.
        let mapping = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                page_size * 2,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(mapping, libc::MAP_FAILED);
        // SAFETY: The second page belongs to this mapping and will hold no input bytes.
        if unsafe { libc::mprotect(mapping.add(page_size), page_size, libc::PROT_NONE) } != 0 {
            // SAFETY: Releases the complete mapping before reporting failure.
            unsafe { libc::munmap(mapping, page_size * 2) };
            panic!("failed to protect the suffix page");
        }
        for (input, counts) in [
            (b"a".as_slice(), [0, 1].as_slice()),
            ("漢".as_bytes(), &[0, 1, 1, 1]),
            (b"e\xcc\x81", &[0, 1, 1, 1]),
            ("क्‍ष".as_bytes(), &[0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]),
            (b"\xe2\0", &[0, 1, 1]),
            (b"\xd8\x80\xe2\0", &[0, 1, 1, 1, 1]),
            (b"a\0", &[0, 1, 1]),
            (b"\0", &[0, 0]),
        ] {
            // SAFETY: The writable span ends exactly at the protected page.
            let text = unsafe {
                std::slice::from_raw_parts_mut(
                    mapping.cast::<u8>().add(page_size - input.len()),
                    input.len(),
                )
            };
            text.copy_from_slice(input);
            for (limit, &expected) in counts.iter().enumerate() {
                // SAFETY: The current prefix and any final codepoint tail are readable.
                let actual = unsafe { mb_charlen_len(text.as_ptr().cast(), limit as i32) };
                assert_eq!(actual, expected, "{input:x?} limit {limit}");
            }
            if input.contains(&0) {
                // SAFETY: The NUL before the guard terminates both reads.
                unsafe {
                    let expected = *counts.last().unwrap();
                    assert_eq!(mb_charlen(text.as_ptr().cast()), expected);
                    assert_eq!(mb_charlen_len(text.as_ptr().cast(), i32::MAX), expected);
                }
            }
        }
        // SAFETY: No borrowed span remains in use after releasing the mapping.
        assert_eq!(unsafe { libc::munmap(mapping, page_size * 2) }, 0);
    }

    /// Unicode pointer adapters respect a lower guard and an exact readable tail.
    #[test]
    #[cfg(unix)]
    fn unicode_pointer_adapters_stay_inside_readable_pages() {
        // SAFETY: sysconf reads the fixed process page size.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        assert!(page_size > 0);
        let page_size = page_size as usize;
        // SAFETY: Reserves three private pages unrelated to existing allocations.
        let mapping = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                page_size * 3,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(mapping, libc::MAP_FAILED);
        // SAFETY: The middle page belongs to this mapping; both outer pages stay protected.
        if unsafe {
            libc::mprotect(
                mapping.add(page_size),
                page_size,
                libc::PROT_READ | libc::PROT_WRITE,
            )
        } != 0
        {
            // SAFETY: Releases the complete mapping before reporting the failure.
            unsafe { libc::munmap(mapping, page_size * 3) };
            panic!("failed to make the input page writable");
        }
        for (input, offsets) in [
            (b"a".as_slice(), [0_usize].as_slice()),
            (b"\0", &[0]),
            ("漢".as_bytes(), &[0, 1, 2]),
            (b"e\xcc\x81", &[0, 1, 2]),
            ("क्‍ष".as_bytes(), &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]),
            (b"\xe2\0", &[0, 0]),
            (b"\x80", &[0]),
            (b"\xfd\xbf\xbf\xbf\xbf\xbf", &[0, 1, 2, 3, 4, 5]),
        ] {
            for padding in [0, page_size - input.len()] {
                // SAFETY: This span lies entirely inside the writable middle page.
                let text = unsafe {
                    std::slice::from_raw_parts_mut(
                        mapping.cast::<u8>().add(page_size + padding),
                        input.len(),
                    )
                };
                text.copy_from_slice(input);
                for (index, &expected) in offsets.iter().enumerate() {
                    // SAFETY: Both pointers share this immutable readable prefix, and
                    // the current sequence ends within the provided bytes.
                    let actual = unsafe {
                        utf_head_off(text.as_ptr().cast(), text.as_ptr().add(index).cast())
                    };
                    assert_eq!(actual as usize, expected, "{input:x?} byte {index}");
                    // SAFETY: The argument may be one-past this readable span;
                    // previous lookup reads only the preceding sequence and prefix.
                    unsafe {
                        let base = text.as_mut_ptr().cast();
                        assert_eq!(
                            mb_prevptr(base, base.add(index + 1)),
                            base.add(index - expected)
                        );
                    }
                }
            }
        }
        for (input, value, codepoint_len, cluster_len) in [
            (b"\0".as_slice(), 0, 0, Some(0)),
            ("漢".as_bytes(), 0x6f22, 3, None),
            (b"e\xcc\x81\0", 0x65, 1, Some(3)),
            (b"\xe2\0", 0xe2, 1, Some(1)),
            (b"\x80", 0x80, 1, Some(1)),
            (b"\xfd\xbf\xbf\xbf\xbf\xbf", i32::MAX, 6, None),
        ] {
            for padding in [0, page_size - input.len()] {
                // SAFETY: This initialized span stays inside the writable middle page.
                let text = unsafe {
                    std::slice::from_raw_parts_mut(
                        mapping.cast::<u8>().add(page_size + padding),
                        input.len(),
                    )
                };
                text.copy_from_slice(input);
                let base = text.as_ptr().cast();
                let mut cursor = base;
                // SAFETY: Each codepoint or its invalid continuation is readable.
                // Only terminated strings and invalid first bytes request cluster lookup.
                unsafe {
                    assert_eq!(mb_cptr2char_adv(&mut cursor), value, "{input:x?}");
                    assert_eq!(cursor, base.add(codepoint_len), "{input:x?}");
                    if let Some(len) = cluster_len {
                        cursor = base;
                        assert_eq!(mb_ptr2char_adv(&mut cursor), value, "{input:x?}");
                        assert_eq!(cursor, base.add(len), "{input:x?}");
                    }
                }
            }
        }
        // SAFETY: Raw ASCII needs only its first byte and does not inspect base.
        assert_eq!(unsafe { utf_head_off(std::ptr::null(), c"a".as_ptr()) }, 0);
        // SAFETY: No borrowed input is used after releasing all three pages.
        assert_eq!(unsafe { libc::munmap(mapping, page_size * 3) }, 0);
    }

    /// Bounded valid, malformed, and truncated inputs never read a following page.
    #[test]
    #[cfg(unix)]
    fn bounded_cluster_stops_before_an_inaccessible_page() {
        // SAFETY: sysconf reads the process's fixed page size.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        assert!(page_size > 0);
        let page_size = page_size as usize;
        // SAFETY: Creates two private pages without referring to existing memory.
        let mapping = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                page_size * 2,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(mapping, libc::MAP_FAILED);
        // SAFETY: The second page belongs exclusively to this mapping.
        let protected =
            unsafe { libc::mprotect(mapping.add(page_size), page_size, libc::PROT_NONE) };
        if protected != 0 {
            // SAFETY: Releases the complete mapping before reporting the failure.
            unsafe {
                libc::munmap(mapping, page_size * 2);
            }
            panic!("failed to protect the lookahead page");
        }
        for (input, first, len, cells, last_composing) in [
            (b"e\xcc\x81".as_slice(), Ok(u32::from(b'e')), 3, 1, Some(1)),
            (
                b"\xa9",
                Err(DecodeError::InvalidLeadingByte { byte: 0xa9 }),
                1,
                4,
                None,
            ),
            (
                b"\xf0",
                Err(DecodeError::IncompleteSequence {
                    required: 4,
                    available: 1,
                }),
                1,
                4,
                None,
            ),
            (b"e\xcc", Ok(u32::from(b'e')), 1, 1, None),
        ] {
            // SAFETY: This writable slice ends exactly at the protected page.
            let text = unsafe {
                std::slice::from_raw_parts_mut(
                    mapping.cast::<u8>().add(page_size - input.len()),
                    input.len(),
                )
            };
            text.copy_from_slice(input);
            // SAFETY: Both the counted input and any returned position stay
            // inside this writable span, which ends at the inaccessible page.
            unsafe {
                let expected = last_composing
                    .map_or(std::ptr::null(), |offset| text.as_ptr().add(offset).cast());
                assert_eq!(
                    utf_last_composing_char(text.as_ptr().cast(), text.len()),
                    expected
                );
                assert_eq!(
                    utf_has_composing_char(text.as_ptr().cast(), text.len()),
                    last_composing.is_some()
                );
                if let Some(offset) = last_composing {
                    assert!(utf_composinglike_pair(
                        text.as_ptr().cast(),
                        text.as_ptr().add(offset).cast()
                    ));
                }
            }
            let cluster = super::first_cluster(text).unwrap();
            assert_eq!(
                (
                    cluster.first.map(|decoded| decoded.value),
                    cluster.len,
                    cluster.cells
                ),
                (first, len, cells),
                "{input:x?}"
            );
        }
        // SAFETY: The second argument is ASCII, so the first pointer may refer
        // to the inaccessible page. The final writable byte remains in this mapping.
        unsafe {
            assert!(!utf_composinglike_pair(
                mapping.add(page_size).cast(),
                c"a".as_ptr()
            ));
            let mut state = 0x314;
            assert!(!utf_composinglike(
                mapping.add(page_size).cast(),
                c"a".as_ptr(),
                &mut state
            ));
            assert_eq!(state, 0x314);
            let last = mapping.cast::<u8>().add(page_size - 1);
            *last = 0xff;
            assert!(utf_composinglike_pair(last.cast(), c"\u{301}".as_ptr()));
            assert!(utf_composinglike_pair(c"\u{600}".as_ptr(), last.cast()));
        }
        // SAFETY: No borrowed input remains in use; release both mapped pages.
        assert_eq!(unsafe { libc::munmap(mapping, page_size * 2) }, 0);
    }
}
