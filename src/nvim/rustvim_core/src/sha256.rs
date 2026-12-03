//! SHA-256 digests for Neovim's byte-oriented callers.

use std::slice;

use libc::c_char;
use sha2::Digest;
use sha2::Sha256;
use sha2::block_api::compress256;

/// Number of bytes in a SHA-256 compression block.
const BLOCK_LEN: usize = 64;

/// Number of bytes in a SHA-256 digest.
const DIGEST_LEN: usize = 32;

/// Number of ASCII digits in a SHA-256 digest.
const HEX_DIGEST_LEN: usize = DIGEST_LEN * 2;

/// Streaming state with the layout of C's context_sha256_T.
#[repr(C)]
pub(crate) struct Sha256Context {
    /// Input byte count as low and high 32-bit words.
    total: [u32; 2],
    /// Chaining state after compressing all complete blocks.
    state: [u32; 8],
    /// Bytes in the current incomplete block.
    buffer: [u8; BLOCK_LEN],
}

impl Sha256Context {
    /// Initializes a fresh streaming context with the SHA-256 initial state.
    fn new() -> Self {
        Self {
            total: [0; 2],
            state: [
                0x6a09_e667,
                0xbb67_ae85,
                0x3c6e_f372,
                0xa54f_f53a,
                0x510e_527f,
                0x9b05_688c,
                0x1f83_d9ab,
                0x5be0_cd19,
            ],
            buffer: [0; BLOCK_LEN],
        }
    }

    /// Returns the cumulative input byte count.
    fn byte_count(&self) -> u64 {
        let [low, high] = self.total;
        u64::from(low) | (u64::from(high) << u32::BITS)
    }

    /// Returns the number of bytes waiting for the next complete block.
    fn buffered_len(&self) -> usize {
        self.total[0] as usize % BLOCK_LEN
    }

    /// Compresses complete blocks and saves the incomplete tail for the next call.
    fn update(&mut self, mut input: &[u8]) {
        let buffered = self.buffered_len();
        let count = self.byte_count().wrapping_add(input.len() as u64);
        // Truncate each word to match the low/high split of the C counter.
        self.total = [count as u32, (count >> u32::BITS) as u32];

        if buffered != 0 {
            let buffer = &mut self.buffer[buffered..];
            let (prefix, rest) = input.split_at(input.len().min(buffer.len()));
            buffer[..prefix.len()].copy_from_slice(prefix);
            if prefix.len() < buffer.len() {
                return;
            }

            compress256(&mut self.state, slice::from_ref(&self.buffer));
            input = rest;
        }

        let (blocks, tail) = input.as_chunks::<BLOCK_LEN>();
        if !blocks.is_empty() {
            compress256(&mut self.state, blocks);
        }
        self.buffer[..tail.len()].copy_from_slice(tail);
    }

    /// Appends SHA-256 padding and returns the digest in big-endian byte order.
    fn finish(&mut self) -> [u8; DIGEST_LEN] {
        const PADDING: [u8; BLOCK_LEN] = {
            let mut bytes = [0; BLOCK_LEN];
            bytes[0] = 0x80;
            bytes
        };

        let length = self.byte_count().wrapping_mul(8).to_be_bytes();
        let buffered = self.buffered_len();
        let length_offset = BLOCK_LEN - length.len();
        let padding_len = if buffered < length_offset {
            length_offset - buffered
        } else {
            BLOCK_LEN + length_offset - buffered
        };
        self.update(&PADDING[..padding_len]);
        self.update(&length);

        let mut digest = [0; DIGEST_LEN];
        for (bytes, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(self.state) {
            *bytes = word.to_be_bytes();
        }
        digest
    }
}

/// Initializes caller-owned storage for streaming SHA-256.
///
/// # Safety
/// Context must be aligned and writable for one Sha256Context. It may be uninitialized.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn sha256_start(context: *mut Sha256Context) {
    // SAFETY: The caller provides writable storage for the context.
    unsafe { context.write(Sha256Context::new()) };
}

