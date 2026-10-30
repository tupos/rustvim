//! Native option and display-property access for the renderer's Unicode adapter.

use std::ffi::CStr;

use rustvim_unicode::clusters::ClusterScanner;
use rustvim_unicode::clusters::CodepointProperties;
use rustvim_unicode::clusters::DisplayOptions;
use rustvim_unicode::clusters::cluster_info;
use rustvim_unicode::decoding::DecodeError;
use rustvim_unicode::decoding::decode;
use rustvim_unicode::decoding::sequence_len;

/// C ABI of CharDisplayInfo from mbyte_defs.h.
///
/// Conversion at this boundary keeps C widths and layout out of the safe scanner.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct NativeCodepointProperties {
    /// Positive width supplied by the current native display policy.
    cells: libc::c_int,
    /// Extended pictographic or regional-indicator property.
    emoji_like: bool,
    /// Grapheme_Cluster_Break=SpacingMark property.
    spacing_mark: bool,
}

#[link(name = "nvim")]
unsafe extern "C" {
    /// C-owned Arabic-shaping setting.
    static mut p_arshape: libc::c_int;
    /// C-owned terminal-bidi setting.
    static mut p_tbidi: libc::c_int;
    /// C-owned emoji-width setting.
    static mut p_emoji: libc::c_int;

    /// Returns display facts without decoding or reading a text buffer.
    fn rustvim_codepoint_properties(value: libc::c_int) -> NativeCodepointProperties;

    /// Returns the native cluster width, treating ASCII as one cell.
    #[link_name = "utf_ptr2cells"]
    fn utf_ptr2cells_ffi(text: *const libc::c_char) -> libc::c_int;

    /// Returns the process-lifetime native Unicode version string.
    #[cfg(test)]
    fn utf8proc_unicode_version() -> *const libc::c_char;
}

/// Captures C-owned settings as ordinary Rust values for one cluster scan.
pub(super) fn display_options(glyph_capacity: usize) -> DisplayOptions {
    // SAFETY: Rendering reads native option storage synchronously on Neovim's
    // main thread; these values are copied and no reference to the globals escapes.
    unsafe {
        DisplayOptions {
            arabic_ligatures: p_arshape != 0 && p_tbidi == 0,
            emoji: p_emoji != 0,
            glyph_capacity,
        }
    }
}

/// Converts native display facts for a value produced by the shared decoder.
pub(super) fn codepoint_properties(value: u32) -> CodepointProperties {
    let value = libc::c_int::try_from(value).expect("decoded values fit in 31 bits");
    // SAFETY: The native query accepts a decoded integer and retains no pointer.
    // Rendering keeps the width options stable throughout this synchronous scan.
    let native = unsafe { rustvim_codepoint_properties(value) };
    assert!(native.cells > 0, "native display widths must be positive");
    CodepointProperties {
        cells: native.cells as usize,
        emoji_like: native.emoji_like,
        spacing_mark: native.spacing_mark,
    }
}

/// Returns the native cluster width, treating every ASCII byte as one cell.
pub fn utf_ptr2cells(text: &CStr) -> i32 {
    // SAFETY: CStr retains readable input through its NUL terminator for this call.
    unsafe { utf_ptr2cells_ffi(text.as_ptr()) }
}

/// Borrows the native library's immutable Unicode-version string.
#[cfg(test)]
pub(super) fn unicode_version() -> &'static CStr {
    // SAFETY: utf8proc guarantees an immutable, non-null, process-lifetime C string.
    unsafe { CStr::from_ptr(utf8proc_unicode_version()) }
}

/// C representation of one decoded value and its source length.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NativeCharInfo {
    /// Decoded value or the native negative error marker.
    value: i32,
    /// Source length, with malformed input represented by one byte.
    len: libc::c_int,
}

/// C representation of a source pointer and its already decoded character.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NativeStrCharInfo {
    /// Source pointer owned by the C caller.
    ptr: *const libc::c_char,
    /// First character at that pointer.
    chr: NativeCharInfo,
}

/// C representation of a cluster's successor and display metadata.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NativeClusterInfo {
    /// Position and decoded character immediately after the cluster.
    next: NativeStrCharInfo,
    /// Display width under the current native policy.
    cells: libc::c_int,
    /// Whether storage for this cluster needs a preceding space.
    first_compose: bool,
}

impl NativeCharInfo {
    /// Converts bounded decoding into C's character and error-marker representation.
    ///
    /// Empty and incomplete input use {-1, 1}. An illegal lead retains C's
    /// encoded marker only when its continuation lookahead is inside the slice.
    fn from_bytes(input: &[u8]) -> Self {
        match decode(input) {
            Ok(decoded) => Self {
                value: decoded.value as i32,
                len: decoded.len as libc::c_int,
            },
            Err(DecodeError::InvalidLeadingByte { byte })
                if input.get(1).is_some_and(|next| next & 0xc0 == 0x80) =>
            {
                let marker = (u32::from(byte) << 6) + u32::from(input[1]);
                Self {
                    value: (marker | (1 << 31)) as i32,
                    len: 1,
                }
            }
            Err(_) => Self { value: -1, len: 1 },
        }
    }
}

