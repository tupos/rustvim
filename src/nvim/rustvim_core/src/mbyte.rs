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
    use std::ffi::c_int;

    use rustvim_unicode::decoding::DecodeError;
    use rustvim_unicode::ffi::mb_charlen;
    use rustvim_unicode::ffi::mb_charlen_len;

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

    /// Nullable strings, empty strings, and nonpositive bounds return zero.
    #[test]
    fn cluster_count_exports_accept_empty_inputs() {
        // SAFETY: Null is supported by the nullable export and by nonpositive bounds.
        unsafe {
            assert_eq!(mb_charlen(std::ptr::null()), 0);
            assert_eq!(mb_charlen(c"".as_ptr()), 0);
            assert_eq!(mb_charlen_len(c"".as_ptr(), c_int::MAX), 0);
            assert_eq!(mb_charlen_len(std::ptr::null(), 0), 0);
            assert_eq!(mb_charlen_len(std::ptr::null(), c_int::MIN), 0);
        }
    }

    /// Completes final codepoints, including malformed continuations just beyond the bound.
    #[test]
    fn bounded_cluster_count_preserves_final_codepoint_context() {
        for (input, counts) in [
            (b"e\xcc\x81x\0".as_slice(), [0, 1, 1, 1, 2, 2].as_slice()),
            ("漢x\0".as_bytes(), &[0, 1, 1, 1, 2, 2]),
            (b"\xd8\x80\xe2\0", &[0, 1, 1, 1, 1]),
            (b"\xfd\xbf\xbf\xbf\xbf\xbfx\0", &[0, 1, 1, 1, 1, 1, 1, 2, 2]),
        ] {
            for (limit, &expected) in counts.iter().enumerate() {
                // SAFETY: Each array is terminated, including tails beyond the byte bound.
                let actual = unsafe { mb_charlen_len(input.as_ptr().cast(), limit as c_int) };
                assert_eq!(actual, expected, "{input:x?} limit {limit}");
            }
        }
    }

    /// Both exports stop at the first raw NUL, even when the byte limit is larger.
    #[test]
    fn cluster_count_exports_stop_at_nul() {
        for (input, expected) in [
            (b"e\0ignored".as_slice(), 1),
            (b"\xd8\x80\xe2\0", 1),
            (b"\xc0\x80\xcc\x81\0", 2),
            (b"\xff\xcc\x81\0", 2),
        ] {
            // SAFETY: All arrays are immutable NUL-terminated strings.
            unsafe {
                assert_eq!(mb_charlen(input.as_ptr().cast()), expected, "{input:x?}");
                assert_eq!(
                    mb_charlen_len(input.as_ptr().cast(), c_int::MAX),
                    expected,
                    "{input:x?}"
                );
            }
        }
    }

    /// Count adapters stop at the bound or NUL without scanning an unreadable suffix.
    #[test]
    #[cfg(unix)]
    fn cluster_count_stays_before_a_protected_page() {
        // SAFETY: sysconf reads the process's fixed page size.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        assert!(page_size > 0);
        let page_size = page_size as usize;
        // SAFETY: Creates two private pages unrelated to existing memory.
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
        // SAFETY: The second page belongs to this mapping and will hold no input bytes.
        if unsafe { libc::mprotect(mapping.add(page_size), page_size, libc::PROT_NONE) } != 0 {
            // SAFETY: Releases the complete mapping before reporting failure.
            unsafe { libc::munmap(mapping, page_size * 2) };
            panic!("failed to protect the suffix page");
        }
        for (input, counts) in [
            (b"a".as_slice(), [0, 1].as_slice()),
            ("漢".as_bytes(), &[0, 1, 1, 1]),
            (b"e\xcc\x81", &[0, 1, 1, 1]),
            ("क्‍ष".as_bytes(), &[0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1]),
            (b"\xe2\0", &[0, 1, 1]),
            (b"\xd8\x80\xe2\0", &[0, 1, 1, 1, 1]),
            (b"a\0", &[0, 1, 1]),
            (b"\0", &[0, 0]),
        ] {
            // SAFETY: The writable span ends exactly at the protected page.
            let text = unsafe {
                std::slice::from_raw_parts_mut(
                    mapping.cast::<u8>().add(page_size - input.len()),
                    input.len(),
                )
            };
            text.copy_from_slice(input);
            for (limit, &expected) in counts.iter().enumerate() {
                // SAFETY: The current prefix and any final codepoint tail are readable.
                let actual = unsafe {
                    rustvim_unicode::ffi::mb_charlen_len(text.as_ptr().cast(), limit as i32)
                };
                assert_eq!(actual, expected, "{input:x?} limit {limit}");
            }
            if input.contains(&0) {
                // SAFETY: The NUL before the guard terminates both reads.
                unsafe {
                    let expected = *counts.last().unwrap();
                    assert_eq!(
                        rustvim_unicode::ffi::mb_charlen(text.as_ptr().cast()),
                        expected
                    );
                    assert_eq!(
                        rustvim_unicode::ffi::mb_charlen_len(text.as_ptr().cast(), i32::MAX),
                        expected
                    );
                }
            }
        }
        // SAFETY: No borrowed span remains in use after releasing the mapping.
        assert_eq!(unsafe { libc::munmap(mapping, page_size * 2) }, 0);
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
