//! Unicode grapheme properties and boundary queries over decoded byte spans.

#![forbid(unsafe_code)]

/// Generated Unicode properties used by the grapheme state machine.
mod properties;

use unicode_segmentation::GraphemeCursor;
use unicode_segmentation::GraphemeIncomplete;
/// Unicode data version used by the grapheme scanner.
pub use unicode_segmentation::UNICODE_VERSION;

pub use self::properties::BoundaryClass;
pub use self::properties::IndicClass;
pub use self::properties::Properties;
use crate::decoding::decode;
use crate::indexing::codepoint_bounds;

/// Resolves one complete pair using legacy or extended grapheme rules.
pub fn pair_boundary(first: char, second: char, extended: bool) -> bool {
    let mut bytes = [0; 8];
    let before = first.encode_utf8(&mut bytes).len();
    let after = second.encode_utf8(&mut bytes[before..]).len();
    let text = std::str::from_utf8(&bytes[..before + after])
        .expect("both codepoints were encoded as UTF-8");
    GraphemeCursor::new(before, text.len(), extended)
        .is_boundary(text, 0)
        .expect("the complete pair supplies all earlier context")
}

/// Identifies boundaries that cannot be changed by earlier Unicode context.
///
/// The chunk starts at one instead of zero so the cursor requests missing
/// context rather than assuming the previous character begins the string.
/// A context request conservatively keeps the backward search going.
pub fn breaks_without_context(previous: u32, next: u32) -> bool {
    let mut bytes = [0; 8];
    let before = grapheme_character(previous).encode_utf8(&mut bytes).len();
    let after = grapheme_character(next)
        .encode_utf8(&mut bytes[before..])
        .len();
    let chunk = std::str::from_utf8(&bytes[..before + after])
        .expect("both codepoints were encoded as UTF-8");
    let mut cursor = GraphemeCursor::new(1 + before, 1 + before + after, true);
    matches!(cursor.is_boundary(chunk, 1), Ok(true))
}

/// Maps legacy values to scalar values with matching grapheme properties.
pub fn grapheme_character(value: u32) -> char {
    char::from_u32(value).unwrap_or('\u{fffd}')
}

/// Resolves a boundary using canonical UTF-8 chunks backed by stack storage.
///
/// `prefix` is nonempty and contains accepted raw bytes. `utf8_len` is their length
/// after canonical encoding. Earlier chunks are decoded only when the Unicode
/// cursor requests context for emoji, regional indicators, or Indic conjuncts.
/// `invalid_value` maps malformed bytes and `character` maps decoded values
/// to the scalars used to calculate `utf8_len`.
///
/// # Panics
///
/// Panics when `prefix` is empty or the supplied length and mapping produce
/// inconsistent UTF-8 offsets.
pub fn is_boundary(
    prefix: &[u8],
    utf8_len: usize,
    next: char,
    invalid_value: impl Fn(u8) -> u32,
    character: impl Fn(u32) -> char,
) -> bool {
    let previous = codepoint_bounds(prefix, prefix.len() - 1)
        .expect("the accepted prefix contains a previous byte");
    let previous_value = decode(&prefix[previous.start..]).map_or_else(
        |_| invalid_value(prefix[previous.start]),
        |decoded| decoded.value,
    );
    let mut bytes = [0; 8];
    let before_len = character(previous_value).encode_utf8(&mut bytes).len();
    let after_len = next.encode_utf8(&mut bytes[before_len..]).len();
    let chunk = std::str::from_utf8(&bytes[..before_len + after_len])
        .expect("both characters were encoded as UTF-8");
    let chunk_start = utf8_len - before_len;
    let mut cursor = GraphemeCursor::new(utf8_len, utf8_len + after_len, true);
    let mut context_end = previous.start;

    loop {
        match cursor.is_boundary(chunk, chunk_start) {
            Ok(boundary) => return boundary,
            Err(GraphemeIncomplete::PreContext(end)) => {
                let bounds = codepoint_bounds(&prefix[..context_end], context_end - 1)
                    .expect("requested context contains an earlier byte");
                let value = decode(&prefix[bounds.start..context_end]).map_or_else(
                    |_| invalid_value(prefix[bounds.start]),
                    |decoded| decoded.value,
                );
                let mut context_bytes = [0; 4];
                let context = character(value).encode_utf8(&mut context_bytes);
                cursor.provide_context(context, end - context.len());
                context_end = bounds.start;
            }
            Err(_) => unreachable!("the chunk contains both sides of the boundary"),
        }
    }
}
