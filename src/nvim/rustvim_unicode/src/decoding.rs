//! Safe decoding of Neovim-compatible UTF-8 byte sequences.

#![forbid(unsafe_code)]

/// A decoded value and its consumed byte count.
///
/// Keeping both together lets callers inspect a codepoint and advance the
/// input without decoding it twice. Legacy Neovim sequences can represent
/// values outside the Unicode scalar range, so the value is a u32, not char.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DecodedCodepoint {
    /// Decoded integer value, including supported legacy representations.
    pub value: u32,
    /// Number of bytes consumed by this codepoint, between one and six.
    pub len: usize,
}

/// Describes why the first byte sequence could not be decoded.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum DecodeError {
    /// No leading byte is available.
    #[error("no input byte is available")]
    EmptyInput,
    /// The first byte cannot start a supported sequence.
    #[error("invalid leading byte {byte:#04x}")]
    InvalidLeadingByte {
        /// Invalid byte at input offset zero.
        byte: u8,
    },
    /// A byte within the sequence lacks the continuation prefix.
    #[error("invalid continuation byte {byte:#04x} at offset {offset}")]
    InvalidContinuationByte {
        /// Zero-based offset of the invalid byte.
        offset: usize,
        /// Invalid continuation byte.
        byte: u8,
    },
    /// The available prefix is valid but needs more bytes.
    #[error("incomplete sequence: need {required} bytes, have {available}")]
    IncompleteSequence {
        /// Total number of bytes required by the leading byte.
        required: usize,
        /// Number of bytes currently available.
        available: usize,
    },
}

/// Returns the width indicated by a supported leading byte.
///
/// ASCII, including NUL, occupies one byte. Neovim's legacy leading bytes
/// 0xC0 through 0xFD select widths two through six. Continuation bytes and
/// 0xFE/0xFF return InvalidLeadingByte.
pub const fn sequence_len(first: u8) -> Result<usize, DecodeError> {
    match first {
        0x00..=0x7f => Ok(1),
        0xc0..=0xdf => Ok(2),
        0xe0..=0xef => Ok(3),
        0xf0..=0xf7 => Ok(4),
        0xf8..=0xfb => Ok(5),
        0xfc..=0xfd => Ok(6),
        _ => Err(DecodeError::InvalidLeadingByte { byte: first }),
    }
}

/// Decodes the first sequence and returns its value and byte count.
///
/// Overlong encodings, surrogates, and extended codepoints remain supported
/// for Neovim compatibility. NUL is a successful one-byte value. Empty input,
/// invalid bytes, and incomplete sequences return structured errors.
///
/// Available continuation bytes are checked before reporting truncation, so
/// a malformed prefix is distinguishable from one that only needs more data.
/// Bytes after the first complete sequence are ignored.
pub fn decode(input: &[u8]) -> Result<DecodedCodepoint, DecodeError> {
    let (&first, remaining) = input.split_first().ok_or(DecodeError::EmptyInput)?;
    decode_after_first(first, remaining.iter().copied())
}

/// Completes one sequence after reading its leading byte.
/// Stops at the first invalid continuation or after the sequence's last byte.
///
/// # Errors
///
/// Returns an error for an invalid leading byte, invalid continuation, or
/// incomplete sequence.
pub fn decode_after_first(
    first: u8,
    mut remaining: impl Iterator<Item = u8>,
) -> Result<DecodedCodepoint, DecodeError> {
    let len = sequence_len(first)?;
    let mut value = u32::from(first & (u8::MAX >> len));

    for offset in 1..len {
        let byte = remaining.next().ok_or(DecodeError::IncompleteSequence {
            required: len,
            available: offset,
        })?;
        if byte & 0xc0 != 0x80 {
            return Err(DecodeError::InvalidContinuationByte { offset, byte });
        }
        value = (value << 6) | u32::from(byte & 0x3f);
    }

    Ok(DecodedCodepoint { value, len })
}

/// Validates every byte as part of a complete Neovim-compatible sequence.
///
/// This checks byte structure, including legacy five/six-byte encodings,
/// overlong encodings, surrogates, and values above the Unicode scalar range.
/// Embedded NUL bytes are ordinary one-byte codepoints. Empty input is valid.
///
/// # Errors
///
/// Returns the decoder's error for the first failing sequence. Continuation
/// offsets are relative to that sequence's leading byte.
pub fn validate(mut input: &[u8]) -> Result<(), DecodeError> {
    while !input.is_empty() {
        let decoded = decode(input)?;
        input = &input[decoded.len..];
    }
    Ok(())
}

