//! Safe UTF-32/UTF-16 measurement, byte-index conversion, and codepoint boundaries.
//!
//! These operations preserve Neovim's handling of arbitrary bytes, including
//! legacy encodings, embedded NULs, and incomplete final sequences.

#![forbid(unsafe_code)]

use std::ops::Range;

use crate::decoding::DecodeError;
use crate::decoding::decode;
use crate::decoding::sequence_len;

/// Lengths of the same byte prefix in Neovim's character-index units.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UtfLengths {
    /// Number of codepoints, including malformed-byte fallbacks.
    pub utf32: usize,
    /// Number of UTF-16 units under Neovim's compatibility rules.
    pub utf16: usize,
}

/// Units used to interpret a character index.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IndexEncoding {
    /// Count values above 0xFFFF as two units, including legacy non-scalars.
    Utf16,
    /// Count each decoded value or malformed-byte fallback as one unit.
    Utf32,
}

/// An index exceeds the length available to the requested operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("index {index} exceeds length {len}")]
pub struct IndexOutOfBounds {
    /// Requested byte position, byte limit, or index in encoding units.
    pub index: usize,
    /// Available length in the same units as the requested index.
    pub len: usize,
}

/// Measures the first `byte_limit` bytes using Neovim's prefix rules.
///
/// Supply the complete input so a codepoint beginning inside the measured
/// prefix can be decoded using its remaining bytes. That codepoint counts
/// completely even when the limit falls inside its encoding.
///
/// Embedded NUL bytes count as ordinary codepoints. Malformed bytes count as
/// one codepoint and one UTF-16 unit each. If a malformed continuation lies
/// beyond the measured prefix, the final candidate sequence counts once.
/// A final incomplete sequence also counts once. Decoded legacy values above
/// 0xFFFF count as two UTF-16 units.
///
/// # Errors
///
/// Returns `IndexOutOfBounds` when `byte_limit` exceeds `input.len()`.
pub fn measure_prefix(input: &[u8], byte_limit: usize) -> Result<UtfLengths, IndexOutOfBounds> {
    if byte_limit > input.len() {
        return Err(IndexOutOfBounds {
            index: byte_limit,
            len: input.len(),
        });
    }

    let mut lengths = UtfLengths::default();
    let mut position = 0;
    while position < byte_limit {
        lengths.utf32 += 1;
        lengths.utf16 += 1;
        match decode(&input[position..]) {
            Ok(decoded) => {
                lengths.utf16 += usize::from(decoded.value > 0xffff);
                position += decoded.len;
            }
            Err(DecodeError::IncompleteSequence { .. }) => break,
            Err(DecodeError::InvalidContinuationByte { offset, .. })
                if offset >= byte_limit - position =>
            {
                break;
            }
            Err(_) => position += 1,
        }
    }
    Ok(lengths)
}

/// Converts an index within the first `byte_limit` bytes to a byte offset.
///
/// Supply the complete input so a final codepoint can extend beyond the
/// indexed prefix, using the same rounding rules as `measure_prefix`.
///
/// Zero maps to zero. An index inside a UTF-16 surrogate pair rounds forward
/// to the byte following the codepoint. Embedded NUL bytes count normally.
///
/// Malformed sequences consume one byte at a time. A final incomplete sequence
/// counts as one unit and advances by the width indicated by its leading byte.
/// The returned offset is clamped to `byte_limit`, including when the final
/// sequence is complete in `input` but crosses the indexed prefix. Decoded
/// legacy values above 0xFFFF occupy two UTF-16 units.
///
/// # Errors
///
/// Returns `IndexOutOfBounds` when `byte_limit` exceeds `input.len()` or
/// `index` exceeds the prefix's length in the requested encoding units.
pub fn byte_offset(
    input: &[u8],
    byte_limit: usize,
    index: usize,
    encoding: IndexEncoding,
) -> Result<usize, IndexOutOfBounds> {
    if byte_limit > input.len() {
        return Err(IndexOutOfBounds {
            index: byte_limit,
            len: input.len(),
        });
    }
    if index == 0 {
        return Ok(0);
    }

    let mut position = 0;
    let mut units = 0;
    while position < byte_limit {
        let len = match decode(&input[position..]) {
            Ok(decoded) => {
                units += usize::from(encoding == IndexEncoding::Utf16 && decoded.value > 0xffff);
                decoded.len
            }
            Err(DecodeError::IncompleteSequence { required, .. }) => required,
            Err(DecodeError::InvalidContinuationByte { offset, .. })
                if offset >= byte_limit - position =>
            {
                sequence_len(input[position]).expect("a continuation error has a valid lead")
            }
            Err(_) => 1,
        };
        units += 1;
        position += len;
        if units >= index {
            return Ok(position.min(byte_limit));
        }
    }
    Err(IndexOutOfBounds { index, len: units })
}

