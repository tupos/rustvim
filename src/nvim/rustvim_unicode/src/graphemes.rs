//! Safe Neovim-compatible grapheme-prefix measurement.

#![forbid(unsafe_code)]

/// Stateful grapheme boundaries across successive character pairs.
pub mod state;

use std::ops::Range;

use unicode_segmentation::GraphemeCursor;
use unicode_segmentation::GraphemeIncomplete;
/// Unicode data version used by the grapheme scanner.
pub use unicode_segmentation::UNICODE_VERSION;

use crate::decoding::DecodeError;
use crate::decoding::DecodedCodepoint;
use crate::decoding::decode;
use crate::indexing::IndexOutOfBounds;
use crate::indexing::codepoint_bounds;

/// Returns whether a leading character combines with a preceding space.
///
/// Such characters need a space prefix when displayed on their own. Extended
/// grapheme rules include combining marks, spacing marks, and joiners. ASCII
/// always returns false.
pub fn combines_with_space(character: char) -> bool {
    !character.is_ascii() && !is_boundary(b" ", 1, character, u32::from)
}

/// Returns the byte length of the first cluster under Neovim's rules.
///
/// Empty input and a leading NUL return zero. ASCII bytes always start a new
/// cluster. Enable `arabic_ligatures` when Arabic shaping is active and terminal
/// bidi is disabled, so lam and the supported alef variants form one cluster.
///
/// Legacy encodings retain their original byte lengths. Values outside the
/// Unicode scalar range have the same grapheme properties as U+FFFD. After a
/// valid first codepoint, malformed bytes use their byte values for grapheme
/// decisions, matching Neovim's decoder fallback. An incomplete following
/// sequence ends the cluster without being included.
///
/// # Errors
///
/// Returns `DecodeError` when the first sequence is malformed or incomplete.
pub fn cluster_len(input: &[u8], arabic_ligatures: bool) -> Result<usize, DecodeError> {
    let Some(mut cluster) = Cluster::new(input, arabic_ligatures)? else {
        return Ok(0);
    };
    while cluster.extend(input) {}
    Ok(cluster.len())
}

/// Checks whether the first two codepoints combine without earlier context.
///
/// Raw ASCII starts a new cluster; malformed sequences use their first byte's
/// value and occupy one byte. Arabic joining follows arabic_ligatures.
/// The property provider identifies assigned values, matching utf8proc's
/// treatment of unassigned codepoints as Other.
///
/// This preserves null-state pair semantics: adjacent regional indicators join,
/// but an Indic linker does not join a consonant through the contextual GB9c rule.
pub fn has_composing_pair(
    input: &[u8],
    arabic_ligatures: bool,
    is_assigned: impl Fn(u32) -> bool,
) -> bool {
    let Some(&first_byte) = input.first() else {
        return false;
    };
    if first_byte == 0 {
        return false;
    }
    let first = decode(input).unwrap_or(DecodedCodepoint {
        value: u32::from(first_byte),
        len: 1,
    });
    let tail = &input[first.len..];
    if tail.first().is_none_or(|&byte| byte < 0x80) {
        return false;
    }
    let second = decode(tail).map_or(u32::from(tail[0]), |decoded| decoded.value);
    codepoints_combine(first.value, second, arabic_ligatures, is_assigned)
}

/// Checks two decoded values using null-state pair rules.
///
/// ASCII has its Unicode properties here, including CR/LF and Prepend joins.
/// Byte-oriented callers apply their raw-ASCII shortcut before calling this.
/// Legacy non-scalar values and unassigned values use Other properties.
pub fn codepoints_combine(
    first: u32,
    second: u32,
    arabic_ligatures: bool,
    is_assigned: impl Fn(u32) -> bool,
) -> bool {
    if arabic_combines(first, second, arabic_ligatures) {
        return true;
    }
    let character = |value| {
        if is_assigned(value) {
            grapheme_character(value)
        } else {
            '\u{fffd}'
        }
    };
    let first = character(first);
    let second = character(second);

    // Legacy mode omits contextual Indic joining. Extended mode supplies the
    // pair-local SpacingMark and Prepend rules, respecting control boundaries.
    !pair_boundary(first, second, false)
        || (!pair_boundary(first, second, true)
            && (!pair_boundary(' ', second, true) || !pair_boundary(first, 'a', true)))
}

/// Applies the editor's optional lam/alef ligature rule to decoded values.
pub(crate) fn arabic_combines(first: u32, second: u32, enabled: bool) -> bool {
    enabled && first == 0x0644 && matches!(second, 0x0622 | 0x0623 | 0x0625 | 0x0627)
}

