//! Stateful grapheme boundaries across successive character pairs.

#![forbid(unsafe_code)]

/// Unicode boundary classes used by the grapheme rules.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BoundaryClass {
    /// No special boundary rule.
    Other,
    /// Carriage return.
    CarriageReturn,
    /// Line feed.
    LineFeed,
    /// A control character that ends a cluster.
    Control,
    /// A combining extension, including emoji modifiers.
    Extend,
    /// A Hangul leading consonant.
    HangulL,
    /// A Hangul vowel.
    HangulV,
    /// A Hangul trailing consonant.
    HangulT,
    /// A Hangul syllable ending in a vowel.
    HangulLv,
    /// A Hangul syllable ending in a trailing consonant.
    HangulLvt,
    /// A regional indicator used in flag pairs.
    RegionalIndicator,
    /// A spacing combining mark.
    SpacingMark,
    /// A character that joins the following non-control character.
    Prepend,
    /// A zero-width joiner.
    Zwj,
    /// An extended pictographic character.
    ExtendedPictographic,
}

/// Unicode roles used when deciding Indic conjunct boundaries.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum IndicClass {
    /// No Indic conjunct role.
    #[default]
    None,
    /// A linker that can join a following consonant.
    Linker,
    /// An Indic consonant.
    Consonant,
    /// An extension that preserves a preceding linker.
    Extend,
}

/// Grapheme properties of a single decoded character.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Properties {
    /// Unicode grapheme boundary class.
    pub boundary: BoundaryClass,
    /// Unicode Indic conjunct role.
    pub indic: IndicClass,
}

/// Boundary context accumulated by earlier queries, separate from character properties.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BoundaryContext {
    /// Effective class after accounting for flag parity and pictographic extensions.
    Class(BoundaryClass),
    /// A pictograph and optional extensions followed by a zero-width joiner.
    EmojiJoiner,
}

/// Remembers the context needed across successive boundary queries.
///
/// A pair alone cannot resolve flag parity, emoji joiners, or Indic linkers.
/// This state retains that context without owning text. Its representation is
/// independent of the native state encoding handled at the FFI boundary.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GraphemeState {
    /// None starts a new sequence; Some stores accumulated boundary context.
    pub(crate) previous: Option<BoundaryContext>,
    /// Last Indic role, preserving a linker through subsequent extensions.
    pub(crate) indic: IndicClass,
}

impl GraphemeState {
    /// Checks a pair using stored context, then updates it even at a boundary.
    ///
    /// After the first query, stored context replaces first. This also preserves
    /// callers whose lexer advances beyond the previous second character.
    pub fn combines(&mut self, first: Properties, second: Properties) -> bool {
        use BoundaryClass::*;
        use BoundaryContext::Class;
        use BoundaryContext::EmojiJoiner;

        let previous = self.previous.unwrap_or(Class(first.boundary));
        let indic = if self.previous.is_some() {
            self.indic
        } else {
            first.indic
        };
        let combines = match previous {
            Class(boundary) => Self::boundary_combines(boundary, second.boundary),
            EmojiJoiner => matches!(
                second.boundary,
                Extend | Zwj | SpacingMark | ExtendedPictographic
            ),
        } || (indic == IndicClass::Linker && second.indic == IndicClass::Consonant);
        self.indic = if indic == IndicClass::Linker && second.indic == IndicClass::Extend {
            IndicClass::Linker
        } else {
            second.indic
        };
        self.previous = Some(match (previous, second.boundary) {
            (Class(RegionalIndicator), RegionalIndicator) => Class(Other),
            (Class(ExtendedPictographic), Extend) => Class(ExtendedPictographic),
            (Class(ExtendedPictographic), Zwj) => EmojiJoiner,
            _ => Class(second.boundary),
        });
        combines
    }

    /// Checks pair-local rules without flag parity or contextual Indic joining.
    pub fn combines_without_context(first: Properties, second: Properties) -> bool {
        Self::boundary_combines(first.boundary, second.boundary)
    }

