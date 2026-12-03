//! Constant-time Unicode lookup through deduplicated 256-codepoint blocks.

#![forbid(unsafe_code)]

/// Number of codepoints addressed by the low byte of a Unicode value.
const BLOCK_SIZE: usize = 256;

/// Two-level lookup shared by generated category and grapheme property tables.
///
/// The high bits select a block ID; the low byte selects its typed value.
/// Identical blocks share storage, including the common default-only blocks.
pub(crate) struct BlockTable<T: 'static> {
    /// One deduplicated block ID for every page in the Unicode codepoint space.
    pub(crate) indices: &'static [u16; 0x110000 / BLOCK_SIZE],
    /// Unique blocks of immutable property values.
    pub(crate) blocks: &'static [[T; BLOCK_SIZE]],
}

impl<T: Copy> BlockTable<T> {
    /// Returns a scalar's property using its block ID and position within the block.
    #[inline]
    pub(crate) fn get(&self, character: char) -> T {
        let value = character as usize;
        let block = usize::from(self.indices[value / BLOCK_SIZE]);
        self.blocks[block][value % BLOCK_SIZE]
    }
}