/// Adds bytes to a streaming SHA-256 context.
///
/// # Safety
/// For a nonzero length, context must be exclusive and initialized by sha256_start.
/// Input must be readable for length bytes within one allocation, disjoint from the
/// context, and length must fit in isize.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn sha256_update(
    context: *mut Sha256Context,
    input: *const u8,
    length: usize,
) {
    if length == 0 {
        return;
    }

    // SAFETY: The caller provides an initialized, exclusive context and readable input.
    let (context, input) = unsafe { (&mut *context, slice::from_raw_parts(input, length)) };
    context.update(input);
}

/// Finalizes a streaming SHA-256 context and writes its 32-byte digest.
///
/// # Safety
/// Context must be exclusive and initialized by sha256_start. Output must be writable
/// for 32 bytes.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn sha256_finish(context: *mut Sha256Context, output: *mut u8) {
    // SAFETY: The caller provides the initialized, exclusive context.
    let digest = unsafe { &mut *context }.finish();
    // SAFETY: The caller provides 32 writable bytes.
    unsafe { output.cast::<[u8; DIGEST_LEN]>().write(digest) };
}

/// Computes the lowercase hexadecimal digest of the input followed by the salt.
fn hex_digest(input: &[u8], salt: &[u8]) -> [u8; HEX_DIGEST_LEN] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hasher = Sha256::new();
    hasher.update(input);
    hasher.update(salt);

    let mut hex = [0; HEX_DIGEST_LEN];
    for (pair, byte) in hex.as_chunks_mut::<2>().0.iter_mut().zip(hasher.finalize()) {
        pair[0] = HEX[usize::from(byte >> 4)];
        pair[1] = HEX[usize::from(byte & 0x0f)];
    }
    hex
}

/// C compatibility entry point for the NUL-terminated hex digest of input and salt.
///
/// The result points to reusable storage and is overwritten by the next call.
///
/// # Safety
/// Nonempty input and non-null, nonempty salt must be readable for their
/// respective lengths within one allocation. Each length must fit in isize.
/// Serialize each call with other calls and with reads of the returned buffer.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn sha256_bytes(
    input: *const u8,
    len: usize,
    salt: *const u8,
    salt_len: usize,
) -> *const c_char {
    static mut BUFFER: [c_char; HEX_DIGEST_LEN + 1] = [0; HEX_DIGEST_LEN + 1];

    let output = (&raw mut BUFFER).cast::<c_char>();
    // SAFETY: The caller guarantees readable input and exclusive use of BUFFER.
    // The buffer has room for the hex digest and the terminating NUL.
    unsafe {
        rustvim_sha256_hex(input, len, salt, salt_len, output);
        output.add(HEX_DIGEST_LEN).write(0);
    }
    output
}

/// Writes the 64 hexadecimal digest bytes into caller-supplied storage.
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
    use sha2::Digest;
    use sha2::Sha256;

    use super::DIGEST_LEN;
    use super::Sha256Context;
    use super::hex_digest;

    /// Hashes binary data and salt as consecutive byte sequences.
    #[test]
    fn hashes_binary_input_with_salt() {
        assert_eq!(
            &hex_digest(b"\0\x80", b"\xff"),
            b"5240672d7b51756b829ad0ef8d9468b7a078afa2f410484fd3892dab47becb72",
        );
    }

    /// Compares the C-compatible streaming state with sha2's one-shot hasher.
    #[test]
    fn streaming_matches_sha2_across_block_boundaries() {
        let bytes: Vec<u8> = (0..192).collect();
        for len in [0, 55, 56, 63, 64, 65, 119, 120, 128, bytes.len()] {
            let input = &bytes[..len];
            let expected: [u8; DIGEST_LEN] = Sha256::digest(input).into();
            for chunk_size in [1, 7, 64, 96] {
                let mut context = Sha256Context::new();
                for chunk in input.chunks(chunk_size) {
                    context.update(chunk);
                }
                assert_eq!(
                    context.finish(),
                    expected,
                    "input length {len}, chunk size {chunk_size}"
                );
            }
        }
    }
}
