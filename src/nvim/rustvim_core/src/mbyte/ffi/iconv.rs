//! Native iconv bindings and adapters for Vim's C callers.

use std::ffi::CStr;
use std::sync::OnceLock;

use libc::c_char;
use libc::c_int;
use libc::c_void;

use super::encoding_names::EncodingKind;
use super::encoding_prefix_len;
use super::graphemes::utfc_ptr2len_len;
use super::utf_ptr2cells;
use crate::mbyte::iconv::Converted;
use crate::mbyte::iconv::Replacement;
use crate::mbyte::iconv::Step;
use crate::mbyte::iconv::StepError;
use crate::mbyte::iconv::convert;

/// Error sentinel returned by the native iconv_open function.
pub(super) const OPEN_FAILED: *mut c_void = std::ptr::without_provenance_mut(usize::MAX);

/// Result of the legacy reset probe, initialized by the first successful open.
static ICONV_WORKS: OnceLock<bool> = OnceLock::new();

unsafe extern "C" {
    /// Opens a descriptor for the source and destination names.
    ///
    /// # Safety
    ///
    /// Both pointers must identify readable NUL-terminated strings.
    #[cfg_attr(rustvim_gnu_iconv, link_name = "libiconv_open")]
    fn iconv_open(to: *const c_char, from: *const c_char) -> *mut c_void;

    /// Converts through a live descriptor or resets its shift state.
    ///
    /// # Safety
    ///
    /// The caller must satisfy the buffer and descriptor requirements of
    /// rustvim_iconv().
    #[cfg_attr(rustvim_gnu_iconv, link_name = "libiconv")]
    fn iconv(
        descriptor: *mut c_void,
        input: *mut *const c_char,
        input_left: *mut usize,
        output: *mut *mut c_char,
        output_left: *mut usize,
    ) -> usize;

    /// Closes a descriptor obtained from iconv_open().
    ///
    /// # Safety
    ///
    /// The caller owns the live descriptor and must stop using it.
    #[cfg_attr(rustvim_gnu_iconv, link_name = "libiconv_close")]
    fn iconv_close(descriptor: *mut c_void) -> c_int;

    /// Gets the calling thread's C-runtime error slot on Windows.
    ///
    /// # Safety
    ///
    /// The caller may read the returned pointer on the calling thread.
    #[cfg(windows)]
    fn _errno() -> *mut c_int;
}

/// Opens a native descriptor after stripping Vim's encoding prefixes.
///
/// # Safety
///
/// Both names must identify readable, immutable NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn my_iconv_open(to: *mut c_char, from: *mut c_char) -> *mut c_void {
    // SAFETY: The caller supplies readable NUL-terminated strings.
    let (to, from) = unsafe { (CStr::from_ptr(to), CStr::from_ptr(from)) };
    open(to, None, from, None).unwrap_or(OPEN_FAILED)
}

/// Opens a descriptor with the effective encodings selected for the conversion.
/// A missing class uses the supplied name, as required by C streaming callers.
pub(super) fn open(
    to: &CStr,
    destination: Option<EncodingKind>,
    from: &CStr,
    source: Option<EncodingKind>,
) -> Option<*mut c_void> {
    if ICONV_WORKS.get() == Some(&false) {
        return None;
    }
    let name_ptr = |spelling: &CStr, encoding| match encoding {
        Some(EncodingKind::Utf8) => c"utf-8".as_ptr(),
        _ => spelling
            .as_ptr()
            .wrapping_add(encoding_prefix_len(spelling.to_bytes())),
    };
    // SAFETY: Both names are NUL-terminated. Prefix removal stays within the
    // original strings, which remain borrowed for this call.
    let descriptor = unsafe { iconv_open(name_ptr(to, destination), name_ptr(from, source)) };
    if descriptor == OPEN_FAILED {
        return None;
    }
    if *ICONV_WORKS.get_or_init(|| {
        // SAFETY: This call owns a live, newly opened descriptor.
        unsafe { reset_probe(descriptor) }
    }) {
        return Some(descriptor);
    }
    // SAFETY: This call owns the descriptor and will not return it to the caller.
    unsafe { iconv_close(descriptor) };
    None
}

