//! Byte-order mark sizes and UTF-8 marker removal.

#![forbid(unsafe_code)]

use crate::encoding_names;
use crate::encoding_names::EncodingKind;

/// UTF-8 encoding of U+FEFF.
const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";

/// Returns the BOM byte count used for a buffer's file encoding.
/// An empty name uses the editor's internal UTF-8 encoding.
pub(crate) fn size_for_encoding(name: &str) -> u8 {
    let name = if name.is_empty() { "utf-8" } else { name };
    encoding_names::kind(name).map_or_else(|| size_for_wide_prefix(name), EncodingKind::bom_size)
}

/// Applies the native prefix fallback to names such as `utf-16-private`.
pub(crate) fn size_for_wide_prefix(name: &str) -> u8 {
    ["ucs-2", "utf-16", "ucs-4"]
        .into_iter()
        .find(|&prefix| name.starts_with(prefix))
        .and_then(encoding_names::kind)
        .map_or(0, EncodingKind::bom_size)
}

impl EncodingKind {
    /// Returns the marker width for this encoding.
    fn bom_size(self) -> u8 {
        match self {
            Self::Utf8 => 3,
            Self::Ucs2Be | Self::Ucs2Le | Self::Utf16Be | Self::Utf16Le => 2,
            Self::Ucs4Be | Self::Ucs4Le => 4,
            Self::SingleByte | Self::DoubleByte | Self::Latin1 | Self::Latin9 | Self::MacRoman => 0,
        }
    }
}

/// Compacts the bytes left after removing complete UTF-8 markers.
/// Returns the length of the compacted prefix. The scan visits each marker in
/// the source once, preserving partial markers and adjacent retained bytes.
pub(crate) fn remove_utf8(bytes: &mut [u8]) -> usize {
    let Some(first) = bytes
        .windows(UTF8_BOM.len())
        .position(|part| part == UTF8_BOM)
    else {
        return bytes.len();
    };
    let mut read = first + UTF8_BOM.len();
    let mut write = first;
    while read < bytes.len() {
        if bytes[read..].starts_with(UTF8_BOM) {
            read += UTF8_BOM.len();
        } else {
            bytes[write] = bytes[read];
            read += 1;
            write += 1;
        }
    }
    write
}

#[cfg(test)]
mod tests {
    use super::remove_utf8;
    use super::size_for_encoding;

    /// Buffer accounting follows the default and the native encoding prefixes.
    #[test]
    fn returns_native_bom_byte_counts() {
        for (name, expected) in [
            ("", 3),
            ("utf-8", 3),
            ("ucs-2", 2),
            ("ucs-2le", 2),
            ("utf-16", 2),
            ("utf-16be", 2),
            ("utf-16le", 2),
            ("utf-16-legacy", 2),
            ("ucs-4", 4),
            ("ucs-4le", 4),
            ("latin1", 0),
            ("iso-8859-15", 0),
            ("macroman", 0),
            ("big5", 0),
            ("iso-8859-2", 0),
            ("utf-8-legacy", 0),
        ] {
            assert_eq!(size_for_encoding(name), expected, "{name:?}");
        }
    }

    /// Complete markers are removed in source order, including consecutive ones.
    #[test]
    fn removes_markers_and_preserves_partial_sequences() {
        let cases: &[(&[u8], &[u8])] = &[
            (b"", b""),
            (b"\xef\xbb\xbf\xef\xbb\xbfA\xef\xbb\xbfB", b"AB"),
            (b"\xef", b"\xef"),
            (b"\xef\xbb", b"\xef\xbb"),
            (b"A\xef\xbb\xbfB\xef\xbb", b"AB\xef\xbb"),
            (b"\xef\xef\xbb\xbf\xbb\xbf", b"\xef\xbb\xbf"),
        ];
        for &(input, expected) in cases {
            let mut bytes = input.to_vec();
            let len = remove_utf8(&mut bytes);
            assert_eq!(&bytes[..len], expected);
        }
    }
}