/// Resolves one complete pair using legacy or extended grapheme rules.
fn pair_boundary(first: char, second: char, extended: bool) -> bool {
    let mut bytes = [0; 8];
    let before = first.encode_utf8(&mut bytes).len();
    let after = second.encode_utf8(&mut bytes[before..]).len();
    let text = std::str::from_utf8(&bytes[..before + after])
        .expect("both codepoints were encoded as UTF-8");
    GraphemeCursor::new(before, text.len(), extended)
        .is_boundary(text, 0)
        .expect("the complete pair supplies all earlier context")
}

/// Finds the last composing component of the first cluster.
///
/// Returns None when the input is empty, starts with NUL, or has no composing
/// component. Raw ASCII always starts a new cluster. Arabic lam/alef pairs
/// join when arabic_ligatures is enabled.
///
/// Malformed or incomplete sequences consume one byte and use that byte's
/// value for boundary decisions, including at the start of input. Legacy
/// encodings keep their source widths. The returned range stays within input.
/// The property provider identifies assigned codepoints: native utf8proc treats
/// unassigned values as Other even where Unicode reserves Control or emoji ranges.
pub fn last_composing_range(
    input: &[u8],
    arabic_ligatures: bool,
    is_assigned: impl Fn(u32) -> bool,
) -> Option<Range<usize>> {
    let &first = input.first()?;
    if first == 0 {
        return None;
    }
    let mut previous = decode(input).unwrap_or(DecodedCodepoint {
        value: u32::from(first),
        len: 1,
    });
    let character = |value| {
        if is_assigned(value) {
            grapheme_character(value)
        } else {
            '\u{fffd}'
        }
    };
    let mut end = previous.len;
    let mut utf8_len = character(previous.value).len_utf8();
    let mut last = None;
    while let Some(&byte) = input.get(end) {
        if byte < 0x80 {
            break;
        }
        let next = decode(&input[end..]).unwrap_or(DecodedCodepoint {
            value: u32::from(byte),
            len: 1,
        });
        let next_character = character(next.value);
        let arabic_pair = arabic_ligatures
            && previous.value == 0x0644
            && matches!(next.value, 0x0622 | 0x0623 | 0x0625 | 0x0627);
        if is_boundary_with(
            &input[..end],
            utf8_len,
            next_character,
            u32::from,
            &character,
        ) && !arabic_pair
        {
            break;
        }
        last = Some(end..end + next.len);
        end += next.len;
        utf8_len += next_character.len_utf8();
        previous = next;
    }
    last
}

/// Counts Neovim-compatible clusters whose first byte is before limit.
///
/// Stops at a raw NUL or the end of input. The limit applies to cluster starts:
/// a cluster starting before it counts even when the cluster ends beyond it.
/// Supply the remaining bytes of a codepoint cut by the limit when available.
/// Malformed or incomplete first sequences consume one byte, matching the
/// native recovery rule. Arabic joining follows the supplied shaping policy.
pub fn cluster_count(input: &[u8], limit: usize, arabic_ligatures: bool) -> usize {
    let mut position = 0;
    let mut count = 0;
    while position < limit.min(input.len()) && input[position] != 0 {
        position += cluster_len(&input[position..], arabic_ligatures).unwrap_or(1);
        count += 1;
    }
    count
}

/// Finds the byte distance back to the containing cluster's first byte.
///
/// ASCII, NUL, and malformed bytes return zero. Complete legacy encodings
/// retain their source lengths. The search stops at NUL or malformed preceding
/// bytes, and requests earlier Unicode context only when the local pair needs it.
///
/// # Errors
///
/// Returns IndexOutOfBounds when index does not identify a byte in input.
pub fn head_offset(
    input: &[u8],
    index: usize,
    arabic_ligatures: bool,
) -> Result<usize, IndexOutOfBounds> {
    let bounds = codepoint_bounds(input, index)?;
    if input[index].is_ascii() {
        return Ok(0);
    }
    let Ok(mut current) = decode(&input[bounds.start..bounds.end]) else {
        return Ok(0);
    };
    let input = &input[..bounds.end];
    let mut start = bounds.start;
    while start > 0 {
        if input[start - 1] == 0 {
            break;
        }
        let previous = codepoint_bounds(&input[..start], start - 1)
            .expect("the preceding prefix contains a byte");
        let Ok(decoded) = decode(&input[previous.start..start]) else {
            break;
        };
        if input[previous.start].is_ascii() {
            start = previous.start;
            break;
        }
        let arabic_pair = arabic_ligatures
            && decoded.value == 0x0644
            && matches!(current.value, 0x0622 | 0x0623 | 0x0625 | 0x0627);
        // Native lookbehind separates overlong CR/LF encodings. Raw ASCII
        // was handled above, so this only preserves the legacy encoding case.
        let legacy_crlf = decoded.value == 0x0d && current.value == 0x0a;
        if (legacy_crlf || breaks_without_context(decoded.value, current.value)) && !arabic_pair {
            break;
        }
        start = previous.start;
        current = decoded;
    }

    let mut position = start;
    while position < index {
        let len = cluster_len(&input[position..], arabic_ligatures)
            .expect("the backward search selected complete sequences");
        if position + len > index {
            return Ok(index - position);
        }
        position += len;
    }
    Ok(0)
}

