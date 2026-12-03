//! Native Vimscript function dispatch and value handles.

use std::ptr;

use libc::c_char;
use libc::c_int;
use libc::c_void;

use crate::context::registered_context;
use crate::mbyte::mb_get_class;
use crate::mbyte::rustvim_script_iconv;
use crate::mbyte::width::WidthOverrides;
use crate::mbyte::width::WidthOverridesError;
use crate::mbyte::width::WidthRange;
use crate::mbyte::width::WidthRangeInputError;
use crate::option::check_chars_options;

/// Opaque C typval_T. Native code owns the value layout and lifetime.
#[repr(C)]
pub(crate) struct NativeTypval {
    /// Keeps the native layout private.
    _private: [u8; 0],
}

/// Opaque C list_T. Native functions own the list layout and lifetime.
#[repr(C)]
pub(crate) struct NativeList {
    /// Keeps the native layout private.
    _private: [u8; 0],
}

/// Borrowed list and item count returned by the native argument reader.
#[repr(C)]
struct NativeCellWidthList {
    /// A null handle means argument validation failed and the error was reported.
    list: *const NativeList,
    /// Number of items in the list.
    length: c_int,
}

/// Opaque handle for C's listitem_T, used as a cursor by the native reader.
#[repr(C)]
struct NativeListItem {
    /// Keeps the native layout private.
    _private: [u8; 0],
}

/// C ABI of one CellWidthRow from eval/funcs.h.
#[repr(C)]
struct NativeCellWidthRow {
    /// Current native list item, retained only to advance the iterator.
    item: *const NativeListItem,
    /// Up to three expected values and one extra numeric item.
    numbers: [i64; 4],
    /// Number of initialized values belonging to the numeric prefix.
    count: usize,
    /// Whether the outer item holds a non-null list.
    is_list: bool,
}

/// Opaque C handler for Vimscript functions backed by native API calls.
#[repr(C)]
struct NativeRpcHandler {
    /// Keeps the native layout private.
    _private: [u8; 0],
}

/// Metadata passed by value to Vimscript builtins through the C EvalFuncData ABI.
#[repr(C)]
pub(crate) union EvalFuncData {
    /// Floating-point implementation for a math builtin.
    func_float: Option<unsafe extern "C" fn(f64) -> f64>,
    /// Handler for a builtin backed by a native API function.
    func_api: *const NativeRpcHandler,
    /// Name of a Lua-backed builtin.
    func_lua: *const c_char,
    /// Null metadata for a builtin with no associated data.
    null: *mut c_void,
}

