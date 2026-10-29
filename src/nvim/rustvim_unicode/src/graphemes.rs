//! Safe Neovim-compatible grapheme-prefix measurement.

#![forbid(unsafe_code)]

use unicode_segmentation::GraphemeCursor;
use unicode_segmentation::GraphemeIncomplete;
/// Unicode data version used by the grapheme scanner.
pub use unicode_segmentation::UNICODE_VERSION;

use crate::decoding::DecodeError;
use crate::decoding::DecodedCodepoint;
use crate::decoding::decode;
use crate::indexing::codepoint_bounds;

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
    let previous = codepoint_bounds(prefix, prefix.len() - 1)
        .expect("the accepted prefix contains a previous byte");
    let previous_value = decode(&prefix[previous.start..]).map_or_else(
        |_| invalid_value(prefix[previous.start]),
        |decoded| decoded.value,
    );
    let mut bytes = [0; 8];
    let before_len = grapheme_character(previous_value)
        .encode_utf8(&mut bytes)
        .len();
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
                let context = grapheme_character(value).encode_utf8(&mut context_bytes);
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
    use super::cluster_len;
    use crate::decoding::DecodeError;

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