    /// Applies the ordered boundary rules that need no preceding scan context.
    fn boundary_combines(first: BoundaryClass, second: BoundaryClass) -> bool {
        use BoundaryClass::*;

        match (first, second) {
            (CarriageReturn, LineFeed) => true,
            (CarriageReturn | LineFeed | Control, _) | (_, CarriageReturn | LineFeed | Control) => {
                false
            }
            (HangulL, HangulL | HangulV | HangulLv | HangulLvt)
            | (HangulLv | HangulV, HangulV | HangulT)
            | (HangulLvt | HangulT, HangulT) => true,
            (_, Extend | Zwj | SpacingMark)
            | (Prepend, _)
            | (RegionalIndicator, RegionalIndicator) => true,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::BoundaryClass::*;
    use super::GraphemeState;
    use super::IndicClass;
    use super::Properties;

    /// Constructs a fixture without an Indic role.
    fn properties(boundary: super::BoundaryClass) -> Properties {
        Properties {
            boundary,
            indic: IndicClass::None,
        }
    }

    /// Control boundaries take precedence over extension and Prepend rules.
    #[test]
    fn pair_rules_preserve_control_and_hangul_ordering() {
        for (first, second, expected) in [
            (CarriageReturn, LineFeed, true),
            (Control, Extend, false),
            (Prepend, Control, false),
            (Other, Extend, true),
            (Other, SpacingMark, true),
            (Prepend, Other, true),
            (HangulL, HangulV, true),
            (HangulLv, HangulT, true),
            (HangulT, HangulV, false),
            (RegionalIndicator, RegionalIndicator, true),
            (Zwj, ExtendedPictographic, false),
        ] {
            assert_eq!(
                GraphemeState::combines_without_context(properties(first), properties(second)),
                expected
            );
        }
    }

    /// Successive queries preserve emoji context and alternate regional-indicator pairs.
    #[test]
    fn state_tracks_emoji_and_flags_across_boundaries() {
        for (classes, expected) in [
            (
                [
                    ExtendedPictographic,
                    Extend,
                    Zwj,
                    ExtendedPictographic,
                    Other,
                ]
                .as_slice(),
                [true, true, true, false].as_slice(),
            ),
            (
                &[
                    RegionalIndicator,
                    RegionalIndicator,
                    RegionalIndicator,
                    RegionalIndicator,
                ],
                &[true, false, true],
            ),
            (
                &[Other, ExtendedPictographic, Zwj, ExtendedPictographic],
                &[false, true, true],
            ),
            (
                &[ExtendedPictographic, Zwj, Extend, ExtendedPictographic],
                &[true, true, false],
            ),
            (
                &[ExtendedPictographic, SpacingMark, Zwj, ExtendedPictographic],
                &[true, true, false],
            ),
        ] {
            let mut state = GraphemeState::default();
            for (pair, &expected) in classes.windows(2).zip(expected) {
                assert_eq!(
                    state.combines(properties(pair[0]), properties(pair[1])),
                    expected
                );
            }
        }
    }

    /// Indic extensions preserve a linker; an explicit non-Indic mark clears it.
    #[test]
    fn state_preserves_and_clears_indic_linkers() {
        let linker = Properties {
            boundary: Extend,
            indic: IndicClass::Linker,
        };
        let extension = Properties {
            boundary: Extend,
            indic: IndicClass::Extend,
        };
        let consonant = Properties {
            boundary: Other,
            indic: IndicClass::Consonant,
        };
        let mut state = GraphemeState::default();
        assert!(state.combines(linker, extension));
        assert!(state.combines(extension, consonant));
        state = GraphemeState::default();
        assert!(state.combines(consonant, linker));
        assert!(state.combines(linker, properties(Extend)));
        assert!(!state.combines(properties(Extend), consonant));
    }

    /// Copies retain their context independently of resetting another state.
    #[test]
    fn copied_state_can_resume_independently() {
        let mut state = GraphemeState::default();
        assert!(state.combines(properties(ExtendedPictographic), properties(Zwj)));
        let mut saved = state;
        state = GraphemeState::default();
        assert!(saved.combines(properties(Zwj), properties(ExtendedPictographic)));
        assert!(!state.combines(properties(Zwj), properties(ExtendedPictographic)));
    }

    /// Stored context controls the next boundary when a lexer skips source characters.
    #[test]
    fn stored_context_replaces_the_next_first_argument() {
        let mut state = GraphemeState::default();
        assert!(state.combines(properties(ExtendedPictographic), properties(Zwj)));
        assert!(state.combines(properties(Control), properties(ExtendedPictographic)));
    }
}
