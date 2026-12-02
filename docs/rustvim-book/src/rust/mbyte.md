# mbyte.rs

Source file `src/nvim/rustvim_core/src/mbyte.rs` and its modules in
`src/nvim/rustvim_core/src/mbyte/`.

`mbyte.rs` connects [rustvim_unicode](unicode.md) to editor operations such
as redrawing a window, measuring a string, moving a cursor, classifying a
word, and converting a file encoding. It supplies the editor's options,
compatibility rules, and C entry points. Rust rendering code also uses
the module directly for cluster metadata and encoded glyph bytes.

## Modules

| Module | Responsibility |
| --- | --- |
| `clusters.rs` | Scan display clusters and measure their widths |
| `graphemes.rs` and `graphemes/state.rs` | Cluster navigation and pairwise grapheme rules |
| `width.rs` and `printability.rs` | Cell width policy, user overrides, and printability |
| `case.rs` | Editor case mapping, case folding, and byte comparisons |
| `punctuation.rs` | Line-break and line-join punctuation rules |
| `encoding_names.rs`, `latin.rs`, and `iconv.rs` | Canonical encoding names and conversion policy |
| `ffi.rs` and `ffi/` | C entry points, native options, and access to platform conversion functions |

The root module also implements cursor-column adjustment, `g8` byte
formatting, `8g8` illegal-byte lookup, and multibyte key unescaping.

## From source bytes to screen cells

The same piece of text can have different lengths depending on what the
caller needs. A buffer column is a byte offset. A codepoint query consumes
one encoded value. A grapheme query can join several values into one
cluster. The renderer measures the cluster in terminal cells. For example,
`e\u{0301}` occupies three source bytes and two codepoints, and normally
draws as one cluster in one cell. A tab is one source byte whose displayed
width depends on its virtual column.

See the [glossary's display cluster entry](../glossary.md#display-cluster).

`clusters::ClusterScanner` borrows the accepted source bytes. It stores the
decoded first value or its error, the number of source bytes consumed, the
display width, and whether the glyph needs a space before a leading
combining character. It can extend the cluster as more bytes of the same
source become available. Contextual boundary queries use the borrowed
prefix, so scanning does not need to allocate a copy of the text.

The property provider supplies a codepoint's width and grapheme facts.
`DisplayOptions` carries a copy of settings such as emoji handling and
whether `'arabicshape'` is active without `'termbidi'`. The latter lets
lam and supported alef forms join in one cluster. A malformed first
sequence starts a one-byte error base rendered as a four-cell escape.
A malformed following sequence ends the current display cluster.

`width.rs` starts with Neovim's printability and escape rules.
For printable non-ASCII values, the width supplied through
`setcellwidths()` takes precedence over the intrinsic width and the
`'ambiwidth'` and `'emoji'` options. The context owns the width overrides.
The scanner can also change the display width for a joined variation
selector or spacing mark. In the drawing loop, C still applies layout
rules for tabs, wrapping, and concealment.

## Counted text and NUL-terminated text

Several entry points share decoding and cluster scanning while exposing
different byte-consumption rules.

| Entry point | Input and result |
| --- | --- |
| `mbyte::first_cluster()` | A Rust byte slice. Empty input and a leading NUL return `None`. |
| `mbyte::string_cells()` | An exact Rust byte slice, including embedded NULs, measured in display cells. |
| `rustvim_cluster_info_len()` | A C pointer and a positive remaining byte count. Scans within the count and subtracts the consumed bytes. A leading NUL counts as one input byte. |
| `utf_ClusterInfo_len()` | The compatibility entry point that takes an already decoded first character and delegates to the counted scanner. |
| `utf_ClusterInfo()` | A decoded character with a source pointer. Returns the cluster width and the decoded successor. For a leading NUL the next pointer stays at the terminator. |

`utf_ptr2CharInfo()` and `utf_ptr2StrCharInfo()` decode one value and its
source length. The string variant also carries the source pointer.
`utf_ptr2cells()` has a distinct raw-ASCII shortcut that returns one
cell for any ASCII first byte. Use the string or cluster measurements when
ASCII control escapes need their display width.

## Redraw and the C boundary

The [window-line drawing loop](../rendering/win-line.md) passes a source
pointer to `rustvim_decode_cluster()` for buffer text, pending display
text, and line-break lookahead. One call returns both the first decoded
character and the cluster's width and successor. A printable ASCII byte
followed by another ASCII byte, including NUL, has a fast path that
returns a one-byte, one-cell cluster. A non-ASCII byte after the first
byte can join it, so that case goes through the full scanner.

The C-compatible types in `mbyte/ffi.rs` mirror `CharInfo`, `StrCharInfo`,
and `ClusterInfo` in `src/nvim/mbyte_defs.h`. The combined redraw result
mirrors `DecodedCluster` in `src/nvim/drawline.c`. For an unbounded
pointer, the adapter relies on the caller's readable-input contract and
borrows only the prefix required by the scanner. Counted callers supply
an explicit span. Returned successor pointers borrow the caller's
storage.

Rust callers such as [grid.rs](grid.md) pass byte slices directly to
`first_cluster()`. The safe scanner keeps a structured decoding error.
At the C boundary, a malformed value becomes a negative marker with a
one-byte length. When a readable continuation follows an illegal lead,
the adapter preserves the legacy marker that encodes both bytes.

## Case mapping, word classes, and conversion

The `'casemap'` option selects how the editor changes case. The
`keepascii` flag selects locale-independent ASCII mappings. With
`internal` enabled, non-ASCII scalars use the generated Unicode tables
and other ASCII uses the locale byte mapping. With `internal` disabled,
the native adapter supplies the locale's wide-character mapping for values
outside the `keepascii` shortcut. Caseless comparison uses a
single-scalar fold and preserves native byte comparison for malformed input.

The word-class helpers combine the buffer's `'iskeyword'` bitmap for
byte-range values with the generated classes for higher scalars.
NUL, tab, and space have fixed blank semantics, as does a decoded
non-breaking space. A failed decode falls back to classification of its
first raw byte.

For encoding conversion, `encoding_names.rs` resolves aliases and
classes. Built-in Latin conversions use the shared byte mappings, while
other conversions can use the platform's iconv interface through
`ffi/iconv.rs`. `rustvim_script_iconv()` serves both Vimscript `iconv()`
and Lua `vim.iconv()`. Vimscript supplies NUL-terminated input and treats
wide encodings as UTF-8. Lua supplies a byte count and keeps wide
encodings distinct. Native results that transfer ownership use the
editor's allocator so callers can release them with `xfree()`.

## Tests

The configured native build runs the Rust workspace tests with
`cmake --build build --target rusttest`. The multibyte tests include
legacy decoding, case mapping, cell widths, cursor offsets, and FFI
scans with the readable input ending immediately before a protected page.
`test/unit/mbyte_spec.lua` checks the C entry points through LuaJIT FFI.
`test/functional/ui/multibyte_spec.lua` covers the effects on redraw and
editing.
