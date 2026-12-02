# Glossary

## Text and display units

The word *character* can refer to an encoded value, a group of codepoints,
or a piece of displayed text. These examples show what each unit counts
under ordinary display settings.

| Text | UTF-8 bytes | Codepoints | Grapheme clusters | Display clusters | Screen cells |
| --- | ---: | ---: | ---: | ---: | ---: |
| `A` | 1 | 1 | 1 | 1 | 1 |
| `é` (U+00E9) | 2 | 1 | 1 | 1 | 1 |
| `e` followed by U+0301 | 3 | 2 | 1 | 1 | 1 |
| `界` | 3 | 1 | 1 | 1 | 2 |

### Byte offset and byte column

A byte offset counts bytes from the start of a span. A byte column is a
byte offset from the start of a buffer line. For example, the `X` in
`界X` starts at byte offset 3 and, with the usual width of `界`, at
virtual column 2 when counted from zero.

### Codepoint and Unicode scalar

A codepoint is an integer in the Unicode range U+0000 through U+10FFFF.
A Unicode scalar is a codepoint outside the surrogate range U+D800
through U+DFFF. Rust's `char` holds one scalar. RustVim's compatible
decoder returns a `u32` so it can also retain surrogate values and
legacy values beyond the Unicode range.

### Code unit

A code unit is the fixed-size unit used by an encoding. UTF-8 uses
8-bit units, UTF-16 uses 16-bit units, and UTF-32 uses 32-bit units.
`😀` is one scalar encoded as four UTF-8 bytes or two UTF-16 units.
The two UTF-16 units are called a *surrogate pair*. APIs that exchange
text positions must agree on which unit an index counts.

### Combining mark

A combining mark normally modifies neighboring text. U+0301 is a
combining acute accent. After `e`, it forms a sequence that displays as
`é`. A leading combining mark can require a space as a base for display.

### Grapheme cluster

