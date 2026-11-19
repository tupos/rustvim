//! Built-in ISO 8859-1 and ISO 8859-15 conversion.

#![forbid(unsafe_code)]

use std::borrow::Cow;

use crate::classification::is_legacy_composing;
use crate::decoding::DecodeError;
use crate::decoding::decode;
use crate::decoding::sequence_len;

/// The Latin-9 byte slots and their replacements for Latin-1 characters.
const LATIN9_SUBSTITUTIONS: &[(u8, char)] = &[
    (0xa4, '€'),
    (0xa6, 'Š'),
    (0xa8, 'š'),
    (0xb4, 'Ž'),
    (0xb8, 'ž'),
    (0xbc, 'Œ'),
    (0xbd, 'œ'),
    (0xbe, 'Ÿ'),
];

/// Decodes a counted ISO 8859-1 byte slice, including embedded NULs.
pub(crate) fn from_latin1(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

/// Decodes ISO 8859-15 using its eight substitutions for ISO 8859-1.
pub(crate) fn from_latin9(bytes: &[u8]) -> String {
    bytes
        .iter()
        .copied()
        .map(|byte| {
            LATIN9_SUBSTITUTIONS
                .iter()
                .find_map(|&(slot, character)| (slot == byte).then_some(character))
                .unwrap_or_else(|| char::from(byte))
        })
        .collect()
}

/// The target single-byte encoding for a built-in conversion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LatinEncoding {
    /// ISO 8859-1.
    Latin1,
    /// ISO 8859-15.
    Latin9,
}

/// A counted conversion result, including any tail reported to the caller.
#[derive(Debug, Eq, PartialEq)]
pub struct LatinConversion<'a> {
    /// Encoded bytes, borrowed from the input when it consists of ASCII.
    pub bytes: Cow<'a, [u8]>,
    /// Number of unconverted bytes when the native tail rule applies.
    pub unconverted: Option<usize>,
}

/// An input byte or codepoint that prevents conversion.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub enum LatinEncodeError {
    /// The input starts a sequence with an illegal byte.
    #[error(transparent)]
    InvalidSequence(#[from] DecodeError),
    /// Strict conversion encountered a value outside the target encoding.
    #[error("value {value:#x} cannot be represented in the target encoding")]
    Unrepresentable {
        /// The decoded value before any replacement.
        value: u32,
    },
}