/// Checks successful decoding and structured failures for arbitrary bytes.
#[cfg(test)]
mod tests {
    use super::DecodeError;
    use super::DecodedCodepoint;
    use super::decode;
    use super::sequence_len;
    use super::validate;

    /// Checks every Unicode scalar using independently encoded standard text.
    #[test]
    fn unicode_scalars_match_standard_utf8() {
        for value in 0..=0x10_ffff {
            let Some(character) = char::from_u32(value) else {
                continue;
            };
            let mut bytes = [b'!'; 7];
            let len = character.encode_utf8(&mut bytes).len();

            assert_eq!(decode(&bytes), Ok(DecodedCodepoint { value, len }));
        }
    }

    /// Checks overlong encodings, surrogates, and extended C-compatible values.
    #[test]
    fn legacy_sequences_match_c_fixtures() {
        let cases: &[(&[u8], u32)] = &[
            (&[0xc0, 0x80], 0),
            (&[0xc1, 0xbf], 0x7f),
            (&[0xe0, 0x80, 0x80], 0),
            (&[0xe0, 0x80, 0xaf], 0x2f),
            (&[0xed, 0xa0, 0x80], 0xd800),
            (&[0xed, 0xbf, 0xbf], 0xdfff),
            (&[0xf0, 0x80, 0x80, 0x80], 0),
            (&[0xf4, 0x90, 0x80, 0x80], 0x11_0000),
            (&[0xf5, 0x80, 0x80, 0x80], 0x14_0000),
            (&[0xf6, 0x80, 0x80, 0x80], 0x18_0000),
            (&[0xf7, 0xbf, 0xbf, 0xbf], 0x1f_ffff),
            (&[0xf8, 0x80, 0x80, 0x80, 0x80], 0),
            (&[0xf8, 0x88, 0x80, 0x80, 0x80], 0x20_0000),
            (&[0xf9, 0x80, 0x80, 0x80, 0x80], 0x100_0000),
            (&[0xfa, 0x80, 0x80, 0x80, 0x80], 0x200_0000),
            (&[0xfb, 0xbf, 0xbf, 0xbf, 0xbf], 0x3ff_ffff),
            (&[0xfc, 0x80, 0x80, 0x80, 0x80, 0x80], 0),
            (&[0xfc, 0x84, 0x80, 0x80, 0x80, 0x80], 0x400_0000),
            (&[0xfd, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf], 0x7fff_ffff),
        ];

        for &(input, value) in cases {
            let len = input.len();
            assert_eq!(
                decode(input),
                Ok(DecodedCodepoint { value, len }),
                "{input:x?}"
            );
        }
    }

    /// Checks every illegal leading byte, with and without a following byte.
    #[test]
    fn invalid_leading_bytes_are_errors() {
        for first in (0x80..=0xbf).chain([0xfe, 0xff]) {
            let error = DecodeError::InvalidLeadingByte { byte: first };
            assert_eq!(sequence_len(first), Err(error));
            assert_eq!(decode(&[first]), Err(error));
            assert_eq!(decode(&[first, 0x80]), Err(error));
        }
    }

    /// Reports the required width for each valid but incomplete prefix.
    #[test]
    fn incomplete_sequences_report_required_and_available_bytes() {
        for (first, required) in [(0xc2, 2), (0xe2, 3), (0xf0, 4), (0xf8, 5), (0xfc, 6)] {
            let mut bytes = [0x80; 6];
            bytes[0] = first;
            for available in 1..required {
                assert_eq!(
                    decode(&bytes[..available]),
                    Err(DecodeError::IncompleteSequence {
                        required,
                        available,
                    })
                );
            }
        }
    }

