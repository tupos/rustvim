// vim: sw=4
//! Renderer access to shared Unicode decoding and the native display policy.

mod ffi;

use std::ffi::CStr;

use rustvim_unicode::clusters;
pub(crate) use rustvim_unicode::clusters::ClusterInfo;
/// Shared encoder for native code and Rust rendering.
pub(crate) use rustvim_unicode::encoding::EncodedCodepoint;
use rustvim_unicode::width::WidthOptions;
use rustvim_unicode::width::character_cells_with_printability;

use crate::context::registered_context;

/// Measures a decoded value using the Rust width policy and active overrides.
///
/// Editor decoders produce values that fit i32, including legacy values beyond
/// Unicode. The supplied options are copied values, so this function does not
/// read native option storage.
fn character_cells(value: u32, options: WidthOptions) -> usize {
    let width = registered_context().lock_cell_widths().lookup(value);
    character_cells_with_printability(value, options, width, || {
        let value = i32::try_from(value).expect("decoded values fit in 31 bits");
        rustvim_unicode::ffi::utf_printable(value)
    })
}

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
    use std::ffi::c_char;
    use std::ffi::c_int;

    use rustvim_unicode::classification::is_assigned;
    use rustvim_unicode::clusters::CodepointProperties;
    use rustvim_unicode::decoding::DecodeError;
    use rustvim_unicode::ffi::mb_charlen;
    use rustvim_unicode::ffi::mb_charlen_len;
    use rustvim_unicode::ffi::mb_cptr2char_adv;
    use rustvim_unicode::ffi::mb_off_next;
    use rustvim_unicode::ffi::mb_prevptr;
    use rustvim_unicode::ffi::mb_ptr2char_adv;
    use rustvim_unicode::ffi::rustvim_tolower;
    use rustvim_unicode::ffi::rustvim_toupper;
    use rustvim_unicode::ffi::utf_ambiguous_width;
    use rustvim_unicode::ffi::utf_composinglike_pair;
    use rustvim_unicode::ffi::utf_fold;
    use rustvim_unicode::ffi::utf_has_composing_char;
    use rustvim_unicode::ffi::utf_isalnum;
    use rustvim_unicode::ffi::utf_iscomposing_legacy;
    use rustvim_unicode::ffi::utf_last_composing_char;
    use rustvim_unicode::width::WidthProperties;

    use super::ffi;

    unsafe extern "C" {
        /// Supplies native grapheme decisions and packed properties as a test oracle.
        ///
        /// The reference keeps state storage aligned and writable for the call.
        safe fn utf8proc_grapheme_break_stateful(
            first: c_int,
            second: c_int,
            state: &mut i32,
        ) -> bool;

        /// Supplies the native Unicode category solely as a compatibility-test oracle.
        safe fn utf8proc_category(value: c_int) -> c_int;

        /// Supplies the intrinsic native width for every signed integer input.
        safe fn utf8proc_charwidth(value: c_int) -> c_int;

        /// Supplies the native East Asian ambiguity flag for every signed integer input.
        safe fn utf8proc_charwidth_ambiguous(value: c_int) -> bool;

        /// Applies the native printability ranges to any signed integer value.
        safe fn utf_printable(value: c_int) -> bool;

        /// Provides native simple lowercase mappings for compatibility tests.
        safe fn utf8proc_tolower(value: i32) -> i32;

        /// Provides native simple uppercase mappings for compatibility tests.
        safe fn utf8proc_toupper(value: i32) -> i32;

        /// Provides native full case folding for compatibility tests.
        ///
        /// # Safety
        ///
        /// output must expose capacity writable i32 entries. State may be null
        /// when options do not request grapheme boundaries.
        fn utf8proc_decompose_char(
            value: c_int,
            output: *mut i32,
            capacity: isize,
            options: u32,
            state: *mut i32,
        ) -> isize;

        /// Queries the current native grapheme algorithm with its 32-bit state.
        ///
        /// # Safety
        ///
        /// A non-null state must be aligned, readable, and writable for one i32.
        /// Native Arabic options must remain stable during the call.
        fn utf_iscomposing(first: c_int, second: c_int, state: *mut i32) -> bool;

        /// Queries the native byte-pointer algorithm, including its ASCII shortcut.
        ///
        /// # Safety
        ///
        /// Both pointers must expose one complete sequence or its first invalid
        /// continuation. A non-null state must be aligned, readable, and writable
        /// for one i32.
        /// Native Arabic options and the input bytes must remain stable.
        fn utf_composinglike(first: *const c_char, second: *const c_char, state: *mut i32) -> bool;
    }

    /// Both Rust case mappings preserve the native results for Unicode and legacy inputs.
    #[test]
    fn simple_case_mappings_match_unicode18_reference() {
        assert_eq!(ffi::unicode_version().to_bytes(), b"18.0.0");
        for value in (0..=0x10ffff).chain([i32::MIN, -1, 0x110000, 9_000_000, i32::MAX]) {
            assert_eq!(
                rustvim_toupper(value),
                utf8proc_toupper(value),
                "uppercase {value:#x}"
            );
            assert_eq!(
                rustvim_tolower(value),
                utf8proc_tolower(value),
                "lowercase {value:#x}"
            );
        }
    }

    /// Folding retains the former C policy for every Unicode value and legacy inputs.
    #[test]
    fn folding_matches_unicode18_reference() {
        assert_eq!(ffi::unicode_version().to_bytes(), b"18.0.0");
        for value in (0..=0x10ffff).chain([i32::MIN, -1, 0x110000, 9_000_000, i32::MAX]) {
            let expected = if value < 0x80 {
                if (0x41..=0x5a).contains(&value) {
                    value + 32
                } else {
                    value
                }
            } else if matches!(value, 0xdf | 0x130) {
                value
            } else {
                let mut folded = 0;
                // SAFETY: The output has capacity for one i32. UTF8PROC_CASEFOLD
                // alone does not use grapheme state, so that pointer may be null.
                let length = unsafe {
                    utf8proc_decompose_char(value, &mut folded, 1, 1 << 10, std::ptr::null_mut())
                };
                if length == 1 { folded } else { value }
            };
            assert_eq!(utf_fold(value), expected, "folding {value:#x}");
        }
    }

    /// Every scalar retains native ambiguity and emoji flags through the C ABI.
    #[test]
    fn ambiguous_width_export_matches_native_properties() {
        assert_eq!(ffi::unicode_version().to_bytes(), b"18.0.0");
        for character in (0..=0x10ffff).filter_map(char::from_u32) {
            let mut state = 0;
            utf8proc_grapheme_break_stateful(0x41, character as c_int, &mut state);
            // An ASCII base exposes the next character's boundary class in native state.
            let emoji = matches!(state & 0xff, 11 | 19);
            let expected = !character.is_ascii()
                && (utf8proc_charwidth_ambiguous(character as c_int) || emoji);
            let mut bytes = [0; 4 + 1];
            let len = character.encode_utf8(&mut bytes).len();
            assert_eq!(
                rustvim_unicode::width::has_ambiguous_width(&bytes[..len]),
                expected,
                "safe query U+{:04X}",
                u32::from(character),
            );
            // SAFETY: The standard UTF-8 scalar and its terminator are immutable,
            // and the adapter stops at that NUL if no property establishes ambiguity.
            assert_eq!(
                unsafe { utf_ambiguous_width(bytes.as_ptr().cast()) },
                expected,
                "C ABI U+{:04X}",
                u32::from(character),
            );
        }
    }

    /// Display flags agree with the native data, including non-scalar values.
    #[test]
    fn display_properties_match_unicode18_reference() {
        assert_eq!(ffi::unicode_version().to_bytes(), b"18.0.0");
        for value in (0..=0x10ffff).chain([0x110000, i32::MAX]) {
            let mut state = 0;
            utf8proc_grapheme_break_stateful(0x41, value, &mut state);
            let properties = CodepointProperties::new(
                u32::try_from(value).expect("reference values are nonnegative"),
                1,
            );
            // An ASCII base exposes the next boundary class in the low byte.
            assert_eq!(
                properties.emoji_like,
                matches!(state & 0xff, 11 | 19),
                "emoji flag for {value:#x}",
            );
            assert_eq!(
                properties.spacing_mark,
                state & 0xff == 12,
                "spacing-mark flag for {value:#x}",
            );
        }
    }

    /// Both width properties match the pinned native data for every Unicode scalar.
    #[test]
    fn widths_match_unicode18_reference() {
        assert_eq!(ffi::unicode_version().to_bytes(), b"18.0.0");
        for character in (0..=0x10ffff).filter_map(char::from_u32) {
            let actual = WidthProperties::from(character);
            assert_eq!(
                usize::from(actual.width),
                utf8proc_charwidth(character as c_int) as usize,
                "width U+{:04X}",
                u32::from(character),
            );
            assert_eq!(
                actual.ambiguous,
                utf8proc_charwidth_ambiguous(character as c_int),
                "ambiguity U+{:04X}",
                u32::from(character),
            );
        }
    }

    /// Every Unicode value has the same printability through the C ABI and scalar Rust policy.
    #[test]
    fn printability_export_matches_scalar_policy() {
        for value in 0..=0x10ffff {
            assert_eq!(
                utf_printable(value),
                rustvim_unicode::printability::scalar(value as u32),
                "U+{value:04X}"
            );
        }
    }

    /// Every Unicode codepoint preserves the existing category results through the C ABI.
    #[test]
    fn category_exports_match_unicode18_reference() {
        assert_eq!(ffi::unicode_version().to_bytes(), b"18.0.0");
        for value in 0..=0x10ffff {
            let category = utf8proc_category(value);
            assert_eq!(
                utf_iscomposing_legacy(value),
                matches!(category, 6 | 8),
                "legacy composing U+{value:04X}"
            );
            assert_eq!(
                utf_isalnum(value),
                (1..=11).contains(&category),
                "alphanumeric U+{value:04X}"
            );
        }
    }

    /// Assignment for every scalar agrees with the pinned native Unicode category data.
    #[test]
    fn assignment_matches_unicode18_reference() {
        assert_eq!(ffi::unicode_version().to_bytes(), b"18.0.0");
        for character in (0..=0x10ffff).filter_map(char::from_u32) {
            assert_eq!(
                is_assigned(character),
                utf8proc_category(character as c_int) != 0,
                "U+{:04X}",
                u32::from(character)
            );
        }
    }

    /// Native integer inputs outside the scalar range cannot acquire category membership.
    #[test]
    fn category_exports_reject_invalid_codepoints() {
        for value in [
            i32::MIN,
            -1,
            0xd800,
            0xdbff,
            0xdc00,
            0xdfff,
            0x110000,
            i32::MAX,
        ] {
            assert!(!utf_iscomposing_legacy(value), "{value:#x}");
            assert!(!utf_isalnum(value), "{value:#x}");
        }
    }

    /// An ASCII base reveals each codepoint's boundary and Indic classes in packed state.
    #[test]
    fn grapheme_properties_match_unicode18_reference() {
        assert_eq!(ffi::unicode_version().to_bytes(), b"18.0.0");
        for value in (0..=0x10ffff).chain([i32::MIN, -1, 0x110000, i32::MAX]) {
            let mut native_state = 0;
            let expected = !utf8proc_grapheme_break_stateful(0x41, value, &mut native_state);
            let mut rust_state = 0;
            // SAFETY: The state is an aligned writable slot initialized to zero,
            // and native Arabic options remain stable throughout this call.
            let actual = unsafe { utf_iscomposing(0x41, value, &mut rust_state) };
            assert_eq!(actual, expected, "boundary for {value:#x}");
            assert_eq!(rust_state, native_state, "properties for {value:#x}");
        }
    }

    /// Stateful and null-state calls retain their distinct emoji, flag, and Indic rules.
    #[test]
    fn native_grapheme_queries_preserve_context() {
        for (text, stateful, stateless) in [
            (
                "e\u{301}漢",
                [true, false].as_slice(),
                [true, false].as_slice(),
            ),
            (
                "🧑\u{301}\u{200d}🌾漢",
                &[true, true, true, false],
                &[true, true, false, false],
            ),
            ("🇦🇽🇦🇽", &[true, false, true], &[true, true, true]),
            ("क्ष漢", &[true, true, false], &[true, false, false]),
            (
                "\u{94d}\u{93c}क漢",
                &[true, true, false],
                &[true, false, false],
            ),
            ("각漢", &[true, true, false], &[true, true, false]),
        ] {
            let characters: Vec<_> = text.char_indices().collect();
            assert_eq!(characters.len() - 1, stateful.len());
            assert_eq!(stateful.len(), stateless.len());
            let mut scalar_state = 0_i32;
            let mut byte_state = 0_i32;
            for (index, pair) in characters.windows(2).enumerate() {
                let (first_offset, first) = pair[0];
                let (second_offset, second) = pair[1];
                // SAFETY: All pointers begin complete UTF-8 sequences, both states
                // are aligned writable slots, and native options are not changed.
                unsafe {
                    assert_eq!(
                        utf_iscomposing(first as c_int, second as c_int, &mut scalar_state),
                        stateful[index],
                        "{text:?} pair {index}"
                    );
                    assert_eq!(
                        utf_composinglike(
                            text.as_ptr().add(first_offset).cast(),
                            text.as_ptr().add(second_offset).cast(),
                            &mut byte_state
                        ),
                        stateful[index],
                        "{text:?} pair {index}"
                    );
                    assert_eq!(scalar_state, byte_state, "{text:?} pair {index}");
                    assert_eq!(
                        utf_iscomposing(first as c_int, second as c_int, std::ptr::null_mut()),
                        stateless[index],
                        "{text:?} pair {index}"
                    );
                    assert_eq!(
                        utf_composinglike(
                            text.as_ptr().add(first_offset).cast(),
                            text.as_ptr().add(second_offset).cast(),
                            std::ptr::null_mut()
                        ),
                        stateless[index],
                        "{text:?} pair {index}"
                    );
                }
            }
        }
    }

    /// Copying state preserves pending context independently of resetting the original.
    #[test]
    fn native_grapheme_state_can_resume_after_copy() {
        for (prefix, next, continued, reset) in [
            ([0x1f9d1, 0x301, 0x200d].as_slice(), 0x1f33e, true, false),
            ([0x1f1e6, 0x1f1fd].as_slice(), 0x1f1e6, false, true),
            ([0x915, 0x94d, 0x93c].as_slice(), 0x937, true, false),
        ] {
            let mut state = 0_i32;
            for pair in prefix.windows(2) {
                // SAFETY: The state slot is aligned and writable; options remain stable.
                assert!(unsafe { utf_iscomposing(pair[0], pair[1], &mut state) });
            }
            let mut saved = state;
            state = 0;
            let first = *prefix.last().unwrap();
            // SAFETY: Both state slots are independent, aligned, and writable.
            unsafe {
                assert_eq!(utf_iscomposing(first, next, &mut saved), continued);
                assert_eq!(utf_iscomposing(first, next, &mut state), reset);
            }
        }
    }

    /// Raw ASCII bypasses state only in the pointer API; overlong ASCII still decodes.
    #[test]
    fn native_grapheme_pointer_query_preserves_ascii_shortcuts() {
        let mut state = 0_i32;
        // SAFETY: The scalar pair and aligned state slot satisfy the native ABI.
        assert!(unsafe { utf_iscomposing(0x1f9d1, 0x200d, &mut state) });
        let saved = state;
        assert_ne!(saved, 0);
        for (first, second) in [(c"\r", c"\n"), (c"\u{600}", c"a"), (c"\u{600}", c"")] {
            // SAFETY: These strings expose complete sequences; state is writable.
            assert!(!unsafe { utf_composinglike(first.as_ptr(), second.as_ptr(), &mut state) });
            assert_eq!(state, saved);
        }
        let mut fresh = 0_i32;
        // SAFETY: Native scalar queries accept these codepoints and writable state.
        assert!(unsafe { utf_iscomposing(0x0d, 0x0a, &mut fresh) });
        fresh = 0;
        // SAFETY: A null state requests the documented stateless scalar behavior.
        assert!(unsafe { utf_iscomposing(0x600, 0x61, std::ptr::null_mut()) });
        let overlong_ascii = b"\xc1\xa1\0";
        // SAFETY: Both complete encodings and the aligned state slot are readable.
        assert!(unsafe {
            utf_composinglike(
                c"\u{600}".as_ptr(),
                overlong_ascii.as_ptr().cast(),
                &mut fresh,
            )
        });
        assert_ne!(fresh, 0);
    }

    /// The C state retains its low boundary byte and high Indic byte.
    #[test]
    fn grapheme_exports_preserve_native_state_encoding() {
        for (first, second, combines, stored) in [
            (0x1f9d1, 0x200d, true, 0x314),
            (0x1f1e6, 0x1f1fd, true, 0x001),
            (0x915, 0x94d, true, 0x105),
            (0x94d, 0x915, true, 0x201),
            (0x61, 0x1f9d1, false, 0x013),
        ] {
            let mut state = 0;
            // SAFETY: State is an independent, aligned, initialized writable slot.
            assert_eq!(
                unsafe { utf_iscomposing(first, second, &mut state) },
                combines
            );
            assert_eq!(state, stored);
        }
    }

    /// Detects Unicode table mismatches when either native or Rust dependencies change.
    #[test]
    fn native_unicode_version_matches_rust_graphemes() {
        let native = ffi::unicode_version()
            .to_str()
            .expect("the native Unicode version is ASCII");
        let (major, minor, patch) = rustvim_unicode::graphemes::UNICODE_VERSION;
        assert_eq!(native, format!("{major}.{minor}.{patch}"));
    }

    /// Pair exports accept independent, overlapping, and nonadjacent positions.
    #[test]
    fn pair_export_preserves_independent_positions() {
        for (first, second, expected) in [
            (c"a", c"\u{301}", true),
            (c"\u{94d}", c"क", false),
            (c"🇦", c"🇽", true),
            (c"\u{200d}", c"🌾", false),
            (c"\u{600}", c"a", false),
            (c"\u{2065}", c"\u{301}", true),
            (c"", c"\u{301}", false),
            (c"e", c"", false),
        ] {
            // SAFETY: Each literal exposes a complete, immutable terminated character.
            assert_eq!(
                unsafe { utf_composinglike_pair(first.as_ptr(), second.as_ptr()) },
                expected
            );
        }
        let input = c"ᄀaᅡ";
        let overlong_ascii = b"\xc1\xa1\0";
        let mark = c"\u{301}";
        // SAFETY: The positions select complete sequences in immutable storage.
        unsafe {
            assert!(utf_composinglike_pair(
                input.as_ptr(),
                input.as_ptr().add(4)
            ));
            assert!(!utf_has_composing_char(
                input.as_ptr(),
                input.to_bytes().len()
            ));
            assert!(utf_composinglike_pair(mark.as_ptr(), mark.as_ptr()));
            assert!(utf_composinglike_pair(
                c"\u{600}".as_ptr(),
                overlong_ascii.as_ptr().cast()
            ));
        }
    }

    /// The counted predicate preserves null-state decisions and accepts empty null input.
    #[test]
    fn composing_pair_export_preserves_native_decisions() {
        // SAFETY: Empty input returns before reading the pointer or native options.
        assert!(!unsafe { utf_has_composing_char(std::ptr::null(), 0) });
        for (input, expected) in [
            ("🇦🇽".as_bytes(), true),
            ("🧑\u{200d}🌾".as_bytes(), true),
            ("क्ष".as_bytes(), true),
            ("\u{94d}क".as_bytes(), false),
            ("\u{2065}\u{301}".as_bytes(), true),
            (b"\xff\xcc\x81", true),
            (b"\xd8\x80\xe2", true),
            (b"e\xcc", false),
            (b"e\0\xcc\x81", false),
        ] {
            // SAFETY: The exact input slice is readable and native options stay stable.
            assert_eq!(
                unsafe { utf_has_composing_char(input.as_ptr().cast(), input.len()) },
                expected,
                "{input:x?}"
            );
        }
    }

    /// The counted export returns a borrowed position and accepts null empty input.
    #[test]
    fn last_composing_export_returns_borrowed_positions() {
        // SAFETY: Empty input returns before reading the pointer or native options.
        assert!(unsafe { utf_last_composing_char(std::ptr::null(), 0) }.is_null());
        for (input, offset) in [
            ("🇦🇽!".as_bytes(), Some(4)),
            ("🧑\u{200d}🌾!".as_bytes(), Some(7)),
            ("क्ष!".as_bytes(), Some(6)),
            ("\u{2065}\u{301}".as_bytes(), Some(3)),
            ("\u{1f02c}\u{200d}🌾".as_bytes(), Some(4)),
            (b"\xff\xcc\x81!", Some(1)),
            (b"\xd8\x80\xe2", Some(2)),
            (b"e\0\xcc\x81", None),
            (b"abc", None),
        ] {
            // SAFETY: The exact input slice is readable and native options stay stable.
            unsafe {
                let expected =
                    offset.map_or(std::ptr::null(), |offset| input.as_ptr().add(offset).cast());
                assert_eq!(
                    utf_last_composing_char(input.as_ptr().cast(), input.len()),
                    expected
                );
            }
        }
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
        for (input, first, len, cells, last_composing) in [
            (b"e\xcc\x81".as_slice(), Ok(u32::from(b'e')), 3, 1, Some(1)),
            (
                b"\xa9",
                Err(DecodeError::InvalidLeadingByte { byte: 0xa9 }),
                1,
                4,
                None,
            ),
            (
                b"\xf0",
                Err(DecodeError::IncompleteSequence {
                    required: 4,
                    available: 1,
                }),
                1,
                4,
                None,
            ),
            (b"e\xcc", Ok(u32::from(b'e')), 1, 1, None),
        ] {
            // SAFETY: This writable slice ends exactly at the protected page.
            let text = unsafe {
                std::slice::from_raw_parts_mut(
                    mapping.cast::<u8>().add(page_size - input.len()),
                    input.len(),
                )
            };
            text.copy_from_slice(input);
            // SAFETY: Both the counted input and any returned position stay
            // inside this writable span, which ends at the inaccessible page.
            unsafe {
                let expected = last_composing
                    .map_or(std::ptr::null(), |offset| text.as_ptr().add(offset).cast());
                assert_eq!(
                    utf_last_composing_char(text.as_ptr().cast(), text.len()),
                    expected
                );
                assert_eq!(
                    utf_has_composing_char(text.as_ptr().cast(), text.len()),
                    last_composing.is_some()
                );
                if let Some(offset) = last_composing {
                    assert!(utf_composinglike_pair(
                        text.as_ptr().cast(),
                        text.as_ptr().add(offset).cast()
                    ));
                }
            }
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
        // SAFETY: The second argument is ASCII, so the first pointer may refer
        // to the inaccessible page. The final writable byte remains in this mapping.
        unsafe {
            assert!(!utf_composinglike_pair(
                mapping.add(page_size).cast(),
                c"a".as_ptr()
            ));
            let mut state = 0x314;
            assert!(!utf_composinglike(
                mapping.add(page_size).cast(),
                c"a".as_ptr(),
                &mut state
            ));
            assert_eq!(state, 0x314);
            let last = mapping.cast::<u8>().add(page_size - 1);
            *last = 0xff;
            assert!(utf_composinglike_pair(last.cast(), c"\u{301}".as_ptr()));
            assert!(utf_composinglike_pair(c"\u{600}".as_ptr(), last.cast()));
        }
        // SAFETY: No borrowed input remains in use; release both mapped pages.
        assert_eq!(unsafe { libc::munmap(mapping, page_size * 2) }, 0);
    }
}
