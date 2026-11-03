// vim: sw=4
//! Renderer access to shared Unicode decoding and the native display policy.

mod ffi;

use std::ffi::CStr;

use rustvim_unicode::clusters;
pub(crate) use rustvim_unicode::clusters::ClusterInfo;
/// Shared encoder for native code and Rust rendering.
pub(crate) use rustvim_unicode::encoding::EncodedCodepoint;

/// Measures the first cluster, treating every raw ASCII byte as one cell.
pub fn utf_ptr2cells(text: &CStr) -> i32 {
    let input = text.to_bytes_with_nul();
    if input[0] < 0x80 {
        return 1;
    }
    let cluster = first_cluster(input).expect("a non-ASCII first byte starts a cluster");
    i32::try_from(cluster.cells).expect("native display widths fit in an i32")
}

/// Measures an exact byte slice under the current native display policy.
pub(crate) fn string_cells(text: &[u8]) -> usize {
    clusters::string_cells(
        text,
        ffi::display_options(crate::grid::MAX_SCHAR_SIZE - 1),
        ffi::codepoint_properties,
    )
}

/// Decodes renderer metadata using the current native options and width policy.
pub(crate) fn first_cluster(text: &[u8]) -> Option<ClusterInfo> {
    if text.first().is_none_or(|&byte| byte == 0) {
        return None;
    }
    let options = ffi::display_options(crate::grid::MAX_SCHAR_SIZE - 1);
    clusters::first_cluster(text, options, ffi::codepoint_properties)
}

#[cfg(test)]
mod tests {
    use rustvim_unicode::decoding::DecodeError;

    use super::ffi;

    /// Detects Unicode table mismatches when either native or Rust dependencies change.
    #[test]
    fn native_unicode_version_matches_rust_graphemes() {
        let native = ffi::unicode_version()
            .to_str()
            .expect("the native Unicode version is ASCII");
        let (major, minor, patch) = rustvim_unicode::graphemes::UNICODE_VERSION;
        assert_eq!(native, format!("{major}.{minor}.{patch}"));
    }

    /// Native head lookup respects both a lower guard and an exact readable tail.
    #[test]
    #[cfg(unix)]
    fn head_lookup_stays_inside_readable_pages() {
        // SAFETY: sysconf reads the fixed process page size.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        assert!(page_size > 0);
        let page_size = page_size as usize;
        // SAFETY: Reserves three private pages unrelated to existing allocations.
        let mapping = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                page_size * 3,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(mapping, libc::MAP_FAILED);
        // SAFETY: The middle page belongs to this mapping; both outer pages stay protected.
        if unsafe {
            libc::mprotect(
                mapping.add(page_size),
                page_size,
                libc::PROT_READ | libc::PROT_WRITE,
            )
        } != 0
        {
            // SAFETY: Releases the complete mapping before reporting the failure.
            unsafe { libc::munmap(mapping, page_size * 3) };
            panic!("failed to make the input page writable");
        }
        for (input, offsets) in [
            (b"a".as_slice(), [0_usize].as_slice()),
            (b"\0", &[0]),
            ("漢".as_bytes(), &[0, 1, 2]),
            (b"e\xcc\x81", &[0, 1, 2]),
            ("क्‍ष".as_bytes(), &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]),
            (b"\xe2\0", &[0, 0]),
            (b"\x80", &[0]),
            (b"\xfd\xbf\xbf\xbf\xbf\xbf", &[0, 1, 2, 3, 4, 5]),
        ] {
            for padding in [0, page_size - input.len()] {
                // SAFETY: This span lies entirely inside the writable middle page.
                let text = unsafe {
                    std::slice::from_raw_parts_mut(
                        mapping.cast::<u8>().add(page_size + padding),
                        input.len(),
                    )
                };
                text.copy_from_slice(input);
                for (index, &expected) in offsets.iter().enumerate() {
                    // SAFETY: Both pointers share this immutable readable prefix, and
                    // the current sequence ends within the provided bytes.
                    let actual = unsafe {
                        rustvim_unicode::ffi::utf_head_off(
                            text.as_ptr().cast(),
                            text.as_ptr().add(index).cast(),
                        )
                    };
                    assert_eq!(actual as usize, expected, "{input:x?} byte {index}");
                }
            }
        }
        // SAFETY: Raw ASCII needs only its first byte and does not inspect base.
        assert_eq!(
            unsafe { rustvim_unicode::ffi::utf_head_off(std::ptr::null(), c"a".as_ptr()) },
            0
        );
        // SAFETY: No borrowed input is used after releasing all three pages.
        assert_eq!(unsafe { libc::munmap(mapping, page_size * 3) }, 0);
    }

    /// Bounded valid, malformed, and truncated inputs never read a following page.
    #[test]
    #[cfg(unix)]
    fn bounded_cluster_stops_before_an_inaccessible_page() {
        // SAFETY: sysconf reads the process's fixed page size.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        assert!(page_size > 0);
        let page_size = page_size as usize;
        // SAFETY: Creates two private pages without referring to existing memory.
        let mapping = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                page_size * 2,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(mapping, libc::MAP_FAILED);
        // SAFETY: The second page belongs exclusively to this mapping.
        let protected =
            unsafe { libc::mprotect(mapping.add(page_size), page_size, libc::PROT_NONE) };
        if protected != 0 {
            // SAFETY: Releases the complete mapping before reporting the failure.
            unsafe {
                libc::munmap(mapping, page_size * 2);
            }
            panic!("failed to protect the lookahead page");
        }
        for (input, first, len, cells) in [
            (b"e\xcc\x81".as_slice(), Ok(u32::from(b'e')), 3, 1),
            (
                b"\xa9",
                Err(DecodeError::InvalidLeadingByte { byte: 0xa9 }),
                1,
                4,
            ),
            (
                b"\xf0",
                Err(DecodeError::IncompleteSequence {
                    required: 4,
                    available: 1,
                }),
                1,
                4,
            ),
            (b"e\xcc", Ok(u32::from(b'e')), 1, 1),
        ] {
            // SAFETY: This writable slice ends exactly at the protected page.
            let text = unsafe {
                std::slice::from_raw_parts_mut(
                    mapping.cast::<u8>().add(page_size - input.len()),
                    input.len(),
                )
            };
            text.copy_from_slice(input);
            let cluster = super::first_cluster(text).unwrap();
            assert_eq!(
                (
                    cluster.first.map(|decoded| decoded.value),
                    cluster.len,
                    cluster.cells
                ),
                (first, len, cells),
                "{input:x?}"
            );
        }
        // SAFETY: No borrowed input remains in use; release both mapped pages.
        assert_eq!(unsafe { libc::munmap(mapping, page_size * 2) }, 0);
    }
}