    /// Reports each malformed continuation before any missing later bytes.
    #[test]
    fn malformed_continuations_report_the_byte_and_offset() {
        for (first, len) in [(0xc2, 2), (0xe2, 3), (0xf0, 4), (0xf8, 5), (0xfc, 6)] {
            for offset in 1..len {
                for byte in 0..=u8::MAX {
                    if (0x80..=0xbf).contains(&byte) {
                        continue;
                    }
                    let mut bytes = [0x80; 6];
                    bytes[0] = first;
                    bytes[offset] = byte;
                    let error = DecodeError::InvalidContinuationByte { offset, byte };

                    assert_eq!(decode(&bytes[..len]), Err(error));
                    assert_eq!(decode(&bytes[..=offset]), Err(error));
                }
            }
        }
    }

    /// Distinguishes missing input from a successfully decoded NUL byte.
    #[test]
    fn empty_input_is_an_error_and_nul_is_a_codepoint() {
        assert_eq!(decode(&[]), Err(DecodeError::EmptyInput));
        assert_eq!(sequence_len(0), Ok(1));
        assert_eq!(decode(b"\0rest"), Ok(DecodedCodepoint { value: 0, len: 1 }));
    }

    /// Accepts complete standard text, including empty input and embedded NULs.
    #[test]
    fn validation_accepts_standard_text() {
        for text in ["", "ASCII", "界بِيَّ", "e\u{301}", "A😀B", "A\0B\0"] {
            assert!(std::str::from_utf8(text.as_bytes()).is_ok());
            assert_eq!(validate(text.as_bytes()), Ok(()), "{text:?}");
        }
    }

    /// Accepts a stream containing Neovim's supported nonstandard encodings.
    #[test]
    fn validation_accepts_legacy_sequences() {
        let input = [
            b"A".as_slice(),
            &[0xc0, 0x80],
            &[0xe0, 0x80, 0xaf],
            &[0xed, 0xa0, 0x80],
            &[0xf4, 0x90, 0x80, 0x80],
            &[0xf8, 0x88, 0x80, 0x80, 0x80],
            &[0xfd, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf],
            b"Z",
        ]
        .concat();
        assert!(std::str::from_utf8(&input).is_err());
        assert_eq!(validate(&input), Ok(()));
    }

    /// Checks bytes after valid text and NULs instead of accepting only the prefix.
    #[test]
    fn validation_rejects_illegal_leads_after_valid_text() {
        for byte in (0x80..=0xbf).chain([0xfe, 0xff]) {
            let mut input = "A😀\0".as_bytes().to_vec();
            input.push(byte);
            assert_eq!(
                validate(&input),
                Err(DecodeError::InvalidLeadingByte { byte })
            );
        }
    }

    /// Reports invalid continuations relative to the failing sequence's lead byte.
    #[test]
    fn validation_reports_invalid_continuations() {
        let prefix = "A😀\0".as_bytes();
        for (first, width) in [(0xc2, 2), (0xe2, 3), (0xf0, 4), (0xf8, 5), (0xfc, 6)] {
            for offset in 1..width {
                for byte in [0, b'A', 0xc2, 0xff] {
                    let mut input = prefix.to_vec();
                    input.push(first);
                    input.resize(prefix.len() + width, 0x80);
                    input[prefix.len() + offset] = byte;
                    assert_eq!(
                        validate(&input),
                        Err(DecodeError::InvalidContinuationByte { offset, byte })
                    );
                }
            }
        }
    }

    /// Rejects incomplete tails without using bytes outside the supplied slice.
    #[test]
    fn validation_rejects_truncated_sequences() {
        let prefix = b"A\0B";
        for (first, width) in [(0xc2, 2), (0xe2, 3), (0xf0, 4), (0xf8, 5), (0xfc, 6)] {
            let mut input = prefix.to_vec();
            input.push(first);
            input.resize(prefix.len() + width, 0x80);
            assert_eq!(validate(&input), Ok(()));
            for available in 1..width {
                assert_eq!(
                    validate(&input[..prefix.len() + available]),
                    Err(DecodeError::IncompleteSequence {
                        required: width,
                        available,
                    })
                );
            }
        }
    }

    /// Returns the first failure rather than a later invalid leading byte.
    #[test]
    fn validation_stops_at_the_first_error() {
        let input = b"A\xe2\x82B\xff";
        assert_eq!(
            validate(input),
            Err(DecodeError::InvalidContinuationByte {
                offset: 2,
                byte: b'B',
            })
        );
    }
}