/// Identifies boundaries that cannot be changed by earlier Unicode context.
///
/// The chunk starts at one instead of zero so the cursor requests missing
/// context rather than assuming the previous character begins the string.
/// A context request conservatively keeps the backward search going.
fn breaks_without_context(previous: u32, next: u32) -> bool {
    let mut bytes = [0; 8];
    let before = grapheme_character(previous).encode_utf8(&mut bytes).len();
    let after = grapheme_character(next)
        .encode_utf8(&mut bytes[before..])
        .len();
    let chunk = std::str::from_utf8(&bytes[..before + after])
        .expect("both codepoints were encoded as UTF-8");
    let mut cursor = GraphemeCursor::new(1 + before, 1 + before + after, true);
    matches!(cursor.is_boundary(chunk, 1), Ok(true))
}

/// Tracks a cluster while the C adapter makes one more candidate readable.
///
/// Keeping this state in safe Rust avoids rescanning the growing prefix and
/// lets the FFI adapter borrow only bytes it has established are readable.
#[derive(Debug)]
pub(crate) struct Cluster {
    /// Last accepted codepoint, including malformed-byte fallback values.
    previous: DecodedCodepoint,
    /// Accepted byte count in the original encoding.
    len: usize,
    /// Accepted byte count after canonical UTF-8 encoding.
    utf8_len: usize,
    /// Whether adjacent lam and alef codepoints may join.
    arabic_ligatures: bool,
}

impl Cluster {
    /// Starts a cluster, returning None for empty input or a leading NUL.
    ///
    /// Returns the decoder's error if the first sequence is invalid or incomplete.
    pub(crate) fn new(input: &[u8], arabic_ligatures: bool) -> Result<Option<Self>, DecodeError> {
        if input.first().is_none_or(|&byte| byte == 0) {
            return Ok(None);
        }
        let previous = decode(input)?;
        Ok(Some(Self {
            previous,
            len: previous.len,
            utf8_len: grapheme_character(previous.value).len_utf8(),
            arabic_ligatures,
        }))
    }

    /// Returns the accepted byte count in the original encoding.
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Includes the next candidate when it belongs to this cluster.
    ///
    /// Supply the unchanged accepted prefix followed by the next candidate.
    /// Missing or incomplete candidates leave the state unchanged and return false.
    pub(crate) fn extend(&mut self, input: &[u8]) -> bool {
        let Some(&byte) = input.get(self.len) else {
            return false;
        };
        if byte < 0x80 {
            return false;
        }
        let next = match decode(&input[self.len..]) {
            Ok(decoded) => decoded,
            Err(DecodeError::IncompleteSequence { .. }) => return false,
            Err(_) => DecodedCodepoint {
                value: u32::from(byte),
                len: 1,
            },
        };
        let character = grapheme_character(next.value);
        let arabic_pair = self.arabic_ligatures
            && self.previous.value == 0x0644
            && matches!(next.value, 0x0622 | 0x0623 | 0x0625 | 0x0627);
        if is_boundary(&input[..self.len], self.utf8_len, character, u32::from) && !arabic_pair {
            return false;
        }
        self.len += next.len;
        self.utf8_len += character.len_utf8();
        self.previous = next;
        true
    }
}

/// Maps legacy values to scalar values with matching grapheme properties.
pub(crate) fn grapheme_character(value: u32) -> char {
    char::from_u32(value).unwrap_or('\u{fffd}')
}

/// Resolves a boundary using canonical UTF-8 chunks backed by stack storage.
///
/// `prefix` is nonempty and contains accepted raw bytes. `utf8_len` is their length
/// after canonical encoding. Earlier chunks are decoded only when the Unicode
/// cursor requests context for emoji, regional indicators, or Indic conjuncts.
/// `invalid_value` selects byte fallback for legacy lengths or U+FFFD for display.
pub(crate) fn is_boundary(
    prefix: &[u8],
    utf8_len: usize,
    next: char,
    invalid_value: impl Fn(u8) -> u32,
) -> bool {
    is_boundary_with(prefix, utf8_len, next, invalid_value, grapheme_character)
}