A grapheme cluster is a sequence of codepoints that Unicode segmentation
treats as one unit. An extended grapheme cluster approximates a character
as a reader perceives it. A base and accent can form one cluster, and so
can a flag formed from two regional indicators. Some boundaries depend on
earlier codepoints in the text. See [rustvim_unicode](rust/unicode.md#grapheme-boundaries).

### Display cluster

A display cluster is the span of source bytes RustVim measures together
when preparing text for the screen. The scanner records the first decoded
value or its error, the byte length, the cell width, and whether glyph
storage needs a preceding space for a leading combining character.

RustVim starts from Unicode grapheme boundaries and applies editor rules.
Unicode segmentation separates Arabic lam and alef in `لا`. With
`'arabicshape'` on and `'termbidi'` off, RustVim's scanner measures the pair
as one display cluster. The drawing loop applies additional layout rules
for tabs and concealment. See [mbyte.rs](rust/mbyte.md#from-source-bytes-to-screen-cells).

### Glyph

In the RustVim grid, a glyph is the text stored for a displayed unit. It
can contain a base character and combining marks, or the renderer can
supply it directly for an indicator or replacement. The grid stores short
glyphs in a packed value and uses a glyph-cache handle for longer ones.
See [grid/cell.rs](rust/cell.md).

### Screen cell and cell width

A screen cell is one position in a grid. Cell width measures the
horizontal room a displayed item occupies. For example, a two-cell
glyph is stored in the first cell and the second is marked as a
continuation. A tab can produce several cells even though its source is
one byte. See [Cells, rows, and grids](rendering/basics.md).

## Encoding and Unicode properties

### ASCII

ASCII is the range U+0000 through U+007F. Each value takes one byte in
UTF-8. The range includes printable characters and controls such as
NUL, tab, and newline.

### Legacy UTF-8

RustVim's compatible byte decoder accepts forms used by Neovim that
standard UTF-8 excludes, including overlong sequences, surrogate values,
and five- and six-byte forms. An *overlong sequence* uses more bytes than
the shortest encoding of its value. For example, the legacy sequence
`C1 81` decodes to `A`, which standard UTF-8 encodes as `41`.

### Counted and NUL-terminated text

Counted text has an explicit length. A zero byte inside that length can
be part of the input. A NUL-terminated string ends at the first zero
byte. Rust slices carry a length, and Rust's `CStr` represents a borrowed
NUL-terminated string.

### Byte-order mark

A byte-order mark, or BOM, is U+FEFF at the start of encoded text. In
UTF-16 or UTF-32 it can identify the byte order. A UTF-8 BOM is the
three-byte sequence `EF BB BF` and can serve as an encoding signature.

### Case folding

Case folding maps text to a form used for case-insensitive comparison.
A full Unicode fold can expand one scalar into several. RustVim's
single-scalar comparison uses a fold when its full mapping fits in
one scalar.

### East Asian Ambiguous width

Unicode's East Asian Width property marks some scalars as ambiguous
because they may be displayed as one or two cells. RustVim uses
`'ambiwidth'` when applying that property. Explicit width overrides and
cluster context can also affect the final width.

### Variation selector and zero-width joiner

A variation selector requests a presentation of a preceding character.
U+FE0F requests emoji presentation for a supported sequence. The
zero-width joiner, U+200D, can join pieces of an emoji sequence such as
the woman technologist emoji. These codepoints can change how a cluster
is displayed while taking no separate cell in that sequence.

### Regional indicator and Indic conjunct

Regional indicators are a set of letter-like symbols used in pairs for
flags. Pairing depends on the number of preceding indicators in the run.
An Indic conjunct is a group of consonants joined through a linker, such
as a virama. Unicode segmentation can need earlier context to find the
boundary in either case.

### Word class

A word class is how the editor groups text for motions, text objects, and
other word operations. RustVim combines fixed classes with the buffer's
`'iskeyword'` setting. Unicode general categories describe individual
scalars and supply properties such as letter, mark, or number.

### iconv

`iconv` is a platform interface for converting text between named
encodings. Vimscript `iconv()` and Lua `vim.iconv()` can use it for
conversions outside RustVim's built-in paths.
See [mbyte.rs](rust/mbyte.md#case-mapping-word-classes-and-conversion).

## Rendering and editor layout

### Buffer line and screen row

A buffer line is a line of document text. A screen row is a horizontal
row of cells. Wrapping can turn one buffer line into several screen
rows, and a closed fold can show several buffer lines as one row.

### Virtual column and screen column

A virtual column measures horizontal cell position along a buffer line
before wrapping. Expanding a tab advances that position by several
cells. A screen column measures the position in one rendered row and
can include space for fold, sign, or number columns.

### Line buffer and screen grid

`LineBuffer` holds the row currently being built. `ScreenGrid` retains
the cells already submitted for a rectangular screen area. The renderer
reuses the line buffer while the grid persists between updates.
See [grid/line_buffer.rs](rust/line-buffer.md).

### Highlight

A highlight defines visual attributes such as foreground color,
background color, bold, or underline. Grid cells store a highlight
identifier so many cells can share one set of attributes.

### Extmark and decoration

An extmark is a position or range associated with a buffer and adjusted
as the buffer is edited. A decoration affects how text is presented.
An extmark can carry decorations such as highlighting, concealment,
or virtual text.

### Concealment

Concealment hides a source range or shows a replacement for it. The
source bytes and their buffer positions stay present. The renderer
tracks how concealment changes the mapping from source positions to
visible cells. See [the window-line drawing loop](rendering/win-line.md#positions-and-concealment).

### Virtual text and virtual lines

Virtual text adds display text associated with a buffer position.
Inline virtual text participates in layout with the buffer text.
Virtual lines add screen rows of their own. Both are supplied by
decorations and leave the document bytes intact.

### Compositor and multigrid

The compositor arranges grids by position and layer to produce a
combined screen. A UI using `ext_multigrid` receives the individual
grids and arranges them itself. A TUI is the interface that displays
the editor in a terminal.

## Rust, C, and the build

### FFI and ABI

The foreign function interface (FFI) allows Rust and C to call each
other. The application binary interface (ABI) is the binary contract
they follow, including symbol names, how arguments and return values
are passed, and the layout of shared data. Rust uses `extern "C"` for
the C calling convention and `#[repr(C)]` for compatible type layouts.

### Ownership and borrowing

The owner of a resource controls when it is released. A borrower can
access it within the owner's allowed lifetime. For example, a pointer
returned into a buffer line borrows storage that editor callbacks may
invalidate. A string allocated for transfer to C has its ownership
passed to the caller, which frees it with the matching allocator.

### Crate, module, and workspace

A crate is a unit compiled by Rust. Modules organize code and
visibility within a crate. A Cargo workspace groups packages so they
can share settings and be built or tested together.

### Static library

A static library is an archive of compiled code linked into the final
program at build time. RustVim links the Rust static library into the
editor so C and Rust symbols are available within the same executable.

### Host and target

The host runs the build tools. The target is the environment the
compiled program is meant to run in. In RustVim's WebAssembly build,
the code generators run on the host while the editor is compiled for
the WebAssembly target. See [WASM build](build-system/wasm.md).
