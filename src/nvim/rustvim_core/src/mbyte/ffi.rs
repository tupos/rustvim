//! Native option and display-property access for the renderer's Unicode adapter.

use std::ffi::CStr;

use rustvim_unicode::clusters::CodepointProperties;
use rustvim_unicode::clusters::DisplayOptions;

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