/// Tests the first descriptor for the historical reset bug that clears the output pointer.
///
/// # Safety
///
/// The descriptor must be live and exclusively owned by this call.
unsafe fn reset_probe(descriptor: *mut c_void) -> bool {
    let mut output = [0_u8; 400];
    let mut next = output.as_mut_ptr().cast();
    let mut left = output.len();
    // SAFETY: A null input requests reset, and the output array is writable.
    unsafe {
        iconv(
            descriptor,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut next,
            &mut left,
        )
    };
    !next.is_null()
}

/// Performs one native conversion call for a streaming C caller.
///
/// # Safety
///
/// The descriptor must be live and exclusively used for this call. Pointer and
/// length slots must describe readable input and disjoint writable output and
/// be writable for the updates made by iconv. A null input and input_left
/// request a shift-state reset. The caller must provide valid output slots.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rustvim_iconv(
    descriptor: *mut c_void,
    input: *mut *const c_char,
    input_left: *mut usize,
    output: *mut *mut c_char,
    output_left: *mut usize,
) -> usize {
    // SAFETY: The caller supplies the native descriptor and buffer cursors.
    unsafe { iconv(descriptor, input, input_left, output, output_left) }
}

/// Releases a converter previously returned by my_iconv_open().
///
/// # Safety
///
/// The descriptor must be live and owned by the caller, which relinquishes it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rustvim_iconv_close(descriptor: *mut c_void) -> c_int {
    // SAFETY: The caller owns this descriptor and relinquishes it.
    unsafe { iconv_close(descriptor) }
}

/// Classifies errno immediately after a failed native iconv call.
fn step_error() -> StepError {
    #[cfg(windows)]
    // SAFETY: The C runtime supplies the current thread's errno storage.
    let code = unsafe { *_errno() };
    #[cfg(not(windows))]
    let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    match code {
        libc::E2BIG => StepError::OutputFull,
        libc::EINVAL => StepError::Incomplete,
        libc::EILSEQ => StepError::Invalid,
        _ => StepError::Other,
    }
}

/// Applies the native converter to a counted string.
///
/// # Safety
///
/// The descriptor must stay live and exclusive. Input must be non-null and
/// readable for len immutable bytes in one allocation, with len <= isize::MAX.
/// Lossy recovery also requires the decoder lookahead used by utf_ptr2cells().
/// Native display options must remain stable on the editor thread.
pub(super) unsafe fn convert_string(
    descriptor: *mut c_void,
    input: *const c_char,
    len: usize,
    strict: bool,
    report_unconverted: bool,
) -> Option<Converted> {
    // SAFETY: The caller provides the whole readable counted range.
    let bytes = unsafe { std::slice::from_raw_parts(input.cast::<u8>(), len) };
    convert(
        bytes,
        strict,
        report_unconverted,
        |from, to| {
            let mut input = from.as_ptr().cast();
            let mut input_left = from.len();
            let mut output = to.as_mut_ptr().cast();
            let mut output_left = to.len();
            // SAFETY: Both slices are live and disjoint. The caller supplies
            // exclusive use of the descriptor through all retries.
            let result = unsafe {
                iconv(
                    descriptor,
                    &mut input,
                    &mut input_left,
                    &mut output,
                    &mut output_left,
                )
            };
            let status = if result == usize::MAX {
                Err(step_error())
            } else {
                Ok(())
            };
            Step {
                consumed: from.len() - input_left,
                written: to.len() - output_left,
                status,
            }
        },
        |offset, remaining| {
            // SAFETY: Recovery passes an offset within the counted input.
            let cursor = unsafe { input.add(offset) };
            let limit = c_int::try_from(remaining).unwrap_or(c_int::MAX);
            // SAFETY: The caller provides the character's lookahead and
            // stable display options for the existing native width adapters.
            let (double_width, skip) = unsafe {
                (
                    utf_ptr2cells(cursor) > 1,
                    utfc_ptr2len_len(cursor, limit) as usize,
                )
            };
            Replacement { skip, double_width }
        },
    )
}
