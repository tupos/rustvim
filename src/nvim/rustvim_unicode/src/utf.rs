//! Streaming UTF-8 and UTF-16 conversion with Unicode replacement characters.

#![forbid(unsafe_code)]

/// Yields UTF-16 units, preserving NULs and replacing malformed UTF-8 with U+FFFD.
pub fn encode_utf8_as_utf16(input: &[u8]) -> impl Iterator<Item = u16> + Clone + '_ {
    input.utf8_chunks().flat_map(|chunk| {
        chunk
            .valid()
            .encode_utf16()
            .chain((!chunk.invalid().is_empty()).then_some(0xfffd))
    })
}

/// Yields UTF-8 bytes, preserving NULs and replacing unpaired surrogates with U+FFFD.
pub fn encode_utf16_as_utf8(input: &[u16]) -> impl Iterator<Item = u8> + Clone + '_ {
    char::decode_utf16(input.iter().copied()).flat_map(|scalar| {
        let mut bytes = [0; 4];
        let len = scalar
            .unwrap_or(char::REPLACEMENT_CHARACTER)
            .encode_utf8(&mut bytes)
            .len();
        bytes.into_iter().take(len)
    })
}

#[cfg(test)]
mod tests {
    use super::encode_utf8_as_utf16;
    use super::encode_utf16_as_utf8;

    /// Counted strings preserve both embedded NULs and supplementary characters.
    #[test]
    fn preserves_nuls_and_supplementary_characters() {
        let text = "A\0é😀\0";
        let wide = [0x41, 0, 0xe9, 0xd83d, 0xde00, 0];
        assert!(encode_utf8_as_utf16(text.as_bytes()).eq(wide));
        assert!(encode_utf16_as_utf8(&wide).eq(text.bytes()));
    }

    /// Each malformed UTF-8 subsequence becomes one replacement character.
    #[test]
    fn replaces_malformed_utf8() {
        assert!(encode_utf8_as_utf16(b"\xffA\xe2\x82").eq([0xfffd, u16::from(b'A'), 0xfffd]));
    }

    /// Unpaired surrogates are replaced while adjacent ASCII is preserved.
    #[test]
    fn replaces_unpaired_surrogates() {
        assert!(encode_utf16_as_utf8(&[0xd800, 0x41, 0xdc00]).eq("�A�".bytes()));
    }
}