/// Returns the byte range containing the codepoint at `index`.
///
/// `index` must identify an existing byte. A position inside a multibyte
/// sequence returns that sequence's entire range. Combining marks remain
/// separate codepoints, and embedded NUL bytes occupy one byte.
///
/// Uses Neovim's decoder, including its legacy encodings of up to six bytes.
/// Malformed or truncated sequences return only the byte at `index`, matching
/// `utf_cp_bounds_len`. The slice bounds limit both backward and forward lookup.
///
/// # Errors
///
/// Returns `IndexOutOfBounds` when `index >= input.len()`.
pub fn codepoint_bounds(input: &[u8], index: usize) -> Result<Range<usize>, IndexOutOfBounds> {
    let byte = *input.get(index).ok_or(IndexOutOfBounds {
        index,
        len: input.len(),
    })?;
    let single_byte = index..index + 1;
    if byte.is_ascii() {
        return Ok(single_byte);
    }

    // A supported six-byte sequence can begin at most five bytes earlier.
    let search_start = index.saturating_sub(5);
    let Some(relative_start) = input[search_start..=index]
        .iter()
        .rposition(|&byte| byte & 0xc0 != 0x80)
    else {
        return Ok(single_byte);
    };
    let start = search_start + relative_start;
    match decode(&input[start..]) {
        Ok(decoded) if index < start + decoded.len => Ok(start..start + decoded.len),
        _ => Ok(single_byte),
    }
}

/// Compatibility checks against standard Rust text and native C fixtures.
#[cfg(test)]
mod tests {
    use super::IndexEncoding;
    use super::IndexOutOfBounds;
    use super::UtfLengths;
    use super::byte_offset;
    use super::codepoint_bounds;
    use super::measure_prefix;

    /// Uses standard character boundaries and UTF-16 lengths as independent oracles.
    #[test]
    fn standard_text_matches_rust_indices() {
        for text in ["", "ASCII", "e\u{301}", "A😀B", "界بِيَّ", "A\0B"] {
            let input = text.as_bytes();
            for limit in 0..=input.len() {
                let prefix = text
                    .char_indices()
                    .take_while(|&(offset, _)| offset < limit);
                let expected = UtfLengths {
                    utf32: prefix.clone().count(),
                    utf16: prefix.map(|(_, character)| character.len_utf16()).sum(),
                };
                assert_eq!(
                    measure_prefix(input, limit),
                    Ok(expected),
                    "{text:?}: {limit}"
                );
            }

            assert_eq!(
                byte_offset(input, input.len(), 0, IndexEncoding::Utf32),
                Ok(0)
            );
            assert_eq!(
                byte_offset(input, input.len(), 0, IndexEncoding::Utf16),
                Ok(0)
            );
            let mut utf32 = 0;
            let mut utf16 = 0;
            for (offset, character) in text.char_indices() {
                let end = offset + character.len_utf8();
                utf32 += 1;
                assert_eq!(
                    byte_offset(input, input.len(), utf32, IndexEncoding::Utf32),
                    Ok(end)
                );
                for unit in 1..=character.len_utf16() {
                    assert_eq!(
                        byte_offset(input, input.len(), utf16 + unit, IndexEncoding::Utf16),
                        Ok(end)
                    );
                }
                utf16 += character.len_utf16();
            }

            for (encoding, len) in [(IndexEncoding::Utf32, utf32), (IndexEncoding::Utf16, utf16)] {
                assert_eq!(
                    byte_offset(input, input.len(), len + 1, encoding),
                    Err(IndexOutOfBounds {
                        index: len + 1,
                        len
                    })
                );
            }
        }
    }

