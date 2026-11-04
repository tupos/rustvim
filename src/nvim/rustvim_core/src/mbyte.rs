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
    use rustvim_unicode::ffi::mb_cptr2char_adv;
    use rustvim_unicode::ffi::mb_off_next;
    use rustvim_unicode::ffi::mb_prevptr;
    use rustvim_unicode::ffi::mb_ptr2char_adv;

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

    /// Returned values and advances distinguish clusters, codepoints, NULs, and bad bytes.
    #[test]
    fn character_advance_exports_preserve_values_and_byte_counts() {
        for (input, value, codepoint_len, cluster_len) in [
            (b"a\0".as_slice(), 0x61, 1, 1),
            (b"\0\xcc\x81", 0, 0, 0),
            ("e\u{301}x\0".as_bytes(), 0x65, 1, 3),
            ("\u{301}\u{308}x\0".as_bytes(), 0x301, 2, 4),
            ("漢x\0".as_bytes(), 0x6f22, 3, 3),
            ("🧑‍🌾x\0".as_bytes(), 0x1f9d1, 4, 11),
            ("🇦🇽x\0".as_bytes(), 0x1f1e6, 4, 8),
            ("क्षx\0".as_bytes(), 0x915, 3, 9),
            ("각x\0".as_bytes(), 0x1100, 3, 9),
            (b"\r\n\0", 0x0d, 1, 1),
            (b"\xff\xcc\x81\0", 0xff, 1, 1),
            (b"\x80\0", 0x80, 1, 1),
            (b"\xe2\x82\0", 0xe2, 1, 1),
            (b"\xe2A\0", 0xe2, 1, 1),
            (b"\xd8\x80\xff\0", 0x600, 2, 3),
            (b"\xc0\x80\xcc\x81\0", 0, 2, 2),
            (b"\xc1\xa1\xcc\x81\0", 0x61, 2, 4),
            (b"\xc0\x8d\xc0\x8a\0", 0x0d, 2, 4),
            (b"\xc3\x83\0", 0xc3, 2, 2),
            (b"\xed\xa0\x80\xcc\x81\0", 0xd800, 3, 5),
            (b"\xfd\xbf\xbf\xbf\xbf\xbf\xcc\x81\0", i32::MAX, 6, 8),
        ] {
            let base = input.as_ptr().cast();
            let mut cursor = base;
            // SAFETY: Each input is terminated at a readable NUL, and cursor is
            // an aligned writable pointer slot separate from the immutable source.
            unsafe {
                assert_eq!(mb_ptr2char_adv(&mut cursor), value, "{input:x?}");
                assert_eq!(cursor, base.add(cluster_len), "{input:x?}");
                cursor = base;
                assert_eq!(mb_cptr2char_adv(&mut cursor), value, "{input:x?}");
                assert_eq!(cursor, base.add(codepoint_len), "{input:x?}");
            }
        }
    }

    /// Repeated reads use the updated pointer, and remain at NUL on later calls.
    #[test]
    fn character_advance_exports_support_successive_reads() {
        let base = c"é漢".as_ptr();
        let mut cursor = base;
        for (value, offset) in [(0x65, 3), (0x6f22, 6), (0, 6), (0, 6)] {
            // SAFETY: cursor remains inside the immutable terminated string;
            // its stack slot is writable and every expected offset is in bounds.
            unsafe {
                assert_eq!(mb_ptr2char_adv(&mut cursor), value);
                assert_eq!(cursor, base.add(offset));
            }
        }
        cursor = base;
        for (value, offset) in [(0x65, 1), (0x301, 3), (0x6f22, 6), (0, 6), (0, 6)] {
            // SAFETY: Each preceding read leaves cursor within this terminated string.
            unsafe {
                assert_eq!(mb_cptr2char_adv(&mut cursor), value);
                assert_eq!(cursor, base.add(offset));
            }
        }
    }

    /// Both adapters preserve cluster boundaries at every byte position.
    #[test]
    fn navigation_exports_follow_cluster_boundaries() {
        for (text, lengths) in [
            ("abc", [1_usize, 1, 1].as_slice()),
            ("e\u{301}漢", &[3, 3]),
            ("🧑‍🌾!", &[11, 1]),
            ("🇦🇽🇦", &[8, 4]),
            ("क्षx", &[9, 1]),
            ("\u{94d}\u{93c}कx", &[9, 1]),
            ("각x", &[9, 1]),
            ("\u{600}a", &[2, 1]),
            ("\r\n", &[1, 1]),
        ] {
            let mut input = text.as_bytes().to_vec();
            input.push(0);
            let base = input.as_mut_ptr().cast();
            let mut start = 0;
            for &len in lengths {
                for offset in 0..len {
                    let index = start + offset;
                    let expected_next = if offset == 0 { 0 } else { len - offset };
                    // SAFETY: The string is terminated; all pointers and their prefixes
                    // belong to this allocation, including the one-past cluster position.
                    unsafe {
                        assert_eq!(
                            mb_off_next(base, base.add(index)),
                            expected_next as i32,
                            "{text:?} byte {index}"
                        );
                        assert_eq!(
                            mb_prevptr(base, base.add(index + 1)),
                            base.add(start),
                            "{text:?} byte {index}"
                        );
                    }
                }
                start += len;
            }
            assert_eq!(start, text.len());
            // SAFETY: The first byte and final NUL belong to this terminated allocation.
            unsafe {
                assert_eq!(mb_prevptr(base, base), base);
                assert_eq!(mb_off_next(base, base.add(text.len())), 0);
            }
        }
    }

    /// Malformed bytes, embedded NULs, and legacy encodings retain native navigation rules.
    #[test]
    fn navigation_exports_preserve_native_recovery() {
        for (input, next, previous) in [
            (
                b"\xff\xcc\x81\0".as_slice(),
                [0, 0, 1, 0].as_slice(),
                [0_usize, 1, 1, 3].as_slice(),
            ),
            (b"a\0\xcc\x81\0", &[0, 0, 0, 1, 0], &[0, 1, 2, 2, 4]),
            (b"\xd8\x80\xff\0", &[0, 2, 0, 0], &[0, 0, 2, 3]),
            (b"\xc0\x80\xcc\x81\0", &[0, 1, 0, 1, 0], &[0, 0, 2, 2, 4]),
            (b"\xc0\x8d\xc0\x8a\0", &[0, 3, 0, 1, 0], &[0, 0, 2, 2, 4]),
            (b"\xe2\x82\0", &[0, 0, 0], &[0, 1, 2]),
            (
                b"\xfd\xbf\xbf\xbf\xbf\xbf\0",
                &[0, 5, 4, 3, 2, 1, 0],
                &[0, 0, 0, 0, 0, 0, 6],
            ),
        ] {
            let mut input = input.to_vec();
            let base = input.as_mut_ptr().cast();
            assert_eq!(input.len(), next.len());
            assert_eq!(input.len(), previous.len());
            for index in 0..input.len() {
                // SAFETY: Every target and expected result belongs to the terminated
                // allocation; the final previous-pointer argument is one-past its end.
                unsafe {
                    assert_eq!(
                        mb_off_next(base, base.add(index)),
                        next[index],
                        "{input:x?} byte {index}"
                    );
                    assert_eq!(
                        mb_prevptr(base, base.add(index + 1)),
                        base.add(previous[index]),
                        "{input:x?} byte {index}"
                    );
                }
            }
        }
    }

    /// Empty/reversed prefixes need no reads, and ASCII/NUL need no base pointer.
    #[test]
    fn navigation_exports_keep_no_read_fast_paths() {
        let mut input = [b'a', 0];
        let base = input.as_mut_ptr().cast();
        // SAFETY: Equal/reversed addresses require no access; ASCII and NUL
        // provide their single readable byte and never inspect the null base.
        unsafe {
            assert_eq!(
                mb_prevptr(std::ptr::null_mut(), std::ptr::null_mut()),
                std::ptr::null_mut()
            );
            assert_eq!(mb_prevptr(base, base), base);
            assert_eq!(mb_prevptr(base.add(1), base), base);
            assert_eq!(mb_off_next(std::ptr::null(), base), 0);
            assert_eq!(mb_off_next(std::ptr::null(), base.add(1)), 0);
        }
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

    /// Unicode pointer adapters respect a lower guard and an exact readable tail.
    #[test]
    #[cfg(unix)]
    fn unicode_pointer_adapters_stay_inside_readable_pages() {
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
                    // SAFETY: The argument may be one-past this readable span;
                    // previous lookup reads only the preceding sequence and prefix.
                    unsafe {
                        let base = text.as_mut_ptr().cast();
                        assert_eq!(
                            mb_prevptr(base, base.add(index + 1)),
                            base.add(index - expected)
                        );
                    }
                }
            }
        }
        for (input, value, codepoint_len, cluster_len) in [
            (b"\0".as_slice(), 0, 0, Some(0)),
            ("漢".as_bytes(), 0x6f22, 3, None),
            (b"e\xcc\x81\0", 0x65, 1, Some(3)),
            (b"\xe2\0", 0xe2, 1, Some(1)),
            (b"\x80", 0x80, 1, Some(1)),
            (b"\xfd\xbf\xbf\xbf\xbf\xbf", i32::MAX, 6, None),
        ] {
            for padding in [0, page_size - input.len()] {
                // SAFETY: This initialized span stays inside the writable middle page.
                let text = unsafe {
                    std::slice::from_raw_parts_mut(
                        mapping.cast::<u8>().add(page_size + padding),
                        input.len(),
                    )
                };
                text.copy_from_slice(input);
                let base = text.as_ptr().cast();
                let mut cursor = base;
                // SAFETY: Each codepoint or its invalid continuation is readable.
                // Only terminated strings and invalid first bytes request cluster lookup.
                unsafe {
                    assert_eq!(mb_cptr2char_adv(&mut cursor), value, "{input:x?}");
                    assert_eq!(cursor, base.add(codepoint_len), "{input:x?}");
                    if let Some(len) = cluster_len {
                        cursor = base;
                        assert_eq!(mb_ptr2char_adv(&mut cursor), value, "{input:x?}");
                        assert_eq!(cursor, base.add(len), "{input:x?}");
                    }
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
