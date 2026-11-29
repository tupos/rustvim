//! C ownership and length conventions for Windows UTF conversion.

use std::alloc::Layout;
use std::ffi::CStr;
use std::mem::MaybeUninit;
use std::ptr;
use std::ptr::NonNull;
use std::slice;

use libc::c_char;
use libc::c_int;
use libc::c_void;
use rustvim_unicode::utf::encode_utf8_as_utf16;
use rustvim_unicode::utf::encode_utf16_as_utf8;

/// Windows error for an allocation size that cannot be represented.
const ERROR_NOT_ENOUGH_MEMORY: c_int = 8;
/// Windows error for an invalid input length.
const ERROR_INVALID_PARAMETER: c_int = 87;
/// Windows error for output exceeding the conversion API's signed limit.
const ERROR_INSUFFICIENT_BUFFER: c_int = 122;

unsafe extern "C" {
    /// Allocates storage that the C caller can release with xfree().
    fn xmalloc(size: usize) -> *mut c_void;

    /// Translates a Windows error number into the corresponding libuv error.
    safe fn uv_translate_sys_error(system_error: c_int) -> c_int;
}

/// Validation failures before a converted buffer is transferred to C.
enum ConversionError {
    /// The input length is neither positive nor the NUL-terminated sentinel.
    InvalidLength,
    /// The output exceeds the original conversion API's signed length limit.
    OutputTooLong,
    /// The output allocation size cannot be represented.
    AllocationTooLarge,
}

impl ConversionError {
    /// Translates the conversion error to the status returned to C.
    fn libuv_status(self) -> c_int {
        uv_translate_sys_error(match self {
            Self::InvalidLength => ERROR_INVALID_PARAMETER,
            Self::OutputTooLong => ERROR_INSUFFICIENT_BUFFER,
            Self::AllocationTooLarge => ERROR_NOT_ENOUGH_MEMORY,
        })
    }
}

/// Measures the conversion and writes it directly to storage for xfree().
fn native_output<T: Copy>(
    units: impl Iterator<Item = T> + Clone,
    nul: T,
) -> Result<NonNull<T>, ConversionError> {
    let max_len = usize::try_from(i32::MAX).expect("a signed 32-bit length fits usize");
    let len = units.clone().take(max_len + 1).count();
    if len > max_len {
        return Err(ConversionError::OutputTooLong);
    }
    let layout = Layout::array::<T>(len + 1).map_err(|_| ConversionError::AllocationTooLarge)?;
    // SAFETY: xmalloc returns writable storage of the requested size.
    let data = NonNull::new(unsafe { xmalloc(layout.size()) }.cast::<T>())
        .expect("xmalloc returns non-null storage");
    assert!(data.is_aligned());
    // SAFETY: The new allocation is aligned, uniquely owned and sized for len + 1 slots.
    let slots =
        unsafe { slice::from_raw_parts_mut(data.cast::<MaybeUninit<T>>().as_ptr(), len + 1) };
    let mut units = units;
    for slot in &mut slots[..len] {
        slot.write(
            units
                .next()
                .expect("conversion produces its measured length"),
        );
    }
    slots[len].write(nul);
    Ok(data)
}

/// Converts UTF-8 to a NUL-terminated UTF-16 allocation owned by the C caller.
///
/// # Safety
///
/// For positive length, input must be readable for length bytes. For -1 it
/// must be readable through its first NUL. These bytes must be in one allocation,
/// remain unchanged during the call, and fit in an isize-sized byte range.
/// Output must be aligned and writable for one pointer. The caller frees a
/// successful result with xfree().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf8_to_utf16(
    input: *const c_char,
    length: c_int,
    output: *mut *mut u16,
) -> c_int {
    let input = match length {
        -1 => {
            // SAFETY: The caller provides a readable NUL-terminated byte string.
            Ok(unsafe { CStr::from_ptr(input) }.to_bytes_with_nul())
        }
        1.. => {
            let len = usize::try_from(length).expect("a positive C int fits usize");
            // SAFETY: The caller provides this many readable bytes in one allocation.
            Ok(unsafe { slice::from_raw_parts(input.cast::<u8>(), len) })
        }
        _ => Err(ConversionError::InvalidLength),
    };
    let result = input.and_then(|input| native_output(encode_utf8_as_utf16(input), 0));
    let (data, status) = match result {
        Ok(data) => (data.as_ptr(), 0),
        Err(error) => (ptr::null_mut(), error.libuv_status()),
    };
    // SAFETY: The caller provides a writable pointer slot.
    unsafe { output.write(data) };
    status
}

/// Converts UTF-16 to a NUL-terminated UTF-8 allocation owned by the C caller.
///
/// # Safety
///
/// For positive length, input must be aligned and readable for length UTF-16
/// units. For -1 it must be readable through its first NUL. These units must be
/// in one allocation, remain unchanged during the call, and fit in an isize-sized
/// byte range. Output must be aligned and writable for one pointer. The caller
/// frees a successful result with xfree().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf16_to_utf8(
    input: *const u16,
    length: c_int,
    output: *mut *mut c_char,
) -> c_int {
    let len = match length {
        -1 => {
            let mut len = 0;
            // SAFETY: The caller provides aligned, readable units through the first NUL.
            while unsafe { input.add(len).read() } != 0 {
                len += 1;
            }
            Ok(len + 1)
        }
        1.. => Ok(usize::try_from(length).expect("a positive C int fits usize")),
        _ => Err(ConversionError::InvalidLength),
    };
    let result = len.and_then(|len| {
        // SAFETY: The caller provides this many readable units in one allocation.
        let input = unsafe { slice::from_raw_parts(input, len) };
        native_output(encode_utf16_as_utf8(input), 0)
    });
    let (data, status) = match result {
        Ok(data) => (data.as_ptr().cast(), 0),
        Err(error) => (ptr::null_mut(), error.libuv_status()),
    };
    // SAFETY: The caller provides a writable pointer slot.
    unsafe { output.write(data) };
    status
}