    /// Preserves prefix-limited offsets when complete or malformed tails follow.
    #[test]
    fn byte_offsets_respect_the_indexed_prefix() {
        let input = "A😀B".as_bytes();
        for limit in 2..=5 {
            assert_eq!(
                byte_offset(input, limit, 2, IndexEncoding::Utf32),
                Ok(limit)
            );
            for index in [2, 3] {
                assert_eq!(
                    byte_offset(input, limit, index, IndexEncoding::Utf16),
                    Ok(limit)
                );
            }
            assert_eq!(
                byte_offset(input, limit, 4, IndexEncoding::Utf16),
                Err(IndexOutOfBounds { index: 4, len: 3 })
            );
        }

        let input = &[b'X', 0xf0, 0x9f, 0x98, b'A'];
        for encoding in [IndexEncoding::Utf32, IndexEncoding::Utf16] {
            for limit in 2..input.len() {
                assert_eq!(byte_offset(input, limit, 2, encoding), Ok(limit));
                assert_eq!(
                    byte_offset(input, limit, 3, encoding),
                    Err(IndexOutOfBounds { index: 3, len: 2 })
                );
            }
            assert_eq!(byte_offset(input, input.len(), 2, encoding), Ok(2));
        }
    }

    /// Checks legacy, overlong, and surrogate values against the native counts.
    #[test]
    fn legacy_sequences_keep_native_unit_counts() {
        let cases: &[(&[u8], usize)] = &[
            (&[0xc0, 0x80], 1),
            (&[0xc1, 0xbf], 1),
            (&[0xed, 0xa0, 0x80], 1),
            (&[0xed, 0xbf, 0xbf], 1),
            (&[0xf0, 0x80, 0x80, 0x80], 1),
            (&[0xf4, 0x90, 0x80, 0x80], 2),
            (&[0xf8, 0x80, 0x80, 0x80, 0x80], 1),
            (&[0xf8, 0x88, 0x80, 0x80, 0x80], 2),
            (&[0xfc, 0x80, 0x80, 0x80, 0x80, 0x80], 1),
            (&[0xfd, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf], 2),
        ];
        for &(input, utf16) in cases {
            for limit in 1..=input.len() {
                assert_eq!(
                    measure_prefix(input, limit),
                    Ok(UtfLengths { utf32: 1, utf16 }),
                    "{input:x?}: {limit}"
                );
            }
            assert_eq!(
                byte_offset(input, input.len(), 1, IndexEncoding::Utf32),
                Ok(input.len())
            );
            for index in 1..=utf16 {
                assert_eq!(
                    byte_offset(input, input.len(), index, IndexEncoding::Utf16),
                    Ok(input.len())
                );
            }
        }
    }

    /// Preserves the native rule when a bad continuation is beyond the prefix.
    #[test]
    fn malformed_tail_changes_the_count_only_when_included() {
        let input = &[b'X', 0xf0, 0x9f, 0x98, b'A'];
        for limit in 2..input.len() {
            assert_eq!(
                measure_prefix(input, limit),
                Ok(UtfLengths { utf32: 2, utf16: 2 })
            );
        }
        assert_eq!(
            measure_prefix(input, input.len()),
            Ok(UtfLengths { utf32: 5, utf16: 5 })
        );
        for encoding in [IndexEncoding::Utf32, IndexEncoding::Utf16] {
            for index in 0..=input.len() {
                assert_eq!(byte_offset(input, input.len(), index, encoding), Ok(index));
            }
        }
    }

