//! Native Vimscript function dispatch and value handles.

use libc::c_char;
use libc::c_void;

use crate::context::registered_context;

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