/// Resolves a boundary using the caller's mapping to Unicode grapheme properties.
fn is_boundary_with(
    prefix: &[u8],
    utf8_len: usize,
    next: char,
    invalid_value: impl Fn(u8) -> u32,
    character: impl Fn(u32) -> char,
) -> bool {
    let previous = codepoint_bounds(prefix, prefix.len() - 1)
        .expect("the accepted prefix contains a previous byte");
    let previous_value = decode(&prefix[previous.start..]).map_or_else(
        |_| invalid_value(prefix[previous.start]),
        |decoded| decoded.value,
    );
    let mut bytes = [0; 8];
    let before_len = character(previous_value).encode_utf8(&mut bytes).len();
    let after_len = next.encode_utf8(&mut bytes[before_len..]).len();
    let chunk = std::str::from_utf8(&bytes[..before_len + after_len])
        .expect("both characters were encoded as UTF-8");
    let chunk_start = utf8_len - before_len;
    let mut cursor = GraphemeCursor::new(utf8_len, utf8_len + after_len, true);
    let mut context_end = previous.start;

    loop {
        match cursor.is_boundary(chunk, chunk_start) {
            Ok(boundary) => return boundary,
            Err(GraphemeIncomplete::PreContext(end)) => {
                let bounds = codepoint_bounds(&prefix[..context_end], context_end - 1)
                    .expect("requested context contains an earlier byte");
                let value = decode(&prefix[bounds.start..context_end]).map_or_else(
                    |_| invalid_value(prefix[bounds.start]),
                    |decoded| decoded.value,
                );
                let mut context_bytes = [0; 4];
                let context = character(value).encode_utf8(&mut context_bytes);
                cursor.provide_context(context, end - context.len());
                context_end = bounds.start;
            }
            Err(_) => unreachable!("the chunk contains both sides of the boundary"),
        }
    }
}

/// Checks Unicode clusters and Neovim's byte-stream compatibility rules.
#[cfg(test)]
mod tests {
    use super::Cluster;
    use super::breaks_without_context;
    use super::cluster_count;
    use super::cluster_len;
    use super::codepoints_combine;
    use super::combines_with_space;
    use super::has_composing_pair;
    use super::head_offset;
    use super::last_composing_range;
    use crate::decoding::DecodeError;
    use crate::indexing::IndexOutOfBounds;

    /// Decoded queries use Unicode ASCII properties and omit contextual joining.
    #[test]
    fn decoded_pairs_preserve_scalar_rules() {
        for (first, second, expected) in [
            (0x0d, 0x0a, true),
            (0x600, 0x61, true),
            (0x61, 0x62, false),
            (0x61, 0x301, true),
            (0x1f9d1, 0x200d, true),
            (0x200d, 0x1f33e, false),
            (0x1f1e6, 0x1f1fd, true),
            (0x94d, 0x915, false),
            (0xd800, 0x301, true),
            (u32::MAX, 0x301, true),
            (0x2065, 0x301, true),
        ] {
            assert_eq!(
                codepoints_combine(first, second, false, |value| value != 0x2065),
                expected,
                "{first:#x}, {second:#x}"
            );
        }
    }

    /// Pair queries keep ASCII shortcuts and omit context-sensitive Indic joining.
    #[test]
    fn composing_pairs_follow_null_state_rules() {
        for (text, expected) in [
            ("", false),
            ("\0\u{301}", false),
            ("a", false),
            ("ab", false),
            ("e\u{301}\u{308}", true),
            ("क\u{93e}", true),
            ("\u{600}a", false),
            ("\u{600}漢", true),
            ("\u{600}\u{85}", false),
            ("\u{85}\u{93e}", false),
            ("\r\n", false),
            ("क्ष", true),
            ("\u{94d}क", false),
            ("\u{11a3a}क", false),
            ("🧑\u{200d}🌾", true),
            ("\u{200d}🌾", false),
            ("🇦🇽🇦", true),
            ("각", true),
        ] {
            assert_eq!(
                has_composing_pair(text.as_bytes(), false, |_| true),
                expected,
                "{text:?}"
            );
        }
    }

    /// Invalid bytes, legacy widths, and unassigned values retain native pair behavior.
    #[test]
    fn composing_pairs_preserve_native_recovery() {
        for (input, expected) in [
            (b"\xff\xcc\x81".as_slice(), true),
            (b"\xd8\x80\xe2", true),
            (b"\xe2\x82", false),
            (b"e\xcc", false),
            (b"\xc0\x80\xcc\x81", false),
            (b"\xd8\x80\xc1\xa1", true),
            (b"\xc0\x8d\xc0\x8a", true),
            (b"\xed\xa0\x80\xcc\x81", true),
            (b"\xfd\xbf\xbf\xbf\xbf\xbf\xcc\x81", true),
            ("\u{2065}\u{301}".as_bytes(), true),
        ] {
            assert_eq!(
                has_composing_pair(input, false, |value| value != 0x2065),
                expected,
                "{input:x?}"
            );
        }
    }