    /// Treats invalid leads and a malformed two-byte sequence as individual bytes.
    #[test]
    fn malformed_bytes_each_count_as_one_unit() {
        let input = &[0x80, 0xfe, 0xff, 0xc2, 0x7f];
        for limit in 0..=input.len() {
            assert_eq!(
                measure_prefix(input, limit),
                Ok(UtfLengths {
                    utf32: limit,
                    utf16: limit
                })
            );
        }
        for encoding in [IndexEncoding::Utf32, IndexEncoding::Utf16] {
            for index in 0..=input.len() {
                assert_eq!(byte_offset(input, input.len(), index, encoding), Ok(index));
            }
        }
    }

    /// Truncated final encodings retain unit counts and clamp their byte offsets.
    #[test]
    fn incomplete_sequences_keep_native_offsets() {
        for (first, required) in [(0xc2, 2), (0xe2, 3), (0xf0, 4), (0xf8, 5), (0xfc, 6)] {
            let mut bytes = [0x80; 6];
            bytes[0] = first;
            for available in 1..required {
                let input = &bytes[..available];
                for limit in 1..=available {
                    assert_eq!(
                        measure_prefix(input, limit),
                        Ok(UtfLengths { utf32: 1, utf16: 1 })
                    );
                }
                for encoding in [IndexEncoding::Utf32, IndexEncoding::Utf16] {
                    assert_eq!(byte_offset(input, input.len(), 1, encoding), Ok(available));
                    assert_eq!(
                        byte_offset(input, input.len(), 2, encoding),
                        Err(IndexOutOfBounds { index: 2, len: 1 })
                    );
                }
            }
        }
        let input = &[b'A', 0xe2, 0x82];
        assert_eq!(
            measure_prefix(input, input.len()),
            Ok(UtfLengths { utf32: 2, utf16: 2 })
        );
        for encoding in [IndexEncoding::Utf32, IndexEncoding::Utf16] {
            assert_eq!(byte_offset(input, input.len(), 2, encoding), Ok(3));
        }
    }

    /// Rejects unavailable byte prefixes and character indices with typed errors.
    #[test]
    fn out_of_bounds_indices_return_errors() {
        assert_eq!(measure_prefix(b"", 0), Ok(UtfLengths::default()));
        assert_eq!(
            measure_prefix(b"", 1),
            Err(IndexOutOfBounds { index: 1, len: 0 })
        );
        assert_eq!(
            measure_prefix(b"a", 2),
            Err(IndexOutOfBounds { index: 2, len: 1 })
        );
        for encoding in [IndexEncoding::Utf32, IndexEncoding::Utf16] {
            assert_eq!(
                byte_offset(b"a", 2, 0, encoding),
                Err(IndexOutOfBounds { index: 2, len: 1 })
            );
            assert_eq!(byte_offset(b"", 0, 0, encoding), Ok(0));
            assert_eq!(
                byte_offset(b"", 0, 1, encoding),
                Err(IndexOutOfBounds { index: 1, len: 0 })
            );
            assert_eq!(
                byte_offset(b"a", 1, usize::MAX, encoding),
                Err(IndexOutOfBounds {
                    index: usize::MAX,
                    len: 1
                })
            );
        }
    }

    /// Checks every byte against standard character boundaries, including NULs and marks.
    #[test]
    fn codepoint_bounds_match_standard_text() {
        for text in ["ASCII", "iÀiiⱠiⱠⱠ𐀀i", "e\u{301}", "界بِيَّ", "A\0😀B"] {
            for (start, character) in text.char_indices() {
                let end = start + character.len_utf8();
                for index in start..end {
                    assert_eq!(
                        codepoint_bounds(text.as_bytes(), index),
                        Ok(start..end),
                        "{text:?}: {index}"
                    );
                }
            }
        }
    }