#[link(name = "nvim")]
unsafe extern "C" {
    /// Borrows a string argument and reports E1174 on a type mismatch.
    /// A valid null string returns a null pointer.
    ///
    /// # Safety
    /// Args must expose a readable native argument at idx. Call on the editor
    /// thread. A borrowed string remains valid while the argument remains live
    /// and unchanged.
    fn tv_get_string_arg(args: *const NativeTypval, idx: c_int) -> *const c_char;

    /// Coerces one argument to a string using the native Vimscript rules.
    ///
    /// # Safety
    /// Args must expose a live argument at idx. Buffer must be writable and
    /// disjoint from the arguments for capacity bytes. Call on the editor thread.
    /// The result stays readable while the argument and buffer are unchanged.
    fn tv_get_string_buf_arg(
        args: *const NativeTypval,
        idx: c_int,
        buffer: *mut c_char,
        capacity: usize,
    ) -> *const c_char;

    /// Transfers a native string allocation to the builtin result.
    ///
    /// # Safety
    /// Rettv must be a writable, exclusive return slot without an owned payload.
    /// String must be null or a NUL-terminated allocation that C can release with xfree().
    fn tv_set_owned_string_ret(rettv: *mut NativeTypval, string: *mut c_char);

    /// Writes a number to the native builtin result.
    ///
    /// # Safety
    /// Rettv must be an exclusive writable return slot initialized as VAR_NUMBER.
    fn tv_set_number_ret(rettv: *mut NativeTypval, number: i64);

    /// Validates the first setter argument and reports E714 on failure.
    ///
    /// # Safety
    /// Arg must be a readable native value on the editor thread.
    fn cellwidths_read_list(arg: *const NativeTypval) -> NativeCellWidthList;

    /// Borrows one row and copies its leading numeric values.
    ///
    /// # Safety
    /// List must be live and immutable. A null previous pointer selects the first
    /// item. Otherwise previous must be an item in the list with a successor.
    fn cellwidths_read_row(
        list: *const NativeList,
        previous: *const NativeListItem,
    ) -> NativeCellWidthRow;

    /// Reports the corresponding error for an invalid list item.
    ///
    /// # Safety
    /// Call on the editor thread with one of E1109, E1110, E1111, E1112, or E1114.
    fn cellwidths_report_input_error(error: c_int, item: c_int);

    /// Reports the offending start of an overlapping cell width range.
    ///
    /// # Safety
    /// Call on the editor thread with a validated native range endpoint.
    fn cellwidths_report_overlap(start: i64);

    /// Reports a translated option validation error.
    ///
    /// # Safety
    /// Error must be readable through its NUL. Call on the editor thread.
    fn cellwidths_report_option_error(error: *const c_char);

    /// Invalidates display state after a successful update.
    ///
    /// # Safety
    /// Call on the editor thread with initialized window state.
    fn cellwidths_redraw();

    /// Allocates a list and assigns it to the supplied return value.
    ///
    /// # Safety
    /// The caller must provide an exclusive writable return slot and run on the editor thread.
    fn tv_list_alloc_ret(rettv: *mut NativeTypval, len: isize) -> *mut NativeList;

    /// Allocates an unreferenced native list with capacity for len entries.
    ///
    /// # Safety
    /// Call on the editor thread with native list allocation initialized.
    fn tv_list_alloc(len: isize) -> *mut NativeList;

    /// Appends a numeric value to the list.
    ///
    /// # Safety
    /// The list must be live and writable on the editor thread.
    fn tv_list_append_number(list: *mut NativeList, value: i64);

    /// Appends a list as an item and retains a reference to it.
    ///
    /// # Safety
    /// Both lists must be live. The destination must be writable on the editor thread.
    fn tv_list_append_list(list: *mut NativeList, entry: *mut NativeList);
}

/// Returns the class of the first character using the current buffer.
///
/// # Safety
/// Call on the editor thread with a valid current buffer. The dispatcher must
/// supply a live first argument and an exclusive writable numeric return slot.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn f_charclass(
    args: *mut NativeTypval,
    rettv: *mut NativeTypval,
    _data: EvalFuncData,
) {
    // SAFETY: The dispatcher supplies the readable first argument.
    let text = unsafe { tv_get_string_arg(args, 0) };
    if text.is_null() {
        return;
    }

    // SAFETY: The string stays NUL-terminated and the current buffer is valid.
    let class = unsafe { mb_get_class(text) };
    // SAFETY: The dispatcher supplies the exclusive numeric return slot.
    unsafe { tv_set_number_ret(rettv, i64::from(class)) };
}

/// Returns the active cell width overrides as a Vimscript list.
///
/// # Safety
/// The dispatcher must provide an exclusive writable typval_T return slot.
/// Call on the editor thread after native list allocation is initialized.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn f_getcellwidths(
    _args: *mut NativeTypval,
    rettv: *mut NativeTypval,
    _data: EvalFuncData,
) {
    assert!(!rettv.is_null());
    // Copy the ranges so the width-table lock is released before native allocation.
    let ranges = registered_context().lock_cell_widths().ranges().to_vec();
    let length = isize::try_from(ranges.len()).expect("native list length fits ptrdiff_t");
    // SAFETY: The dispatcher supplies the writable return slot and editor state.
    let list = unsafe { tv_list_alloc_ret(rettv, length) };
    for range in ranges {
        let first =
            i64::try_from(*range.range().start()).expect("native endpoint fits varnumber_T");
        let last = i64::try_from(*range.range().end()).expect("native endpoint fits varnumber_T");
        let width = i64::try_from(usize::from(range.width())).expect("user width is one or two");
        // SAFETY: Both lists are live native allocations on the editor thread.
        unsafe {
            let entry = tv_list_alloc(3);
            tv_list_append_number(entry, first);
            tv_list_append_number(entry, last);
            tv_list_append_number(entry, width);
            tv_list_append_list(list, entry);
        }
    }
}