    /// Arabic pairs depend on shaping and retain the supported alef variants.
    #[test]
    fn composing_pairs_follow_arabic_shaping() {
        for alef in ['\u{622}', '\u{623}', '\u{625}', '\u{627}'] {
            let text = format!("ل{alef}");
            assert!(!has_composing_pair(text.as_bytes(), false, |_| true));
            assert!(has_composing_pair(text.as_bytes(), true, |_| true));
            let text = format!("ب{alef}");
            assert!(!has_composing_pair(text.as_bytes(), true, |_| true));
        }
    }

    /// Selects only the last component of the first cluster under Neovim's rules.
    #[test]
    fn last_composing_range_follows_cluster_boundaries() {
        for (text, expected) in [
            ("", None),
            ("abc", None),
            ("\0\u{301}", None),
            ("\r\n", None),
            ("\u{600}a", None),
            ("e\u{301}x", Some(1..3)),
            ("β\u{308}\u{333}:β", Some(4..6)),
            ("\u{301}\u{308}x", Some(2..4)),
            ("🇦🇽🇦🇽", Some(4..8)),
            ("🧑\u{200d}🌾!", Some(7..11)),
            ("🧑\u{301}\u{200d}🌾!", Some(9..13)),
            ("क्षx", Some(6..9)),
            ("\u{94d}\u{93c}कx", Some(6..9)),
            ("각x", Some(6..9)),
            ("e\u{301}\0\u{308}", Some(1..3)),
        ] {
            assert_eq!(
                last_composing_range(text.as_bytes(), false, |_| true),
                expected,
                "{text:?}"
            );
        }
    }

    /// Invalid bytes retain their byte values and legacy sequences retain their widths.
    #[test]
    fn last_composing_range_preserves_native_bytes() {
        for (input, expected) in [
            (b"\xff\xcc\x81!".as_slice(), Some(1..3)),
            (b"\xa9\xe2\x80\x8d\xf0\x9f\x98\x80", Some(4..8)),
            (b"\xd8\x80\xff", Some(2..3)),
            (b"\xd8\x80\xe2", Some(2..3)),
            (b"\xe2\x82", None),
            (b"e\xcc", None),
            (b"\xc0\x80\xcc\x81", None),
            (b"\xc1\xa1\xcc\x81", Some(2..4)),
            (b"\xc0\x8d\xc0\x8a", Some(2..4)),
            (b"\xed\xa0\x80\xcc\x81", Some(3..5)),
            (b"\xfd\xbf\xbf\xbf\xbf\xbf\xcc\x81", Some(6..8)),
        ] {
            assert_eq!(
                last_composing_range(input, false, |_| true),
                expected,
                "{input:x?}"
            );
        }
    }

    /// Arabic shaping applies only to the supported lam/alef pairs.
    #[test]
    fn last_composing_range_obeys_arabic_shaping() {
        for alef in ['\u{622}', '\u{623}', '\u{625}', '\u{627}'] {
            let text = format!("ل{alef}x");
            assert_eq!(last_composing_range(text.as_bytes(), false, |_| true), None);
            assert_eq!(
                last_composing_range(text.as_bytes(), true, |_| true),
                Some(2..4)
            );
            let text = format!("ب{alef}x");
            assert_eq!(last_composing_range(text.as_bytes(), true, |_| true), None);
        }
    }

    /// Unassigned native values use Other instead of reserved Control or emoji properties.
    #[test]
    fn last_composing_range_uses_supplied_assignment_properties() {
        for (text, expected) in [
            ("\u{2065}\u{301}x", 3..5),
            ("\u{1f02c}\u{200d}🌾", 4..7),
            ("\u{600}\u{2065}\u{301}", 5..7),
        ] {
            assert_eq!(
                last_composing_range(text.as_bytes(), false, |value| {
                    !matches!(value, 0x2065 | 0x1f02c)
                }),
                Some(expected),
                "{text:?}"
            );
        }
    }

    /// Long clusters preserve source offsets without a glyph-storage limit.
    #[test]
    fn last_composing_range_has_no_cluster_size_limit() {
        let text = format!("🧑{}\u{200d}🌾!", "\u{301}".repeat(1024));
        let end = text.len() - 1;
        assert_eq!(
            last_composing_range(text.as_bytes(), false, |_| true),
            Some(end - 4..end)
        );
    }

    /// Leading-space decisions follow grapheme boundaries for marks, joiners, and bases.
    #[test]
    fn space_combining_uses_extended_grapheme_rules() {
        for (character, expected) in [
            ('\0', false),
            ('a', false),
            ('\u{7f}', false),
            ('\u{85}', false),
            ('\u{ad}', false),
            ('\u{301}', true),
            ('\u{20dd}', true),
            ('\u{93e}', true),
            ('\u{200c}', true),
            ('\u{200d}', true),
            ('\u{fe0f}', true),
            ('\u{1f3fb}', true),
            ('\u{600}', false),
            ('क', false),
            ('😀', false),
            ('\u{fffd}', false),
        ] {
            assert_eq!(combines_with_space(character), expected, "{character:?}");
        }
    }