/// Scans a counted C cluster through the shared safe Rust implementation.
///
/// # Safety
///
/// current.ptr must be non-null and readable for the positive count stored at
/// remaining. current.chr must describe the first sequence and have a length
/// within that count. remaining must be aligned, readable, exclusively writable,
/// and separate from the immutable input. Native settings used to measure this
/// input must be initialized and must not change concurrently.
#[unsafe(export_name = "utf_ClusterInfo_len")]
pub unsafe extern "C" fn utf_cluster_info_len(
    current: NativeStrCharInfo,
    remaining: *mut libc::c_int,
) -> NativeClusterInfo {
    // SAFETY: The caller supplies aligned, readable remaining-count storage.
    let available =
        usize::try_from(unsafe { *remaining }).expect("a positive byte count is required");
    let first_len =
        usize::try_from(current.chr.len).expect("the first character has a positive length");
    assert!(first_len > 0 && first_len <= available);
    // SAFETY: The caller retains this entire counted span as immutable input.
    let input = unsafe { std::slice::from_raw_parts(current.ptr.cast::<u8>(), available) };
    let cluster = cluster_info(
        input,
        display_options(crate::grid::MAX_SCHAR_SIZE - 1),
        codepoint_properties,
    )
    .expect("the counted input contains a first character");
    let next = NativeCharInfo::from_bytes(&input[cluster.len..]);
    // SAFETY: The cluster length stays within the counted allocation, including its end.
    let next_ptr = unsafe { current.ptr.add(cluster.len) };
    // SAFETY: The caller grants exclusive writable access; the result fits the original count.
    unsafe { *remaining = (available - cluster.len) as libc::c_int };
    NativeClusterInfo {
        next: NativeStrCharInfo {
            ptr: next_ptr,
            chr: next,
        },
        cells: libc::c_int::try_from(cluster.cells).expect("native display widths fit in a C int"),
        first_compose: cluster.first_compose,
    }
}

/// Borrows one character through its first invalid continuation or NUL.
///
/// # Safety
///
/// input must be non-null and readable through the indicated sequence or its
/// first invalid continuation, whichever comes first. An illegal leading byte
/// needs one lookahead byte for C's error marker. The bytes must be in one
/// allocation and remain immutable and readable for the returned lifetime.
unsafe fn read_character<'a>(input: *const libc::c_char) -> &'a [u8] {
    let input = input.cast::<u8>();
    // SAFETY: The caller guarantees a readable first byte.
    let first = unsafe { *input };
    let width = sequence_len(first).unwrap_or(2);
    let mut len = 1;
    for index in 1..width {
        // SAFETY: Each requested continuation is readable; a NUL or other
        // invalid continuation stops the loop before another byte is requested.
        let byte = unsafe { *input.add(index) };
        len = index + 1;
        if byte & 0xc0 != 0x80 {
            break;
        }
    }
    // SAFETY: Every byte in this immutable prefix has just been established as readable.
    unsafe { std::slice::from_raw_parts(input, len) }
}

/// Scans a C cluster using only its source bytes and necessary lookahead.
///
/// A leading NUL leaves the source position unchanged and returns its escape
/// width, matching the native unbounded API.
///
/// # Safety
///
/// current.ptr must be non-null and readable through the current cluster and
/// its next character, or through the first NUL. Malformed sequences must be
/// readable through their first invalid continuation; an illegal leading byte
/// needs one lookahead byte for C's error marker. These bytes must share one
/// allocation, fit in a Rust slice, and remain immutable. current.chr must
/// describe the first sequence. Native settings used for this input must be
/// initialized and must not change concurrently.
#[unsafe(export_name = "utf_ClusterInfo")]
pub unsafe extern "C" fn utf_cluster_info(current: NativeStrCharInfo) -> NativeClusterInfo {
    // SAFETY: The caller supplies a non-null readable first byte.
    if unsafe { *current.ptr } == 0 {
        return NativeClusterInfo {
            next: current,
            cells: libc::c_int::try_from(codepoint_properties(0).cells)
                .expect("native display widths fit in a C int"),
            first_compose: false,
        };
    }
    let first_len =
        usize::try_from(current.chr.len).expect("the first character has a positive length");
    assert!(first_len > 0);
    // SAFETY: The decoded character supplied by C establishes this readable prefix.
    let initial = unsafe { std::slice::from_raw_parts(current.ptr.cast::<u8>(), first_len) };
    let mut scanner = ClusterScanner::new(
        initial,
        display_options(crate::grid::MAX_SCHAR_SIZE - 1),
        codepoint_properties,
    )
    .expect("the source contains a first byte");
    loop {
        let position = scanner.info().len;
        // SAFETY: The accepted prefix is within this allocation, and the caller
        // supplies the next candidate through its decoder lookahead.
        let next_ptr = unsafe { current.ptr.add(position) };
        // SAFETY: Candidate readability and immutable lifetime follow from the caller's contract.
        let candidate = unsafe { read_character(next_ptr) };
        // SAFETY: The accepted prefix and the newly read candidate are adjacent
        // immutable bytes in the same allocation.
        let readable = unsafe {
            std::slice::from_raw_parts(current.ptr.cast::<u8>(), position + candidate.len())
        };
        if !scanner.extend(readable, codepoint_properties) {
            let cluster = scanner.info();
            return NativeClusterInfo {
                next: NativeStrCharInfo {
                    ptr: next_ptr,
                    chr: NativeCharInfo::from_bytes(candidate),
                },
                cells: libc::c_int::try_from(cluster.cells)
                    .expect("native display widths fit in a C int"),
                first_compose: cluster.first_compose,
            };
        }
    }
}

