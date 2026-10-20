//! C entry points for the safe codepoint encoder.

use std::ffi::c_char;
use std::ffi::c_int;
use std::ptr;

use crate::encoding::EncodedCodepoint;
use crate::encoding::encoded_len;

/// Returns the encoded length through Neovim's existing C ABI.
#[unsafe(no_mangle)]
pub extern "C" fn utf_char2len(codepoint: c_int) -> c_int {
    encoded_len(codepoint) as c_int
}

/// Encodes one value into the caller's buffer without a NUL terminator.
///
/// # Safety
///
/// `buffer` must be non-null and writable for `utf_char2len(codepoint)` bytes.
/// The function writes between one and six bytes and retains no pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_char2bytes(codepoint: c_int, buffer: *mut c_char) -> c_int {
    let encoded = EncodedCodepoint::new(codepoint);
    let bytes = encoded.as_bytes();
    // SAFETY: The caller provides enough writable bytes. The source is
    // distinct stack storage, and the copy remains within both buffers.
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.cast::<u8>(), bytes.len()) };
    bytes.len() as c_int
}

/// Checks the C boundary's lengths, write limits, and terminator behavior.
#[cfg(test)]
mod tests {
    use super::utf_char2bytes;
    use super::utf_char2len;
    use crate::encoding::encoded_len;

    /// Checks the exported length at standard and legacy range boundaries.
    #[test]
    fn length_export_preserves_encoding_boundaries() {
        for codepoint in [
            i32::MIN,
            -1,
            0,
            0x7f,
            0x80,
            0x7ff,
            0x800,
            0xffff,
            0x1_0000,
            0x1f_ffff,
            0x20_0000,
            0x3ff_ffff,
            0x400_0000,
            i32::MAX,
        ] {
            assert_eq!(utf_char2len(codepoint) as usize, encoded_len(codepoint));
        }
    }

    /// Checks single-byte payloads without overwriting adjacent bytes.
    #[test]
    fn single_byte_export_does_not_append_a_terminator() {
        for (codepoint, expected) in [(0, 0), (0x41, 0x41), (-1, 0xff)] {
            let mut output = [0xa5_u8; 3];
            // SAFETY: The middle byte is writable and holds the full payload.
            let written = unsafe { utf_char2bytes(codepoint, output.as_mut_ptr().add(1).cast()) };
            assert_eq!(written, 1);
            assert_eq!(output, [0xa5, expected, 0xa5]);
        }
    }

    /// Checks all six legacy output bytes and both surrounding sentinels.
    #[test]
    fn six_byte_export_respects_buffer_boundaries() {
        let mut output = [0xa5_u8; 8];
        // SAFETY: Six bytes are writable starting at the second array element.
        let written = unsafe { utf_char2bytes(0x400_0000, output.as_mut_ptr().add(1).cast()) };
        assert_eq!(written, 6);
        assert_eq!(output, [0xa5, 0xfc, 0x84, 0x80, 0x80, 0x80, 0x80, 0xa5]);
    }
}