    /// Counts cluster starts correctly at every byte limit, including inside a codepoint.
    #[test]
    fn cluster_counts_match_known_boundaries() {
        for (text, starts) in [
            ("", [].as_slice()),
            ("abc", [0_usize, 1, 2].as_slice()),
            ("e\u{301}漢", &[0, 3]),
            ("🧑‍🌾!", &[0, 11]),
            ("🇦🇽🇦", &[0, 8]),
            ("क्षx", &[0, 9]),
            ("\u{94d}\u{93c}कx", &[0, 9]),
            ("각x", &[0, 9]),
            ("\u{600}a", &[0, 2]),
            ("\r\n", &[0, 1]),
        ] {
            assert_eq!(
                cluster_count(text.as_bytes(), usize::MAX, false),
                starts.len()
            );
            for limit in 0..=text.len() + 1 {
                let expected = starts.iter().filter(|&&start| start < limit).count();
                assert_eq!(
                    cluster_count(text.as_bytes(), limit, false),
                    expected,
                    "{text:?} limit {limit}"
                );
            }
        }
    }

    /// Preserves NUL termination, malformed-byte fallback, and legacy sequence lengths.
    #[test]
    fn cluster_counts_preserve_native_recovery() {
        for (input, starts) in [
            (b"\0ignored".as_slice(), [].as_slice()),
            (b"e\0\xcc\x81", [0_usize].as_slice()),
            (b"\xff\xcc\x81", &[0, 1]),
            (b"\xd8\x80\xff\0", &[0]),
            (b"\xd8\x80\xe2\0", &[0]),
            (b"\xf0\x9f\0", &[0, 1]),
            (b"\xc0\x80\xcc\x81", &[0, 2]),
            (b"\xc1\xa1\xcc\x81", &[0]),
            (b"\xed\xa0\x80\xcc\x81", &[0]),
            (b"\xfd\xbf\xbf\xbf\xbf\xbf\xcc\x81", &[0]),
        ] {
            assert_eq!(cluster_count(input, usize::MAX, false), starts.len());
            for limit in 0..=input.len() + 1 {
                let expected = starts.iter().filter(|&&start| start < limit).count();
                assert_eq!(
                    cluster_count(input, limit, false),
                    expected,
                    "{input:x?} limit {limit}"
                );
            }
        }
    }

    /// Lam/alef joining changes counts only when Arabic shaping is requested.
    #[test]
    fn cluster_counts_follow_arabic_shaping() {
        let input = "لاَx".as_bytes();
        for (enabled, starts) in [
            (false, [0_usize, 2, 6].as_slice()),
            (true, [0, 6].as_slice()),
        ] {
            for limit in 0..=input.len() + 1 {
                let expected = starts.iter().filter(|&&start| start < limit).count();
                assert_eq!(
                    cluster_count(input, limit, enabled),
                    expected,
                    "limit {limit}, Arabic {enabled}"
                );
            }
        }
    }

    /// Unterminated slices remain usable and incomplete first sequences recover byte by byte.
    #[test]
    fn cluster_counts_accept_exact_slices() {
        let input = "😀".as_bytes();
        for available in 0..input.len() {
            assert_eq!(
                cluster_count(&input[..available], usize::MAX, false),
                available
            );
        }
        assert_eq!(cluster_count(input, usize::MAX, false), 1);
    }

    /// Long composing sequences remain one cluster without a display-size cap.
    #[test]
    fn cluster_counts_do_not_truncate_long_clusters() {
        let input = format!("e{}x", "\u{301}".repeat(4096));
        assert_eq!(cluster_count(input.as_bytes(), input.len() - 1, false), 1);
        assert_eq!(cluster_count(input.as_bytes(), usize::MAX, false), 2);
    }

    /// Every byte position agrees with native combining, emoji, Indic, and Hangul clusters.
    #[test]
    fn head_offsets_match_native_clusters() {
        for (text, lengths) in [
            ("e\u{301}漢", [3_usize, 3].as_slice()),
            ("🧑‍🌾!", &[11, 1]),
            ("🇦🇽🇦", &[8, 4]),
            ("क्ष", &[9]),
            ("\u{94d}\u{93c}क", &[9]),
            ("a\u{94d}क", &[7]),
            ("각x", &[9, 1]),
            ("سلام", &[2, 4, 2]),
        ] {
            let mut start = 0;
            for &len in lengths {
                for index in start..start + len {
                    assert_eq!(
                        head_offset(text.as_bytes(), index, true),
                        Ok(index - start),
                        "{text:?} byte {index}"
                    );
                }
                start += len;
            }
            assert_eq!(start, text.len());
        }
    }