impl LatinEncoding {
    /// Encodes Neovim-compatible UTF-8 within the supplied byte slice.
    /// Combining marks are skipped. Strict mode rejects unrepresentable values.
    /// Lossy conversion uses replacements sized by the editor's cell-width policy.
    /// If requested, a short malformed sequence can be reported as unconverted,
    /// following the native converter's tail rule.
    ///
    /// # Errors
    ///
    /// Returns an error for an illegal leading byte or an unrepresentable value
    /// in strict mode.
    pub fn encode<'a>(
        self,
        input: &'a [u8],
        strict: bool,
        report_unconverted: bool,
        mut cells: impl FnMut(u32) -> usize,
    ) -> Result<LatinConversion<'a>, LatinEncodeError> {
        if input.is_ascii() {
            return Ok(LatinConversion {
                bytes: Cow::Borrowed(input),
                unconverted: None,
            });
        }

        let mut bytes = Vec::with_capacity(input.len());
        let mut remaining = input;
        let unconverted = loop {
            let Some((&first, rest)) = remaining.split_first() else {
                break None;
            };
            if first.is_ascii() {
                bytes.push(first);
                remaining = rest;
                continue;
            }

            let value = match decode(remaining) {
                Ok(decoded) => {
                    remaining = &remaining[decoded.len..];
                    decoded.value
                }
                Err(DecodeError::InvalidContinuationByte { .. }) => {
                    if report_unconverted
                        && sequence_len(first).is_ok_and(|width| width > remaining.len())
                    {
                        break Some(remaining.len());
                    }
                    bytes.push(first);
                    remaining = rest;
                    continue;
                }
                Err(DecodeError::IncompleteSequence { .. }) => {
                    // Use the lead-byte fallback of native NUL-terminated input.
                    bytes.push(first);
                    break None;
                }
                Err(error) => return Err(error.into()),
            };

            if let Some(byte) = self.encode_byte(value) {
                bytes.push(byte);
                continue;
            }
            if char::from_u32(value).is_some_and(is_legacy_composing) {
                continue;
            }
            if strict {
                return Err(LatinEncodeError::Unrepresentable { value });
            }

            // The native Latin-9 fallback measures displaced slots as U+0100.
            let width_value = if self == Self::Latin9 && value < 0x100 {
                0x100
            } else {
                value
            };
            bytes.push(0xbf);
            if cells(width_value) > 1 {
                bytes.push(b'?');
            }
        };

        Ok(LatinConversion {
            bytes: Cow::Owned(bytes),
            unconverted,
        })
    }

    /// Finds a byte for an exactly representable value.
    fn encode_byte(self, value: u32) -> Option<u8> {
        match u8::try_from(value) {
            Ok(byte) => {
                let displaced = self == Self::Latin9
                    && LATIN9_SUBSTITUTIONS.iter().any(|&(slot, _)| slot == byte);
                (!displaced).then_some(byte)
            }
            Err(_) if self == Self::Latin9 => LATIN9_SUBSTITUTIONS
                .iter()
                .find_map(|&(slot, character)| (u32::from(character) == value).then_some(slot)),
            Err(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DecodeError;
    use super::LatinEncodeError;
    use super::LatinEncoding;
    use super::from_latin1;
    use super::from_latin9;

    /// Every ISO 8859-1 byte maps to the scalar with the same value.
    #[test]
    fn latin1_decodes_every_byte() {
        let bytes: Vec<u8> = (0..=u8::MAX).collect();
        let text = from_latin1(&bytes);
        assert_eq!(
            text.chars().map(u32::from).collect::<Vec<_>>(),
            (0..=255).collect::<Vec<_>>()
        );
    }

    /// ISO 8859-15 substitutes eight characters and preserves other bytes and NUL.
    #[test]
    fn latin9_decodes_substitutions_and_shared_characters() {
        let bytes = [
            0xa4, 0xa6, 0xa8, 0xb4, 0xb8, 0xbc, 0xbd, 0xbe, 0, 0xe9, 0xff, b'A',
        ];
        assert_eq!(from_latin9(&bytes), "€ŠšŽžŒœŸ\0éÿA");
    }

    /// Every byte survives decoding and strict re-encoding, including NUL.
    #[test]
    fn both_latin_encodings_round_trip_every_byte() {
        let bytes: Vec<u8> = (0..=u8::MAX).collect();
        for (encoding, text) in [
            (LatinEncoding::Latin1, from_latin1(&bytes)),
            (LatinEncoding::Latin9, from_latin9(&bytes)),
        ] {
            let converted = encoding
                .encode(text.as_bytes(), true, false, |_| {
                    panic!("unexpected replacement")
                })
                .unwrap();
            assert_eq!(converted.bytes.as_ref(), bytes.as_slice());
            assert_eq!(converted.unconverted, None);
        }
    }

    /// Combining marks disappear and substitutions follow the native width rules.
    #[test]
    fn latin_encoding_keeps_native_replacement_policy() {
        let cells = |value| match value {
            0x0100 | 0x754c => 2,
            _ => 1,
        };
        let latin1 = LatinEncoding::Latin1
            .encode("e\u{301}界".as_bytes(), false, false, cells)
            .unwrap();
        assert_eq!(latin1.bytes.as_ref(), b"e\xbf?");
        let latin9 = LatinEncoding::Latin9
            .encode("¤€".as_bytes(), false, false, cells)
            .unwrap();
        assert_eq!(latin9.bytes.as_ref(), b"\xbf?\xa4");
        assert_eq!(
            LatinEncoding::Latin1.encode("€".as_bytes(), true, false, cells),
            Err(LatinEncodeError::Unrepresentable { value: 0x20ac })
        );
    }

    /// The counted decoder retains the native malformed-tail and lead-byte rules.
    #[test]
    fn latin_encoding_handles_malformed_and_counted_tails() {
        let encoding = LatinEncoding::Latin1;
        let malformed = encoding.encode(b"A\xe2(", false, true, |_| 1).unwrap();
        assert_eq!(malformed.bytes.as_ref(), b"A");
        assert_eq!(malformed.unconverted, Some(2));
        let recovered = encoding.encode(b"A\xe2(", false, false, |_| 1).unwrap();
        assert_eq!(recovered.bytes.as_ref(), b"A\xe2(");
        assert_eq!(recovered.unconverted, None);

        let complete = "A€".as_bytes();
        let truncated = encoding.encode(&complete[..3], false, true, |_| 1).unwrap();
        assert_eq!(truncated.bytes.as_ref(), b"A\xe2");
        assert_eq!(truncated.unconverted, None);
        assert_eq!(
            encoding.encode(b"\x80", false, true, |_| 1),
            Err(LatinEncodeError::InvalidSequence(
                DecodeError::InvalidLeadingByte { byte: 0x80 },
            ))
        );
    }
}
