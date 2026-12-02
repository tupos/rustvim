//! Neovim's conversion policy for counted Latin-1 and Latin-9 strings.

#![forbid(unsafe_code)]

use std::borrow::Cow;

use rustvim_unicode::classification::is_legacy_composing;
use rustvim_unicode::decoding::DecodeError;
use rustvim_unicode::decoding::decode;
use rustvim_unicode::decoding::sequence_len;
use rustvim_unicode::latin::LatinEncoding;
use rustvim_unicode::latin::from_latin1;
use rustvim_unicode::latin::from_latin9;

/// Built-in conversion between Latin-1 or Latin-9 and UTF-8.
pub(super) enum Converter {
    /// Decode a Latin encoding into UTF-8.
    ToUtf8(LatinEncoding),
    /// Encode UTF-8 into a Latin encoding.
    FromUtf8(LatinEncoding),
}

impl Converter {
    /// Converts a counted string, borrowing the input when it is ASCII.
    ///
    /// Strictness and incomplete-tail reporting apply when encoding into Latin.
    ///
    /// # Errors
    /// Returns an error when the Latin encoder rejects an input sequence or
    /// cannot represent a value in strict mode.
    pub(super) fn convert<'a>(
        self,
        input: &'a [u8],
        strict: bool,
        report_unconverted: bool,
        cells: impl FnMut(u32) -> usize,
    ) -> Result<LatinConversion<'a>, LatinEncodeError> {
        match self {
            Self::ToUtf8(encoding) => {
                let bytes = if input.is_ascii() {
                    Cow::Borrowed(input)
                } else {
                    let text = match encoding {
                        LatinEncoding::Latin1 => from_latin1(input),
                        LatinEncoding::Latin9 => from_latin9(input),
                    };
                    Cow::Owned(text.into_bytes())
                };
                Ok(LatinConversion {
                    bytes,
                    unconverted: None,
                })
            }
            Self::FromUtf8(encoding) => encode(encoding, input, strict, report_unconverted, cells),
        }
    }
}

/// A counted conversion result, including any tail reported to the caller.
#[derive(Debug, Eq, PartialEq)]
pub(super) struct LatinConversion<'a> {
    /// Encoded bytes, borrowed from the input when it consists of ASCII.
    pub(super) bytes: Cow<'a, [u8]>,
    /// Number of unconverted bytes when the native tail rule applies.
    pub(super) unconverted: Option<usize>,
}

/// An input byte or codepoint that prevents conversion.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub(super) enum LatinEncodeError {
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

/// Encodes UTF-8 for a Rust caller, borrowing ASCII input.
///
/// # Errors
/// Returns an error for an illegal leading byte or an unrepresentable value
/// in strict mode.
fn encode<'a>(
    encoding: LatinEncoding,
    input: &'a [u8],
    strict: bool,
    report_unconverted: bool,
    cells: impl FnMut(u32) -> usize,
) -> Result<LatinConversion<'a>, LatinEncodeError> {
    if input.is_ascii() {
        return Ok(LatinConversion {
            bytes: Cow::Borrowed(input),
            unconverted: None,
        });
    }

    let mut bytes = Vec::with_capacity(input.len());
    let unconverted = encode_to(encoding, input, strict, report_unconverted, cells, |byte| {
        bytes.push(byte);
    })?;
    Ok(LatinConversion {
        bytes: Cow::Owned(bytes),
        unconverted,
    })
}

/// Emits the Latin bytes and returns the length of any reported input tail.
/// ASCII and malformed byte fallbacks emit at most one byte per input byte.
/// Multibyte sequences consume at least two bytes and emit at most two.
/// Combining marks are skipped and replacements follow the editor's cell widths.
///
/// # Errors
/// Returns an error for an illegal leading byte or an unrepresentable value
/// in strict mode. The writer may already have received a partial result.
pub(super) fn encode_to(
    encoding: LatinEncoding,
    input: &[u8],
    strict: bool,
    report_unconverted: bool,
    mut cells: impl FnMut(u32) -> usize,
    mut write: impl FnMut(u8),
) -> Result<Option<usize>, LatinEncodeError> {
    let mut remaining = input;
    while let Some((&first, rest)) = remaining.split_first() {
        if first.is_ascii() {
            write(first);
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
                    return Ok(Some(remaining.len()));
                }
                write(first);
                remaining = rest;
                continue;
            }
            Err(DecodeError::IncompleteSequence { .. }) => {
                // Use the lead-byte fallback of native NUL-terminated input.
                write(first);
                break;
            }
            Err(error) => return Err(error.into()),
        };

        if let Some(byte) = encoding.encode_byte(value) {
            write(byte);
            continue;
        }
        if char::from_u32(value).is_some_and(is_legacy_composing) {
            continue;
        }
        if strict {
            return Err(LatinEncodeError::Unrepresentable { value });
        }

        // The native Latin-9 fallback measures displaced slots as U+0100.
        let width_value = if encoding == LatinEncoding::Latin9 && value < 0x100 {
            0x100
        } else {
            value
        };
        write(0xbf);
        if cells(width_value) > 1 {
            write(b'?');
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use rustvim_unicode::decoding::DecodeError;
    use rustvim_unicode::latin::LatinEncoding;

    use super::Converter;
    use super::LatinEncodeError;
    use super::encode;

    /// Every byte survives decoding and strict re-encoding, including NUL.
    #[test]
    fn both_latin_encodings_round_trip_every_byte() {
        let bytes: Vec<u8> = (0..=u8::MAX).collect();
        for encoding in [LatinEncoding::Latin1, LatinEncoding::Latin9] {
            let text = Converter::ToUtf8(encoding)
                .convert(&bytes, false, false, |_| panic!("unexpected replacement"))
                .unwrap();
            let converted = Converter::FromUtf8(encoding)
                .convert(&text.bytes, true, false, |_| {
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
        let latin1 = encode(
            LatinEncoding::Latin1,
            "e\u{301}界".as_bytes(),
            false,
            false,
            cells,
        )
        .unwrap();
        assert_eq!(latin1.bytes.as_ref(), b"e\xbf?");
        let latin9 = encode(LatinEncoding::Latin9, "¤€".as_bytes(), false, false, cells).unwrap();
        assert_eq!(latin9.bytes.as_ref(), b"\xbf?\xa4");
        assert_eq!(
            encode(LatinEncoding::Latin1, "€".as_bytes(), true, false, cells),
            Err(LatinEncodeError::Unrepresentable { value: 0x20ac })
        );
    }

    /// The counted decoder retains the native malformed-tail and lead-byte rules.
    #[test]
    fn latin_encoding_handles_malformed_and_counted_tails() {
        let encoding = LatinEncoding::Latin1;
        let malformed = encode(encoding, b"A\xe2(", false, true, |_| 1).unwrap();
        assert_eq!(malformed.bytes.as_ref(), b"A");
        assert_eq!(malformed.unconverted, Some(2));
        let recovered = encode(encoding, b"A\xe2(", false, false, |_| 1).unwrap();
        assert_eq!(recovered.bytes.as_ref(), b"A\xe2(");
        assert_eq!(recovered.unconverted, None);

        let complete = "A€".as_bytes();
        let truncated = encode(encoding, &complete[..3], false, true, |_| 1).unwrap();
        assert_eq!(truncated.bytes.as_ref(), b"A\xe2");
        assert_eq!(truncated.unconverted, None);
        assert_eq!(
            encode(encoding, b"\x80", false, true, |_| 1),
            Err(LatinEncodeError::InvalidSequence(
                DecodeError::InvalidLeadingByte { byte: 0x80 },
            ))
        );
    }
}