    /// Preserves ranges for overlong encodings, surrogates, and five/six-byte sequences.
    #[test]
    fn codepoint_bounds_accept_legacy_sequences() {
        let cases: &[&[u8]] = &[
            &[0xc0, 0x80],
            &[0xe0, 0x80, 0xaf],
            &[0xed, 0xa0, 0x80],
            &[0xf4, 0x90, 0x80, 0x80],
            &[0xf8, 0x88, 0x80, 0x80, 0x80],
            &[0xfd, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf],
        ];
        for &input in cases {
            for index in 0..input.len() {
                assert_eq!(
                    codepoint_bounds(input, index),
                    Ok(0..input.len()),
                    "{input:x?}: {index}"
                );
            }
        }
    }

    /// Keeps malformed bytes separate and recovers at the next complete sequence.
    #[test]
    fn codepoint_bounds_recover_from_malformed_input() {
        let invalid: &[&[u8]] = &[
            &[0x80, 0xbf],
            &[0xfe, 0xff],
            &[0xc3, b'A'],
            &[0xe2, 0x82, b'A'],
            &[0xe2, b'A', 0x80],
            &[0xf0, 0x90, 0x80, 0],
        ];
        for &input in invalid {
            for index in 0..input.len() {
                assert_eq!(
                    codepoint_bounds(input, index),
                    Ok(index..index + 1),
                    "{input:x?}: {index}"
                );
            }
        }

        let input = &[b'A', 0xe2, 0x82, b'B', 0xc3, 0xa9, 0x80];
        let expected = [0..1, 1..2, 2..3, 3..4, 4..6, 4..6, 6..7];
        for (index, range) in expected.into_iter().enumerate() {
            assert_eq!(codepoint_bounds(input, index), Ok(range));
        }
    }

    /// Prevents either slice boundary from being crossed during lookup.
    #[test]
    fn codepoint_bounds_respect_slice_limits() {
        let cases: &[&[u8]] = &[
            &[0xc3, 0xa9],
            &[0xe2, 0xb1, 0xa0],
            &[0xf0, 0x90, 0x80, 0x80],
            &[0xf8, 0x88, 0x80, 0x80, 0x80],
            &[0xfc, 0x84, 0x80, 0x80, 0x80, 0x80],
        ];
        for &input in cases {
            for end in 1..input.len() {
                for index in 0..end {
                    assert_eq!(codepoint_bounds(&input[..end], index), Ok(index..index + 1));
                }
            }
            for start in 1..input.len() {
                let tail = &input[start..];
                for index in 0..tail.len() {
                    assert_eq!(codepoint_bounds(tail, index), Ok(index..index + 1));
                }
            }
        }
    }

    /// Rejects empty input, the end position, and indices that could overflow arithmetic.
    #[test]
    fn codepoint_bounds_reject_missing_bytes() {
        for input in [b"".as_slice(), b"abc".as_slice()] {
            for index in [input.len(), input.len() + 1, usize::MAX] {
                assert_eq!(
                    codepoint_bounds(input, index),
                    Err(IndexOutOfBounds {
                        index,
                        len: input.len(),
                    })
                );
            }
        }
    }

    /// Treats surplus continuation bytes independently after a complete legacy sequence.
    #[test]
    fn codepoint_bounds_handle_long_continuation_runs() {
        let mut input = vec![0x80; 8192];
        input[0] = 0xfc;
        assert_eq!(codepoint_bounds(&input, 5), Ok(0..6));
        for index in 6..input.len() {
            assert_eq!(codepoint_bounds(&input, index), Ok(index..index + 1));
        }
    }
}