    /// NULs, malformed bytes, and legacy controls retain their native recovery boundaries.
    #[test]
    fn head_offsets_preserve_native_recovery() {
        for (input, offsets) in [
            (b"\xffe\xcc\x81".as_slice(), [0_usize, 0, 1, 2].as_slice()),
            (b"a\0\xcc\x81", &[0, 0, 0, 1]),
            (b"\xff\xcc\x81", &[0, 0, 1]),
            (b"\xe2\x82\0", &[0, 0, 0]),
            (b"\x80\x80", &[0, 0]),
            (b"\xc0\x80\xcc\x81", &[0, 1, 0, 1]),
            (b"\xc0\x8d\xc0\x8a", &[0, 1, 0, 1]),
        ] {
            for (index, &offset) in offsets.iter().enumerate() {
                assert_eq!(head_offset(input, index, false), Ok(offset), "{input:x?}");
            }
        }
    }

    /// Overlong encodings, surrogates, and six-byte values retain original byte offsets.
    #[test]
    fn head_offsets_preserve_legacy_lengths() {
        for input in [
            b"\xf0\x80\x83\xa9\xcc\x81".as_slice(),
            b"\xed\xa0\x80\xcc\x81",
            b"\xfd\xbf\xbf\xbf\xbf\xbf\xcc\x81",
            b"\xc1\xa1\xcc\x81",
        ] {
            for index in 0..input.len() {
                assert_eq!(head_offset(input, index, false), Ok(index), "{input:x?}");
            }
        }
    }

    /// Lam and alef join only when the supplied shaping policy permits it.
    #[test]
    fn head_offsets_follow_arabic_shaping() {
        let input = "لا".as_bytes();
        for enabled in [false, true] {
            for index in 0..input.len() {
                let expected = if enabled { index } else { index % 2 };
                assert_eq!(head_offset(input, index, enabled), Ok(expected));
            }
        }
    }

    /// Missing positions return a structured error before accessing the input.
    #[test]
    fn head_offsets_reject_missing_bytes() {
        for (input, index) in [(b"".as_slice(), 0), (b"a", 1), (b"a", usize::MAX)] {
            assert_eq!(
                head_offset(input, index, false),
                Err(IndexOutOfBounds {
                    index,
                    len: input.len(),
                })
            );
        }
    }

    /// The local probe stops at certain boundaries and retains contextual candidates.
    #[test]
    fn local_boundary_probe_does_not_assume_missing_context() {
        for (previous, next) in [
            (0x1f1e6, 0x1f1fd),
            (0x200d, 0x1f600),
            (0x94d, 0x915),
            (0x600, 0x1f600),
        ] {
            assert!(!breaks_without_context(previous, next));
        }
        assert!(breaks_without_context(0x6f22, 0x5b57));
        assert!(breaks_without_context(0x85, 0x301));
    }

    /// Covers combining marks, emoji, flags, Indic conjuncts, and Hangul.
    #[test]
    fn standard_clusters_match_known_boundaries() {
        assert_eq!(unicode_segmentation::UNICODE_VERSION, (18, 0, 0));
        for (text, first) in [
            ("e\u{301}x", "e\u{301}"),
            ("🧑‍🌾!", "🧑‍🌾"),
            ("🏳️‍⚧️!", "🏳️‍⚧️"),
            ("👨‍👩‍👧‍👦!", "👨‍👩‍👧‍👦"),
            ("🇦🇽🇦", "🇦🇽"),
            ("🇦!", "🇦"),
            ("क्षx", "क्ष"),
            ("क्‍षx", "क्‍ष"),
            ("각x", "각"),
        ] {
            assert_eq!(
                cluster_len(text.as_bytes(), false),
                Ok(first.len()),
                "{text:?}"
            );
        }
    }

    /// Unicode 18 GB9c joins linker-led consonants without a preceding consonant.
    #[test]
    fn indic_linkers_join_without_a_preceding_consonant() {
        for (text, first) in [
            ("\u{94d}\u{915}x", "\u{94d}\u{915}"),
            ("\u{94d}\u{93c}\u{915}x", "\u{94d}\u{93c}\u{915}"),
            ("a\u{94d}\u{915}x", "a\u{94d}\u{915}"),
            ("\u{93c}\u{915}x", "\u{93c}"),
        ] {
            assert_eq!(
                cluster_len(text.as_bytes(), false),
                Ok(first.len()),
                "{text:?}"
            );
        }

        let input = "\u{94d}\u{915}".as_bytes();
        let linker_len = "\u{94d}".len();
        for limit in linker_len..input.len() {
            assert_eq!(cluster_len(&input[..limit], false), Ok(linker_len));
        }
    }

    /// Keeps ASCII boundaries even where standard grapheme rules would join.
    #[test]
    fn ascii_always_starts_a_cluster() {
        assert_eq!(cluster_len(b"\r\n", false), Ok(1));
        assert_eq!(cluster_len("\u{600}a".as_bytes(), false), Ok(2));
        assert_eq!(cluster_len("\u{600}\u{80}".as_bytes(), false), Ok(2));
        assert_eq!(cluster_len("a\u{301}b".as_bytes(), false), Ok(3));
    }

