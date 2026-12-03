//! UTF-8 byte-order mark removal.

#![forbid(unsafe_code)]

/// UTF-8 encoding of U+FEFF.
const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";

/// Compacts the bytes left after removing complete UTF-8 markers.
/// Returns the length of the compacted prefix. The scan visits each marker in
/// the source once, preserving partial markers and adjacent retained bytes.
pub fn remove_utf8(bytes: &mut [u8]) -> usize {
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