/// Checks representation conversion and the C cluster entry points.
#[cfg(test)]
mod tests {
    use super::NativeCharInfo;
    use super::NativeStrCharInfo;
    use super::utf_cluster_info;
    use super::utf_cluster_info_len;

    /// Next-character results preserve lengths, NUL, truncation, and native error markers.
    #[test]
    fn next_character_conversion_is_bounded() {
        for (input, value, len) in [
            (b"".as_slice(), -1, 1),
            (b"a", i32::from(b'a'), 1),
            (b"\0", 0, 1),
            ("😀".as_bytes(), 0x1f600, 4),
            (b"\x80", -1, 1),
            (b"\x80\x80", i32::MIN + 0x2080, 1),
            (b"\xe2A", -1, 1),
            (b"\xe2\x82", -1, 1),
        ] {
            let native = NativeCharInfo::from_bytes(input);
            assert_eq!((native.value, native.len), (value, len), "{input:x?}");
        }
    }

    /// Both APIs stop after the cluster and required lookahead, including at NUL.
    #[test]
    #[cfg(unix)]
    fn c_cluster_scans_do_not_read_the_next_page() {
        // SAFETY: sysconf reads the process's fixed page size.
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        assert!(page_size > 0);
        let page_size = page_size as usize;
        // SAFETY: Creates two private pages unrelated to existing allocations.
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
        if unsafe { libc::mprotect(mapping.add(page_size), page_size, libc::PROT_NONE) } != 0 {
            // SAFETY: Releases the mapping before reporting the protection failure.
            unsafe { libc::munmap(mapping, page_size * 2) };
            panic!("failed to protect the lookahead page");
        }
        // SAFETY: Both writable bytes end immediately before the protected page.
        let text =
            unsafe { std::slice::from_raw_parts_mut(mapping.cast::<u8>().add(page_size - 2), 2) };
        text.copy_from_slice(b"a\x80");
        let current = NativeStrCharInfo {
            ptr: text.as_ptr().cast(),
            chr: NativeCharInfo {
                value: i32::from(b'a'),
                len: 1,
            },
        };
        let mut remaining = 2;
        // SAFETY: The two input bytes and count are valid; ASCII policy storage
        // has static initialization, and no native display options are changed.
        let result = unsafe { utf_cluster_info_len(current, &mut remaining) };
        assert_eq!(remaining, 1);
        assert_eq!(result.next.ptr, current.ptr.wrapping_add(1));
        assert_eq!((result.next.chr.value, result.next.chr.len), (-1, 1));
        assert_eq!((result.cells, result.first_compose), (1, false));
        for (input, consumed, next_value, cells) in [
            (b"ax".as_slice(), 1, i32::from(b'x'), 1),
            (b"a\xe2\0", 1, -1, 1),
            (b"a\x80\x80", 1, i32::MIN + 0x2080, 1),
            (b"\xe2\0", 1, 0, 4),
            (b"\0", 0, 0, 2),
        ] {
            // SAFETY: The writable bytes end exactly at the protected page.
            let text = unsafe {
                std::slice::from_raw_parts_mut(
                    mapping.cast::<u8>().add(page_size - input.len()),
                    input.len(),
                )
            };
            text.copy_from_slice(input);
            let current = NativeStrCharInfo {
                ptr: text.as_ptr().cast(),
                chr: NativeCharInfo::from_bytes(input),
            };
            // SAFETY: The current cluster and its decoder lookahead fit these bytes.
            // No suffix beyond the next character is required; native settings stay stable.
            let result = unsafe { utf_cluster_info(current) };
            assert_eq!(result.next.ptr, current.ptr.wrapping_add(consumed));
            assert_eq!(
                (result.next.chr.value, result.next.chr.len),
                (next_value, 1)
            );
            assert_eq!((result.cells, result.first_compose), (cells, false));
        }
        // SAFETY: No borrowed input is used after releasing the complete mapping.
        assert_eq!(unsafe { libc::munmap(mapping, page_size * 2) }, 0);
    }
}
