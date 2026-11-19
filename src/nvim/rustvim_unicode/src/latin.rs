//! Decoding of ISO 8859-1 and ISO 8859-15 text.

#![forbid(unsafe_code)]

/// Decodes a counted ISO 8859-1 byte slice, including embedded NULs.
pub(crate) fn from_latin1(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

/// Decodes ISO 8859-15 using its eight substitutions for ISO 8859-1.
pub(crate) fn from_latin9(bytes: &[u8]) -> String {
    bytes
        .iter()
        .copied()
        .map(|byte| match byte {
            0xa4 => '€',
            0xa6 => 'Š',
            0xa8 => 'š',
            0xb4 => 'Ž',
            0xb8 => 'ž',
            0xbc => 'Œ',
            0xbd => 'œ',
            0xbe => 'Ÿ',
            byte => char::from(byte),
        })
        .collect()
}

#[cfg(test)]
mod tests {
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
}