/// Converts the first Vimscript argument using the second and third as encodings.
///
/// # Safety
/// The dispatcher must supply three live arguments and an exclusive writable
/// return slot. Call on the editor thread while display settings are stable.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn f_iconv(
    args: *mut NativeTypval,
    rettv: *mut NativeTypval,
    _data: EvalFuncData,
) {
    // SAFETY: The dispatcher supplies an exclusive return slot without an owned payload.
    unsafe { tv_set_owned_string_ret(rettv, ptr::null_mut()) };

    // The native helper checks these buffers against NUMBUFLEN.
    const COERCION_BUFFER_LEN: usize = 65;
    let mut input_buffer = [0; COERCION_BUFFER_LEN];
    let mut from_buffer = [0; COERCION_BUFFER_LEN];
    let mut to_buffer = [0; COERCION_BUFFER_LEN];
    // SAFETY: The dispatcher provides three arguments, each with a separate
    // writable conversion buffer that stays live until conversion is complete.
    let (input, from, to) = unsafe {
        (
            tv_get_string_buf_arg(args, 0, input_buffer.as_mut_ptr(), input_buffer.len()),
            tv_get_string_buf_arg(args, 1, from_buffer.as_mut_ptr(), from_buffer.len()),
            tv_get_string_buf_arg(args, 2, to_buffer.as_mut_ptr(), to_buffer.len()),
        )
    };
    // SAFETY: All three strings remain readable through their NULs, and this
    // entry point runs on the editor thread with stable display settings.
    let result = unsafe { rustvim_script_iconv(input, from, to, ptr::null_mut()) };
    // SAFETY: The slot is still empty and the result is null or a native allocation.
    unsafe { tv_set_owned_string_ret(rettv, result) };
}

/// Installs the cell width overrides specified by one Vimscript list.
///
/// # Safety
/// The dispatcher must supply a readable argument slot whose list and items
/// remain live and immutable during the call. Call on the editor thread with
/// initialized window and option state.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn f_setcellwidths(
    args: *mut NativeTypval,
    _rettv: *mut NativeTypval,
    _data: EvalFuncData,
) {
    // SAFETY: The dispatcher supplies the readable argument and editor state.
    let NativeCellWidthList { list, length } = unsafe { cellwidths_read_list(args) };
    if list.is_null() {
        return;
    }

    let length = usize::try_from(length).expect("native list length is nonnegative");
    let mut ranges = Vec::with_capacity(length);
    let mut previous = ptr::null();
    for index in 0..length {
        // SAFETY: Each call borrows the next item in the live, immutable list.
        let row = unsafe { cellwidths_read_row(list, previous) };
        previous = row.item;
        let error = if row.is_list {
            match WidthRange::from_numbers(&row.numbers[..row.count]) {
                Ok(range) => {
                    ranges.push(range);
                    continue;
                }
                Err(WidthRangeInputError::NumberCount) => 1110,
                Err(WidthRangeInputError::ReversedRange) => 1111,
                Err(WidthRangeInputError::InvalidWidth) => 1112,
                Err(WidthRangeInputError::AsciiStart) => 1114,
            }
        } else {
            1109
        };
        let index = c_int::try_from(index).expect("the item index fits the native list length");
        // SAFETY: The dispatcher runs on the editor thread and the error is supported.
        unsafe { cellwidths_report_input_error(error, index) };
        return;
    }

    let replacement = match WidthOverrides::try_from(ranges) {
        Ok(replacement) => replacement,
        Err(WidthOverridesError::Overlap { start }) => {
            let start = i64::try_from(start).expect("native endpoint fits varnumber_T");
            // SAFETY: This is a validated endpoint and the dispatcher is on the editor thread.
            unsafe { cellwidths_report_overlap(start) };
            return;
        }
        Err(error) => unreachable!("validated width ranges: {error}"),
    };
    let installed = registered_context().update_cell_widths(replacement, || {
        // SAFETY: The dispatcher provides initialized windows and options on the editor thread.
        let error = unsafe { check_chars_options() };
        if error.is_null() {
            return true;
        }

        // SAFETY: The native checker returned a readable NUL-terminated error message.
        unsafe { cellwidths_report_option_error(error) };
        false
    });
    if installed {
        // SAFETY: The dispatcher provides initialized window state on the editor thread.
        unsafe { cellwidths_redraw() };
    }
}
