//! Built-in ISO 8859-1 and ISO 8859-15 conversion.

#![forbid(unsafe_code)]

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
pub fn from_latin1(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

/// Decodes ISO 8859-15 using its eight substitutions for ISO 8859-1.
pub fn from_latin9(bytes: &[u8]) -> String {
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

/// A single-byte ISO 8859 encoding supported by the Latin converter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LatinEncoding {
    /// ISO 8859-1.
    Latin1,
    /// ISO 8859-15.
    Latin9,
}

impl LatinEncoding {
    /// Finds a byte for an exactly representable value.
    pub fn encode_byte(self, value: u32) -> Option<u8> {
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
