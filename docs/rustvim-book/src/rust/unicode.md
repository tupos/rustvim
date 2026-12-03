# rustvim_unicode

Source directory `src/nvim/rustvim_unicode/`.

`rustvim_unicode` provides safe operations on decoded Unicode scalars and
the raw bytes that RustVim stores and reads. It supplies the decoder, encoder,
indexing functions, and Unicode property tables used by [mbyte.rs](mbyte.md).
The editor module applies options such as `'ambiwidth'` and `'iskeyword'`
to those results.

## Decoding and encoding

`decoding::decode()` takes a byte slice and returns the first value with its
source length in a `DecodedCodepoint`. The value is a `u32` because
Neovim's legacy UTF-8 includes overlong sequences, surrogates, and five-
and six-byte encodings that can represent values above U+10FFFF.
A raw NUL decodes to zero and consumes one byte. Callers decide whether
that byte terminates their input.

`DecodeError` distinguishes empty input, an invalid lead byte, an invalid
continuation, and a valid prefix that needs more bytes. The iterator form,
`decode_after_first()`, requests only the bytes needed for that sequence.
`decoding::validate()` checks the structure of the whole span using the
same compatibility rules. A successful result permits the legacy sequences
described above. Use Rust's standard UTF-8 validation when the result must
be usable as `&str`.

`EncodedCodepoint` holds the output in a fixed-size buffer and exposes it
as bytes. A Unicode scalar produces standard UTF-8, and a negative native
value is encoded as its low byte. `encoded_len()` gives the length that the
encoder produces for the same value.

## Byte offsets and character units

`indexing::measure_prefix()` counts codepoints and UTF-16 code units.
`indexing::byte_offset()` maps an index in either unit back to a source byte
offset. For example, `😀` occupies four UTF-8 bytes, one codepoint, and two
UTF-16 units. An index between its UTF-16 units maps to the byte after the
whole character.

With the complete input available, a sequence starting before a supplied
byte limit can count in full even if its last byte is beyond that limit.
The offset returned by `byte_offset()` is capped at the limit. These APIs
count embedded NULs and have explicit recovery rules for malformed or
incomplete input. `codepoint_bounds()` returns the byte range containing a
given byte. An invalid or truncated sequence falls back to the single
byte at that index.

## Unicode data and lookup tables

`build.rs` reads the vendored Unicode 18.0.0 files under `data/18.0.0/`
and Neovim's historical word-class ranges in `data/word_classes.txt`.
Cargo regenerates the Rust tables in `OUT_DIR` when their inputs change.

| Module | What the generated data supplies |
| --- | --- |
| `classification.rs` | The category groups needed for assignment, legacy composing marks, and alphanumeric checks |
| `graphemes/properties.rs` | Grapheme break classes, emoji properties, and Indic conjunct roles |
| `width.rs` | Intrinsic zero-, one-, and two-cell widths and a separate East Asian Ambiguous flag |
| `words.rs` | Neovim's fixed word classes with emoji and regional indicator overrides |
| `case.rs` | Simple upper- and lowercase mappings and single-scalar case folds |

The generator splits each property table into blocks of 256 codepoints.
Identical blocks share storage. At runtime the high bits select a block
ID and the low byte selects the entry in that block. This gives
constant-time lookup without storing the same default block repeatedly.
The case tables store signed offsets from the original scalar. A zero
offset leaves it unchanged.

Legacy composing classification accepts nonspacing marks (`Mn`) and
enclosing marks (`Me`). Extended grapheme segmentation also considers
properties such as spacing marks, joiners, and emoji modifiers.
Similarly, the alphanumeric predicate includes letters, marks, and
numbers. The editor uses it for environment-variable names.

## Grapheme boundaries

A codepoint boundary describes the bytes of a single encoded value. A
grapheme boundary describes a group of values. For example,
`e\u{0301}` has two codepoints and forms one extended grapheme cluster.

See the [glossary's grapheme cluster entry](../glossary.md#grapheme-cluster).

`graphemes.rs` uses `GraphemeCursor` from the pinned
`unicode-segmentation` dependency. The cursor receives valid UTF-8 chunks
encoded into stack buffers. For legacy integers outside the scalar range,
the boundary query can use U+FFFD while preserving the original byte offsets
in the caller. When the cursor requests earlier context, the helper decodes
additional chunks from the accepted prefix. Emoji sequences, regional
indicator pairing, and Indic conjuncts can need that context.

The generated grapheme properties are also available directly to editor
code for word classes, display widths, and the native pairwise grapheme
state. The dependency supplies the general boundary algorithm.

## Text conversion

`utf.rs` provides iterators for UTF-8 to UTF-16 and UTF-16 to UTF-8.
They preserve embedded NULs and produce U+FFFD for malformed UTF-8 or an
unpaired surrogate, respectively. These conversions produce Unicode text
even when the source needs replacement.

`latin.rs` implements ISO 8859-1 and ISO 8859-15 decoding and their
single-byte encoding lookups. `bom.rs` compacts a mutable byte slice in
place to remove complete UTF-8 byte-order marks. It returns the compacted
length and preserves partial markers.

## Tests

From the repository root, run `cargo test -p rustvim_unicode`.
The tests cover standard UTF-8 alongside legacy byte fixtures, malformed
and truncated input, index conversions, property lookups across block
boundaries, case mappings, and encoding replacement behavior.