    /// Applies lam-alef joining only when requested and only to adjacent codepoints.
    #[test]
    fn arabic_ligatures_follow_the_explicit_setting() {
        for alef in ['\u{622}', '\u{623}', '\u{625}', '\u{627}'] {
            let text = format!("ل{alef}َx");
            assert_eq!(cluster_len(text.as_bytes(), true), Ok(6));
            assert_eq!(cluster_len(text.as_bytes(), false), Ok(2));
        }
        assert_eq!(cluster_len("لَا".as_bytes(), true), Ok(4));
    }

    /// Preserves raw byte counts when canonical UTF-8 has a different length.
    #[test]
    fn legacy_encodings_keep_their_original_widths() {
        let cases: &[(&[u8], usize)] = &[
            (&[0xc0, 0x80, 0xcc, 0x81], 2),
            (&[0xc1, 0xa1, 0xcc, 0x81], 4),
            (&[0xed, 0xa0, 0x80, 0xcc, 0x81], 5),
            (&[0xf4, 0x90, 0x80, 0x80, 0xcc, 0x81], 6),
            (&[0xf8, 0x88, 0x80, 0x80, 0x80, 0xcc, 0x81], 7),
            (&[0xfd, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf, 0xcc, 0x81], 8),
        ];
        for &(input, expected) in cases {
            assert_eq!(cluster_len(input, false), Ok(expected), "{input:x?}");
        }
    }

    /// Retains native fallback values for malformed bytes following a valid codepoint.
    #[test]
    fn malformed_tails_keep_native_grapheme_decisions() {
        assert_eq!(cluster_len(b"a\xff", false), Ok(1));
        assert_eq!(cluster_len(b"\xd8\x80\xff", false), Ok(3));
        let copyright_emoji = b"\xd8\x80\xa9\xe2\x80\x8d\xf0\x9f\x98\x80";
        assert_eq!(cluster_len(copyright_emoji, false), Ok(10));
    }

    /// Distinguishes malformed first sequences from a valid cluster prefix.
    #[test]
    fn invalid_first_sequences_return_errors() {
        assert_eq!(
            cluster_len(&[0x80], false),
            Err(DecodeError::InvalidLeadingByte { byte: 0x80 })
        );
        assert_eq!(
            cluster_len(&[0xe2, b'A'], false),
            Err(DecodeError::InvalidContinuationByte {
                offset: 1,
                byte: b'A'
            })
        );
        let input = "😀".as_bytes();
        for available in 1..input.len() {
            assert_eq!(
                cluster_len(&input[..available], false),
                Err(DecodeError::IncompleteSequence {
                    required: 4,
                    available
                })
            );
        }
    }

    /// Stops before a partial following sequence and respects empty/NUL input.
    #[test]
    fn slice_limits_and_nuls_bound_the_cluster() {
        assert_eq!(cluster_len(b"", false), Ok(0));
        assert_eq!(cluster_len(b"\0later", false), Ok(0));
        assert_eq!(cluster_len(b"a\0\xcc\x81", false), Ok(1));
        let input = "e\u{301}x".as_bytes();
        for (limit, expected) in [0, 1, 1, 3, 3].into_iter().enumerate() {
            assert_eq!(cluster_len(&input[..limit], false), Ok(expected));
        }
    }

    /// Skips every combining mark rather than imposing a display-size limit.
    #[test]
    fn long_combining_sequences_are_not_truncated() {
        let text = format!("e{}x", "\u{301}".repeat(4096));
        assert_eq!(cluster_len(text.as_bytes(), false), Ok(text.len() - 1));
    }

    /// Supplies earlier Unicode context across long emoji and Indic sequences.
    #[test]
    fn contextual_rules_handle_long_prefixes() {
        for text in [
            format!("😀{}\u{200d}😀!", "\u{301}".repeat(1024)),
            format!("क{}्ष!", "\u{93c}".repeat(1024)),
        ] {
            assert_eq!(cluster_len(text.as_bytes(), false), Ok(text.len() - 1));
        }
    }

    /// Resumes a cluster after the next candidate becomes fully readable.
    #[test]
    fn incremental_scanning_preserves_context() {
        let input = "🧑‍🌾x".as_bytes();
        let mut cluster = Cluster::new(&input[..4], false).unwrap().unwrap();
        assert_eq!(cluster.len(), 4);
        assert!(!cluster.extend(&input[..5]));
        assert_eq!(cluster.len(), 4);
        assert!(cluster.extend(&input[..7]));
        assert!(cluster.extend(&input[..11]));
        assert!(!cluster.extend(input));
        assert_eq!(cluster.len(), 11);
    }
}
