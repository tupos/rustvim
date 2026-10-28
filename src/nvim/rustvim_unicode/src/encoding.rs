//! UTF-8 encoding with Neovim's legacy codepoint compatibility.

#![forbid(unsafe_code)]

/// Maximum number of bytes in Neovim's extended UTF-8 representation.
const MAX_ENCODED_BYTES: usize = 6;

/// Returns the encoded length used by Neovim's `utf_char2len()`.
///
/// Valid Unicode scalars have their standard UTF-8 lengths. Compatibility
/// values include surrogates, values above U+10FFFF, and negative integers.
/// Negative values occupy one byte; other values occupy at most six bytes.
/// This function reports an encoded length without validating Unicode.
pub fn encoded_len(codepoint: i32) -> usize {
    match codepoint {
        ..=0x7f => 1,
        0x80..=0x7ff => 2,
        0x800..=0xffff => 3,
        0x1_0000..=0x1f_ffff => 4,
        0x20_0000..=0x3ff_ffff => 5,
        _ => 6,
    }
}

/// A codepoint encoded with Neovim's `utf_char2bytes()` semantics.
///
/// Valid Unicode scalars use standard UTF-8. Compatibility values may produce
/// bytes that are not valid UTF-8, so this type exposes bytes rather than text.
/// Storage is owned and fixed-size; encoding does not allocate on the heap.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EncodedCodepoint {
    /// Storage for the encoded value and unused trailing bytes.
    bytes: [u8; MAX_ENCODED_BYTES],
    /// Number of bytes belonging to the encoded value.
    len: usize,
}

impl EncodedCodepoint {
    /// Encodes `codepoint` without appending a NUL terminator.
    ///
    /// Negative values retain their low byte. Surrogates and values above
    /// U+10FFFF retain Neovim's legacy three- to six-byte representation.
    /// Encoding zero produces one NUL byte as the encoded value itself.
    pub fn new(codepoint: i32) -> Self {
        let mut bytes = [0; MAX_ENCODED_BYTES];
        let len = if let Some(character) = char::from_u32(codepoint as u32) {
            character.encode_utf8(&mut bytes).len()
        } else {
            let len = encoded_len(codepoint);
            if len == 1 {
                bytes[0] = codepoint as u8;
            } else {
                let mut value = codepoint as u32;
                for byte in bytes[1..len].iter_mut().rev() {
                    *byte = 0x80 | (value as u8 & 0x3f);
                    value >>= 6;
                }
                // The leading byte starts with `len` one bits and a zero.
                bytes[0] = (u8::MAX << (8 - len)) | value as u8;
            }
            len
        };
        Self { bytes, len }
    }

    /// Returns exactly the encoded bytes, excluding unused storage.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

/// Tests standard UTF-8 encoding and Neovim's legacy compatibility values.
#[cfg(test)]
mod tests {
    use super::EncodedCodepoint;
    use super::encoded_len;

    /// Checks every valid Unicode scalar against the standard library.
    #[test]
    fn unicode_scalars_match_standard_utf8() {
        for value in 0..=0x10_ffff {
            let Some(character) = char::from_u32(value) else {
                continue;
            };
            let codepoint = value as i32;
            let mut storage = [0; 4];
            let expected = character.encode_utf8(&mut storage).as_bytes();
            let encoded = EncodedCodepoint::new(codepoint);

            assert_eq!(
                encoded_len(codepoint),
                character.len_utf8(),
                "U+{value:04X}"
            );
            assert_eq!(encoded.as_bytes(), expected, "U+{value:04X}");
        }
    }

    /// Checks surrogate and extended encodings against fixed C-compatible bytes.
    #[test]
    fn legacy_encodings_match_c_fixtures() {
        let cases: &[(i32, &[u8])] = &[
            (0xd800, &[0xed, 0xa0, 0x80]),
            (0xdbff, &[0xed, 0xaf, 0xbf]),
            (0xdc00, &[0xed, 0xb0, 0x80]),
            (0xdfff, &[0xed, 0xbf, 0xbf]),
            (0x11_0000, &[0xf4, 0x90, 0x80, 0x80]),
            (0x1f_ffff, &[0xf7, 0xbf, 0xbf, 0xbf]),
            (0x20_0000, &[0xf8, 0x88, 0x80, 0x80, 0x80]),
            (0x3ff_ffff, &[0xfb, 0xbf, 0xbf, 0xbf, 0xbf]),
            (0x400_0000, &[0xfc, 0x84, 0x80, 0x80, 0x80, 0x80]),
            (i32::MAX, &[0xfd, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf]),
        ];

        for &(codepoint, expected) in cases {
            assert_eq!(encoded_len(codepoint), expected.len(), "{codepoint:#x}");
            assert_eq!(
                EncodedCodepoint::new(codepoint).as_bytes(),
                expected,
                "{codepoint:#x}"
            );
        }
    }

    /// Checks that negative values retain the single low byte emitted by C.
    #[test]
    fn negative_values_preserve_the_low_byte() {
        let cases: &[(i32, &[u8])] = &[
            (i32::MIN, &[0x00]),
            (-257, &[0xff]),
            (-256, &[0x00]),
            (-128, &[0x80]),
            (-1, &[0xff]),
        ];

        for &(codepoint, expected) in cases {
            assert_eq!(encoded_len(codepoint), 1, "{codepoint}");
            assert_eq!(
                EncodedCodepoint::new(codepoint).as_bytes(),
                expected,
                "{codepoint}"
            );
        }
    }
}
