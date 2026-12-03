//! SHA-256 digests for Neovim's byte-oriented callers.

use std::slice;

use libc::c_char;
use sha2::Digest;
use sha2::Sha256;

/// Number of ASCII digits in a SHA-256 digest.
const HEX_DIGEST_LEN: usize = 64;

/// Computes the lowercase hexadecimal digest of the input followed by the salt.
fn hex_digest(input: &[u8], salt: &[u8]) -> [u8; HEX_DIGEST_LEN] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hasher = Sha256::new();
    hasher.update(input);
    hasher.update(salt);

    let mut hex = [0; HEX_DIGEST_LEN];
    for (pair, byte) in hex.chunks_exact_mut(2).zip(hasher.finalize()) {
        pair[0] = HEX[usize::from(byte >> 4)];
        pair[1] = HEX[usize::from(byte & 0x0f)];
    }
    hex
}

/// Writes the 64 hexadecimal digest bytes for C's sha256_bytes().
///
/// # Safety
/// Nonempty input and non-null, nonempty salt must each be readable for their
/// respective lengths within one allocation. Each length must fit in isize.
/// Output must be writable for 64 bytes.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn rustvim_sha256_hex(
    input: *const u8,
    len: usize,
    salt: *const u8,
    salt_len: usize,
    output: *mut c_char,
) {
    let input = if len == 0 {
        &[]
    } else {
        // SAFETY: The caller guarantees that the nonempty input is readable.
        unsafe { slice::from_raw_parts(input, len) }
    };
    let salt = if salt.is_null() || salt_len == 0 {
        &[]
    } else {
        // SAFETY: The caller guarantees that the nonempty salt is readable.
        unsafe { slice::from_raw_parts(salt, salt_len) }
    };

    let hex = hex_digest(input, salt);
    // SAFETY: The caller provides 64 writable bytes. The input borrows have ended.
    unsafe { output.cast::<[u8; HEX_DIGEST_LEN]>().write(hex) };
}

#[cfg(test)]
mod tests {
    use super::hex_digest;

    /// Hashes binary data and salt as consecutive byte sequences.
    #[test]
    fn hashes_binary_input_with_salt() {
        assert_eq!(
            &hex_digest(b"\0\x80", b"\xff"),
            b"5240672d7b51756b829ad0ef8d9468b7a078afa2f410484fd3892dab47becb72",
        );
    }
}
