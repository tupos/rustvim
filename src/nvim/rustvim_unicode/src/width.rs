//! Intrinsic Unicode 18 widths, preserving utf8proc's property semantics.

#![forbid(unsafe_code)]

/// Intrinsic horizontal width before the editor applies its display policy.
///
/// Combining and control codepoints can have zero intrinsic width. Their final
/// display still depends on cluster context, printability, and editor settings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CellWidth {
    /// No intrinsic horizontal width.
    Zero,
    /// One terminal cell.
    Single,
    /// Two terminal cells.
    Double,
}

impl From<CellWidth> for usize {
    /// Returns the intrinsic number of terminal cells.
    fn from(width: CellWidth) -> Self {
        match width {
            CellWidth::Zero => 0,
            CellWidth::Single => 1,
            CellWidth::Double => 2,
        }
    }
}

/// Intrinsic width and East Asian ambiguity are independent Unicode properties.
///
/// A nonspacing mark can be both zero-width and ambiguous. Reserved codepoints
/// use the native fallback of one cell without the ambiguity flag.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WidthProperties {
    /// Intrinsic width before printability, option, or user-override adjustments.
    pub width: CellWidth,
    /// Whether East_Asian_Width is Ambiguous for this assigned scalar.
    pub ambiguous: bool,
}

/// Deduplicated blocks generated from category and East Asian Width data.
mod data {
    use super::CellWidth;
    use super::WidthProperties;
    use crate::tables::BlockTable;

    include!(concat!(env!("OUT_DIR"), "/widths.rs"));
}

impl From<char> for WidthProperties {
    /// Looks up both width properties through the shared block-table implementation.
    #[inline]
    fn from(character: char) -> Self {
        data::WIDTHS.get(character)
    }
}

/// Checks category precedence, compatibility defaults, and block boundaries.
#[cfg(test)]
mod tests {
    use super::CellWidth::*;
    use super::WidthProperties;

    /// Category defaults and East Asian overrides retain their native precedence.
    #[test]
    fn categories_and_east_asian_widths() {
        for (character, width, ambiguous) in [
            ('\0', Zero, false),
            ('\n', Zero, false),
            ('A', Single, false),
            ('\u{301}', Zero, true),
            ('\u{903}', Zero, false),
            ('\u{20dd}', Zero, false),
            ('\u{200d}', Zero, false),
            ('\u{3000}', Double, false),
            ('\u{302e}', Double, false),
            ('界', Double, false),
            ('🌾', Double, false),
            ('\u{ff9e}', Single, false),
        ] {
            assert_eq!(
                WidthProperties::from(character),
                WidthProperties { width, ambiguous },
                "{character:?}"
            );
        }
    }

    /// Soft hyphen and reserved wide ranges preserve the native compatibility defaults.
    #[test]
    fn compatibility_exceptions_and_unassigned_defaults() {
        assert_eq!(
            WidthProperties::from('\u{ad}'),
            WidthProperties {
                width: Single,
                ambiguous: true
            },
        );
        for character in ['\u{2028}', '\u{2029}'] {
            assert_eq!(
                WidthProperties::from(character).width,
                Zero,
                "{character:?}"
            );
        }
        for character in [
            '\u{378}',
            '\u{1f02c}',
            '\u{2a6e0}',
            '\u{ffff}',
            '\u{10ffff}',
        ] {
            assert_eq!(
                WidthProperties::from(character),
                WidthProperties {
                    width: Single,
                    ambiguous: false
                },
                "{character:?}"
            );
        }
    }

    /// Ambiguity includes private use and can coexist with an intrinsic zero width.
    #[test]
    fn ambiguity_is_independent_of_intrinsic_width() {
        for character in ['¡', 'α', '€', '\u{e000}', '\u{10fffd}'] {
            assert_eq!(
                WidthProperties::from(character),
                WidthProperties {
                    width: Single,
                    ambiguous: true
                },
                "{character:?}"
            );
        }
        let combining = WidthProperties::from('\u{301}');
        assert_eq!(combining.width, Zero);
        assert!(combining.ambiguous);
    }

    /// Category changes, holes, and variation selectors survive block boundaries.
    #[test]
    fn properties_cross_block_boundaries() {
        for (character, width, ambiguous) in [
            ('\u{2ff}', Single, false),
            ('\u{300}', Zero, true),
            ('\u{feff}', Zero, false),
            ('\u{ff00}', Single, false),
            ('\u{ff01}', Double, false),
            ('\u{e00ff}', Single, false),
            ('\u{e0100}', Zero, true),
        ] {
            assert_eq!(
                WidthProperties::from(character),
                WidthProperties { width, ambiguous },
                "{character:?}"
            );
        }
    }
}
