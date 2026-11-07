//! Neovim word classes used by motions, text objects, regular expressions, and spelling.

#![forbid(unsafe_code)]

/// Native word groups, distinct from Unicode general categories.
///
/// These groups preserve Neovim's historical boundaries between punctuation,
/// ordinary words, emoji, and selected script or symbol ranges.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WordClass {
    /// A native blank, including NUL and the historical space ranges.
    Blank,
    /// A non-keyword Latin-1 value or a native punctuation interval.
    Punctuation,
    /// An ordinary keyword character or an otherwise unclassified Unicode scalar.
    Word,
    /// An assigned extended pictograph or regional indicator.
    Emoji,
    /// The native superscript interval.
    Superscript,
    /// The native subscript interval.
    Subscript,
    /// The Braille Patterns block.
    Braille,
    /// The native Hiragana interval.
    Hiragana,
    /// The native Katakana interval.
    Katakana,
    /// The native intervals sharing the CJK ideograph class.
    Ideograph,
    /// The native Hangul syllable interval.
    Hangul,
}

/// Generated native word classes, including Unicode emoji overrides.
mod data {
    use super::WordClass;
    use crate::tables::BlockTable;

    include!(concat!(env!("OUT_DIR"), "/word_classes.rs"));
}

/// Classifies a scalar using Neovim's word-boundary rules.
///
/// latin1_keyword states whether the buffer's 'iskeyword' bitmap includes this
/// character. It is ignored above U+00FF and for NUL, tab, space, and NBSP.
/// The generated lookup already applies emoji overrides to the historical intervals.
#[inline]
pub fn classify(character: char, latin1_keyword: bool) -> WordClass {
    if character <= '\u{ff}' {
        if matches!(character, '\0' | '\t' | ' ' | '\u{a0}') {
            return WordClass::Blank;
        }
        return if latin1_keyword {
            WordClass::Word
        } else {
            WordClass::Punctuation
        };
    }

    data::WORD_CLASSES.get(character)
}

#[cfg(test)]
mod tests {
    use super::WordClass::*;
    use super::classify;

    /// Latin-1 membership follows the buffer except for the four forced blanks.
    #[test]
    fn latin1_uses_buffer_keyword_membership() {
        for character in ['\0', '\t', ' ', '\u{a0}'] {
            assert_eq!(classify(character, false), Blank, "{character:?}");
            assert_eq!(classify(character, true), Blank, "{character:?}");
        }
        for character in ['A', '-', 'é', '\n', '\u{85}'] {
            assert_eq!(classify(character, false), Punctuation, "{character:?}");
            assert_eq!(classify(character, true), Word, "{character:?}");
        }
    }

    /// Historical word groups retain their endpoints, gaps, and reserved scalars.
    #[test]
    fn native_unicode_groups_preserve_boundaries() {
        for (value, expected) in [
            (0x037d, Word),
            (0x037e, Punctuation),
            (0x037f, Word),
            (0x1680, Blank),
            (0x1681, Word),
            (0x200b, Blank),
            (0x200c, Punctuation),
            (0x2027, Punctuation),
            (0x2028, Blank),
            (0x2029, Blank),
            (0x202a, Punctuation),
            (0x2070, Superscript),
            (0x207f, Superscript),
            (0x2080, Subscript),
            (0x2094, Subscript),
            (0x2095, Word),
            (0x2800, Braille),
            (0x28ff, Braille),
            (0x2900, Punctuation),
            (0x3040, Hiragana),
            (0x309f, Hiragana),
            (0x30a0, Katakana),
            (0x30ff, Katakana),
            (0x3100, Word),
            (0x3300, Ideograph),
            (0x9fff, Ideograph),
            (0xa000, Word),
            (0xac00, Hangul),
            (0xd7a3, Hangul),
            (0xd7a4, Word),
            (0x20000, Ideograph),
            (0x2a6df, Ideograph),
            (0x2a6e0, Word),
            (0x2fa1f, Ideograph),
            (0x2fa20, Word),
            (0x30000, Word),
            (0x10ffff, Word),
        ] {
            let character = char::from_u32(value).unwrap();
            assert_eq!(classify(character, false), expected, "{character:?}");
            assert_eq!(classify(character, true), expected, "{character:?}");
        }
    }

    /// Assigned emoji override punctuation intervals; modifiers and reserved values do not.
    #[test]
    fn emoji_override_native_intervals() {
        for character in ['\u{203c}', '❤', '🌾', '\u{1f1e6}'] {
            assert_eq!(classify(character, false), Emoji, "{character:?}");
        }
        for character in ['\u{1f3fb}', '\u{1f02c}'] {
            assert_eq!(classify(character, false), Punctuation, "{character:?}");
        }
    }
}
