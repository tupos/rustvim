//! Native adapters for editor multibyte and display policies.

pub(super) mod codepoints;
pub(super) mod graphemes;
mod iconv;
#[cfg(windows)]
mod utf;

use std::borrow::Cow;
use std::cmp::Ordering;
use std::ffi::CStr;
use std::ffi::CString;
use std::mem::MaybeUninit;

use rustvim_unicode::bom;
use rustvim_unicode::decoding::DecodeError;
use rustvim_unicode::decoding::decode;
use rustvim_unicode::decoding::sequence_len;
use rustvim_unicode::latin::LatinEncoding;
use rustvim_unicode::words::WordClass;

use self::codepoints::read_prefix;
use super::Conversion;
use super::case::CaseDirection;
use super::case::CaseMap;
use super::case::Comparison;
use super::case::LocaleWidth;
use super::case::compare_ignore_case;
use super::case::fold;
use super::case::map_case;
use super::clusters::ClusterScanner;
use super::clusters::CodepointProperties;
use super::clusters::DisplayOptions;
use super::clusters::cluster_info;
use super::clusters::string_cells_until_nul;
use super::encoding_names;
use super::encoding_names::EncodingKind;
use super::latin;
use super::latin::Converter as LatinConverter;
use super::printability;
use super::punctuation;
use super::width::WidthOptions;
use crate::defines::CVimString;
use crate::pos::LineNum;
use crate::pos::MAX_COL_NUM;
use crate::pos::Pos;

// wint_t follows the platform C runtime's wide-character ABI.
#[cfg(windows)]
type Wint = libc::c_ushort;
#[cfg(any(
    target_os = "android",
    target_os = "cygwin",
    target_os = "emscripten",
    target_os = "hurd",
    target_os = "linux",
))]
type Wint = libc::c_uint;
#[cfg(not(any(
    windows,
    target_os = "android",
    target_os = "cygwin",
    target_os = "emscripten",
    target_os = "hurd",
    target_os = "linux",
)))]
type Wint = libc::c_int;

unsafe extern "C" {
    /// Maps a wide character to uppercase in the current locale.
    ///
    /// # Safety
    /// The locale must stay stable and the value must be valid for towupper().
    fn towupper(value: Wint) -> Wint;

    /// Maps a wide character to lowercase in the current locale.
    ///
    /// # Safety
    /// The locale must stay stable and the value must be valid for towlower().
    fn towlower(value: Wint) -> Wint;
}

#[link(name = "nvim")]
unsafe extern "C" {
    /// C-owned `'casemap'` option flags.
    static mut cmp_flags: libc::c_uint;

    /// C-owned default file encoding set during startup.
    static mut fenc_default: *mut libc::c_char;

    /// Borrows the raw locale encoding name, or returns null if unavailable.
    ///
    /// # Safety
    /// Call on the editor thread and use the result before any further locale
    /// or environment lookup. The locale and environment must remain stable.
    fn os_get_locale_encoding() -> *const libc::c_char;

    /// Tests a character's keyword membership in the current buffer.
    ///
    /// # Safety
    /// Call on the editor thread while the current buffer is valid.
    fn vim_iswordc(value: libc::c_int) -> bool;

    /// C-owned Arabic-shaping setting.
    static mut p_arshape: libc::c_int;
    /// C-owned terminal-bidi setting.
    static mut p_tbidi: libc::c_int;
    /// C-owned emoji-width setting.
    static mut p_emoji: libc::c_int;
    /// C-owned ambiguous-width option; null before native option initialization.
    static mut p_ambw: *const libc::c_char;

    /// Width of an ASCII control's escape under the current display option.
    static mut dy_escape_width: libc::c_int;

    /// Returns the live buffer bytes at the current cursor position.
    ///
    /// # Safety
    /// The caller must be on the editor thread with a valid current cursor.
    fn get_cursor_pos_ptr() -> *const libc::c_char;
    /// Returns the remaining byte count before the line terminator.
    ///
    /// # Safety
    /// The caller must be on the editor thread with a valid current cursor.
    fn get_cursor_pos_len() -> libc::c_int;
    /// Displays a NUL-terminated message without retaining the pointer.
    ///
    /// # Safety
    /// The caller must be on the editor thread. Text must be readable through its NUL.
    fn msg(text: *const libc::c_char, hl_id: libc::c_int) -> bool;

    /// Allocates native storage or terminates on allocation failure.
    ///
    /// # Safety
    /// Call on the editor thread, where allocation may trigger memory recovery.
    fn xmalloc(size: usize) -> *mut libc::c_void;

    /// Releases an allocation from Neovim's allocator.
    ///
    /// # Safety
    /// The pointer must refer to a live native allocation owned by the caller.
    fn xfree(ptr: *mut libc::c_void);

    /// Copies bytes into a NUL-terminated native allocation freed by xfree().
    ///
    /// # Safety
    ///
    /// The source must be non-null and readable for len bytes.
    fn xmemdupz(data: *const libc::c_void, len: usize) -> *mut libc::c_void;
}

/// Copies counted bytes into a NUL-terminated allocation owned by the C caller.
/// The caller releases it with xfree().
fn copy_native_string(bytes: &[u8]) -> *mut libc::c_char {
    let source = if bytes.is_empty() {
        c"".as_ptr().cast()
    } else {
        bytes.as_ptr().cast()
    };
    // SAFETY: The source is readable for the entire copy, including empty names.
    unsafe { xmemdupz(source, bytes.len()).cast() }
}

/// Displays the original bytes of the cluster at the cursor for g8.
///
/// # Safety
/// Call on the editor thread with a valid cursor within the current buffer
/// line or at its terminating NUL. The line and display options must stay
/// stable while the message is formatted.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn show_utf8() {
    // SAFETY: The cursor and counted suffix refer to one live buffer line.
    // Include its NUL so a truncated sequence has the native decoder's lookahead.
    let input = unsafe {
        let len = usize::try_from(get_cursor_pos_len()).expect("cursor stays within its line");
        std::slice::from_raw_parts(get_cursor_pos_ptr().cast(), len + 1)
    };
    // SAFETY: The editor thread has exclusive access to these options.
    let arabic_ligatures = unsafe { p_arshape != 0 && p_tbidi == 0 };
    let buffer = super::format_utf8_under_cursor(input, arabic_ligatures);
    let message = CStr::from_bytes_until_nul(&buffer).expect("the byte display is NUL-terminated");
    // SAFETY: The message is owned through the call and the line is no longer borrowed.
    unsafe { msg(message.as_ptr(), 0) };
}

/// Finds an illegal byte at or after the supplied cursor. Line zero means no match.
///
/// # Safety
/// The cursor must identify a valid byte column and line through last_line.
/// encoding and file_encoding must point to readable NUL-terminated strings
/// during converter setup. read_line must return a readable, immutable buffer
/// line of its reported length plus a terminating NUL, valid until the next
/// call. Run on the editor thread with the buffer and display options stable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rustvim_find_illegal(
    cursor: Pos,
    last_line: LineNum,
    encoding: *const libc::c_char,
    file_encoding: *const libc::c_char,
    read_line: unsafe extern "C" fn(LineNum) -> CVimString,
) -> Pos {
    let no_match = Pos {
        line_num: 0,
        ..cursor
    };
    // SAFETY: The caller supplies both readable encoding names.
    let (encoding, file_encoding) =
        unsafe { (CStr::from_ptr(encoding), CStr::from_ptr(file_encoding)) };
    let converter = OwnedConverter(
        if matches!(
            native_encoding_kind(file_encoding),
            Some(
                EncodingKind::SingleByte
                    | EncodingKind::Latin1
                    | EncodingKind::Latin9
                    | EncodingKind::MacRoman
            )
        ) {
            NativeConverter::for_names(encoding, true, file_encoding, true)
                .unwrap_or(NativeConverter::NONE)
        } else {
            NativeConverter::NONE
        },
    );

    let mut column = usize::try_from(cursor.col).expect("cursor column is nonnegative");
    for line_num in cursor.line_num..=last_line {
        // SAFETY: The line number is within the caller's stable buffer.
        let line = unsafe { read_line(line_num) };
        // SAFETY: The reader keeps this line valid and immutable for this step.
        let bytes = unsafe { std::slice::from_raw_parts(line.data.cast::<u8>(), line.size) };
        let input = &bytes[column..];
        let offset = if converter.0.kind == CONV_NONE {
            super::illegal_byte_offset(input, None)
        } else {
            // C conversion starts at the current column and stops at the first NUL.
            let len = input
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(input.len());
            // SAFETY: The line includes readable lookahead through its terminator.
            // The converter guard holds the initialized descriptor.
            let converted = unsafe {
                with_native_conversion(
                    &converter.0,
                    line.data.add(column),
                    len,
                    false,
                    |bytes, _| {
                        let converted = bytes.split(|&byte| byte == 0).next().unwrap_or_default();
                        super::illegal_byte_offset(input, Some(converted))
                    },
                )
            };
            let Some(offset) = converted else {
                break;
            };
            offset
        };

        if let Some(offset) = offset {
            return Pos {
                line_num,
                col: i32::try_from(column + offset).expect("match column fits the native line"),
                col_add: 0,
            };
        }
        column = 0;
    }
    no_match
}

/// Adjusts the byte column and virtual offset in a native cursor position.
///
/// # Safety
/// line must be non-null and readable for len immutable bytes in one
/// allocation, with len the nonnegative count before the line terminator.
/// Call on the editor thread while the display settings are stable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rustvim_adjust_cursor_columns(
    line: *const libc::c_char,
    len: libc::c_int,
    cursor: Pos,
) -> Pos {
    let len = usize::try_from(len).expect("the buffer line length is nonnegative");
    // SAFETY: The caller supplies the exact readable line bytes.
    let line = unsafe { std::slice::from_raw_parts(line.cast::<u8>(), len) };
    super::adjust_cursor_columns(
        line,
        cursor,
        display_options(crate::grid::MAX_SCHAR_SIZE - 1),
        codepoint_properties,
    )
}

/// Unescapes a multibyte key into the editor's reusable buffer.
/// Advances the input pointer on success and returns null on failure.
///
/// # Safety
/// Call and read the result on the editor thread before the next successful call.
/// `input` must point to a readable and writable pointer to an immutable
/// NUL-terminated key stream. Neither may overlap the reusable buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_unescape(input: *mut *const libc::c_char) -> *const libc::c_char {
    static mut BUFFER: [libc::c_char; 5] = [0; 5];

    // SAFETY: The editor thread exclusively uses the buffer, and the caller
    // provides the valid, disjoint input required by the adapter.
    unsafe { rustvim_unescape_multibyte(input, (&raw mut BUFFER).cast()) }
}

/// Unescapes a multibyte key into the caller's buffer.
///
/// Advances the input pointer only on success, or returns null on failure.
/// # Safety
/// `input` must point to a readable and writable pointer to a NUL-terminated
/// key stream. The stream must remain readable and immutable through its
/// terminator. `output` must be non-null and writable for five bytes, disjoint
/// from the pointer and the key stream.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rustvim_unescape_multibyte(
    input: *mut *const libc::c_char,
    output: *mut libc::c_char,
) -> *const libc::c_char {
    // SAFETY: The caller supplies a readable pointer to the key stream.
    let start = unsafe { *input };
    let stream = (0..).map(|offset| {
        // SAFETY: The parser requests only bytes through the first NUL.
        unsafe { *start.cast::<u8>().add(offset) }
    });

    let Some(key) = super::unescape_multibyte(stream) else {
        return std::ptr::null();
    };

    // SAFETY: The output has room for the four bytes and terminator. The
    // consumed bytes precede the source terminator, and input is writable.
    unsafe {
        std::ptr::copy_nonoverlapping(key.bytes.as_ptr(), output.cast::<u8>(), key.bytes.len());
        *output.add(key.bytes.len()) = 0;
        *input = start.add(key.consumed);
    }
    output
}

/// Copies native width settings for a synchronous editor-thread operation.
///
/// A null ambiwidth pointer uses the single-width default during startup.
fn width_options() -> WidthOptions {
    // SAFETY: This private adapter runs on the editor thread while native option
    // storage is stable. A non-null ambiwidth pointer exposes its first byte.
    // Only copied values escape.
    unsafe {
        WidthOptions {
            double_ambiguous: p_ambw
                .as_ref()
                .is_some_and(|first| i32::from(*first) == i32::from(b'd')),
            emoji: p_emoji != 0,
        }
    }
}

/// Applies the Rust character-width policy through the existing native ABI.
///
/// ASCII and negative values preserve the native one-cell shortcut. A null
/// ambiwidth option uses the single-width default before options initialize.
///
/// # Safety
///
/// Call on the editor thread while native width options remain stable. A
/// non-null p_ambw must point to a readable option string for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_char2cells(value: libc::c_int) -> libc::c_int {
    if value < 0x80 {
        return 1;
    }
    let codepoint = u32::try_from(value).expect("non-ASCII native value is nonnegative");
    let cells = super::character_cells(codepoint, width_options());
    libc::c_int::try_from(cells).expect("native character widths fit in a C int")
}

impl From<EncodingKind> for libc::c_int {
    /// Converts an encoding class to the property bits in mbyte_defs.h.
    fn from(kind: EncodingKind) -> Self {
        const ENC_8BIT: libc::c_int = 0x01;
        const ENC_DBCS: libc::c_int = 0x02;
        const ENC_UNICODE: libc::c_int = 0x04;
        const ENC_ENDIAN_B: libc::c_int = 0x10;
        const ENC_ENDIAN_L: libc::c_int = 0x20;
        const ENC_2BYTE: libc::c_int = 0x40;
        const ENC_4BYTE: libc::c_int = 0x80;
        const ENC_2WORD: libc::c_int = 0x100;
        const ENC_LATIN1: libc::c_int = 0x200;
        const ENC_LATIN9: libc::c_int = 0x400;
        const ENC_MACROMAN: libc::c_int = 0x800;

        match kind {
            EncodingKind::SingleByte => ENC_8BIT,
            EncodingKind::DoubleByte => ENC_DBCS,
            EncodingKind::Utf8 => ENC_UNICODE,
            EncodingKind::Ucs2Be => ENC_UNICODE | ENC_ENDIAN_B | ENC_2BYTE,
            EncodingKind::Ucs2Le => ENC_UNICODE | ENC_ENDIAN_L | ENC_2BYTE,
            EncodingKind::Ucs4Be => ENC_UNICODE | ENC_ENDIAN_B | ENC_4BYTE,
            EncodingKind::Ucs4Le => ENC_UNICODE | ENC_ENDIAN_L | ENC_4BYTE,
            EncodingKind::Utf16Be => ENC_UNICODE | ENC_ENDIAN_B | ENC_2WORD,
            EncodingKind::Utf16Le => ENC_UNICODE | ENC_ENDIAN_L | ENC_2WORD,
            EncodingKind::Latin1 => ENC_8BIT | ENC_LATIN1,
            EncodingKind::Latin9 => ENC_8BIT | ENC_LATIN9,
            EncodingKind::MacRoman => ENC_8BIT | ENC_MACROMAN,
        }
    }
}

/// Returns the property bits for a canonical native encoding name.
///
/// # Safety
///
/// name must point to a readable, immutable NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn enc_canon_props(name: *const libc::c_char) -> libc::c_int {
    // SAFETY: The caller supplies the readable, immutable C string.
    let name = unsafe { CStr::from_ptr(name) };
    native_encoding_kind(name).map_or(0, libc::c_int::from)
}

/// Looks up a native encoding name, preserving the existing prefix fallback.
fn native_encoding_kind(name: &CStr) -> Option<EncodingKind> {
    let bytes = name.to_bytes();
    let text = encoding_name_prefix(bytes);
    if text.len() == bytes.len() {
        encoding_names::kind(text)
    } else {
        encoding_names::prefix_kind(text)
    }
}

/// Returns a pointer into the supplied name past a native encoding prefix.
///
/// # Safety
///
/// name must point to a readable NUL-terminated string. Its bytes must remain
/// immutable during this call. The returned pointer borrows the same storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn enc_skip(name: *mut libc::c_char) -> *mut libc::c_char {
    // SAFETY: The caller supplies the string and excludes concurrent writes.
    let name_bytes = unsafe { CStr::from_ptr(name) }.to_bytes();
    // SAFETY: The prefix ends within the original string, including its NUL.
    unsafe { name.add(encoding_prefix_len(name_bytes)) }
}

/// Returns the byte length of a native 2byte- or 8bit- prefix.
fn encoding_prefix_len(bytes: &[u8]) -> usize {
    let text = encoding_name_prefix(bytes);
    text.len() - encoding_names::skip_prefix(text).len()
}

/// Resolves an encoding name and returns a native allocation for xfree().
///
/// # Safety
/// `name` must point to a readable, immutable NUL-terminated string. Call on
/// the editor thread while the startup default remains stable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn enc_canonize(name: *mut libc::c_char) -> *mut libc::c_char {
    // SAFETY: The caller supplies the readable, immutable C string.
    let name = unsafe { CStr::from_ptr(name) };
    // SAFETY: The caller guarantees that the startup default remains stable.
    let name = unsafe { canonical_encoding_name(name.to_bytes()) };
    copy_native_string(&name)
}

/// Returns the current locale's canonical encoding in a native allocation.
/// The caller releases the returned string with xfree(). An unavailable locale
/// or invalid UTF-8 returns null.
///
/// # Safety
/// Call on the editor thread while the locale, environment, and startup default
/// remain stable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn enc_locale() -> *mut libc::c_char {
    // SAFETY: The caller guarantees a stable locale and environment.
    let locale = unsafe { os_get_locale_encoding() };
    if locale.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: The platform query returns a readable C string that stays valid
    // during parsing and copying.
    let locale = unsafe { CStr::from_ptr(locale) };
    let Some(codeset) = native_locale_codeset(locale) else {
        return std::ptr::null_mut();
    };
    // SAFETY: The caller guarantees that the startup default remains stable.
    let name = unsafe { canonical_encoding_name(codeset.as_bytes()) };
    copy_native_string(&name)
}

/// Extracts a valid locale's codeset with the existing 49-byte limit.
fn native_locale_codeset(locale: &CStr) -> Option<Cow<'_, str>> {
    let locale = locale.to_str().ok()?;
    Some(encoding_names::locale_codeset(locale, 49, |byte| {
        // SAFETY: A widened u8 is a valid input to isalnum.
        unsafe { libc::isalnum(libc::c_int::from(byte)) != 0 }
    }))
}

/// Resolves the normalized spelling or the exact `default`.
/// # Safety
/// Call on the editor thread. The startup default must remain valid and
/// immutable for as long as the returned name is borrowed.
unsafe fn canonical_encoding_name(name: &[u8]) -> Cow<'_, [u8]> {
    if name == b"default" {
        // SAFETY: The editor thread owns the startup value and its lifetime.
        let default = unsafe { fenc_default };
        if default.is_null() {
            return Cow::Borrowed(b"utf-8");
        }
        // SAFETY: A non-null startup default is a live NUL-terminated string.
        return Cow::Borrowed(unsafe { CStr::from_ptr(default) }.to_bytes());
    }
    normalize_native_encoding_name(name)
}

/// Returns the longest UTF-8 prefix of a native encoding name.
fn encoding_name_prefix(bytes: &[u8]) -> &str {
    bytes.utf8_chunks().next().map_or("", |chunk| chunk.valid())
}

/// Normalizes native spelling without discarding bytes that are invalid UTF-8.
fn normalize_native_encoding_name(bytes: &[u8]) -> Cow<'_, [u8]> {
    if bytes.is_empty() {
        return Cow::Borrowed(bytes);
    }
    let text = encoding_name_prefix(bytes);
    let tail = &bytes[text.len()..];
    if tail.is_empty() {
        return match encoding_names::normalize(text) {
            Cow::Borrowed(name) => Cow::Borrowed(name.as_bytes()),
            Cow::Owned(name) => Cow::Owned(name.into_bytes()),
        };
    }

    // An invalid byte prevents an exact match with any built-in name.
    // Legacy prefix rewrites depend only on the valid bytes before it.
    let mut normalized = encoding_names::normalize_spelling(text)
        .into_owned()
        .into_bytes();
    normalized.extend(tail.iter().map(|&byte| match byte {
        b'_' => b'-',
        byte => byte.to_ascii_lowercase(),
    }));
    Cow::Owned(normalized)
}

/// Returns the native BOM size for a buffer encoding name.
///
/// # Safety
///
/// encoding must point to a readable, immutable NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rustvim_bom_size(encoding: *const libc::c_char) -> libc::c_int {
    // SAFETY: The caller supplies a readable C string.
    let bytes = unsafe { CStr::from_ptr(encoding) }.to_bytes();
    let name = encoding_name_prefix(bytes);
    let size = if name.len() == bytes.len() {
        super::bom_size_for_encoding(name)
    } else {
        super::bom_size_for_wide_prefix(name)
    };
    libc::c_int::from(size)
}

/// Removes UTF-8 byte-order marks in place through the C ABI.
///
/// # Safety
///
/// input must be non-null and exclusively readable and writable through its
/// first NUL, within one allocation whose counted length fits in a Rust slice.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn remove_bom(input: *mut libc::c_char) {
    // SAFETY: The caller provides the readable NUL-terminated string.
    let len = unsafe { CStr::from_ptr(input) }.to_bytes().len();
    // SAFETY: The string bytes and original terminator are exclusively
    // writable. Only the length from the immutable borrow remains.
    let bytes = unsafe { std::slice::from_raw_parts_mut(input.cast::<u8>(), len + 1) };
    let kept = bom::remove_utf8(&mut bytes[..len]);
    bytes[kept] = 0;
}

/// The longest canonical spelling plus its NUL terminator.
const COMPLETION_NAME_BYTES: usize = {
    let mut longest = 0;
    let mut index = 0;
    while index < encoding_names::NAMES.len() {
        let len = encoding_names::NAMES[index].len();
        if len > longest {
            longest = len;
        }
        index += 1;
    }
    longest + 1
};

/// NUL-terminated names that C can borrow after the completion callback returns.
/// Built from the Rust names at compile time, with one row per completion index.
static COMPLETION_NAMES: [[u8; COMPLETION_NAME_BYTES]; encoding_names::NAMES.len()] = {
    let mut names = [[0; COMPLETION_NAME_BYTES]; encoding_names::NAMES.len()];
    let mut index = 0;
    while index < names.len() {
        let source = encoding_names::NAMES[index].as_bytes();
        let (destination, _) = names[index].split_at_mut(source.len());
        destination.copy_from_slice(source);
        index += 1;
    }
    names
};

/// Returns an encoding completion as a borrowed, read-only name or null.
/// The native completion callback uses a mutable pointer type and reads the name.
#[unsafe(no_mangle)]
pub extern "C" fn get_encoding_name(
    _expand: *mut libc::c_void,
    index: libc::c_int,
) -> *mut libc::c_char {
    usize::try_from(index)
        .ok()
        .and_then(|index| COMPLETION_NAMES.get(index))
        .map_or_else(std::ptr::null_mut, |name| {
            name.as_ptr().cast::<libc::c_char>().cast_mut()
        })
}

/// Folds a native value when its full Unicode fold contains one codepoint.
///
/// Invalid scalars, negative values, and legacy values beyond Unicode remain
/// unchanged. The safe implementation leaves expanding folds unchanged too.
#[unsafe(no_mangle)]
pub extern "C" fn utf_fold(value: libc::c_int) -> libc::c_int {
    map_case(value, fold)
}

/// Applies the current editor settings using the system locale when selected.
///
/// # Safety
/// Call on the editor thread with the option and locale stable. Values passed
/// to a native locale conversion must satisfy that function's input contract.
#[allow(clippy::unnecessary_cast, reason = "wint_t is c_int on some targets")]
unsafe fn map_editor_case(value: libc::c_int, direction: CaseDirection) -> libc::c_int {
    // SAFETY: The editor thread owns changes to the option.
    let flags = unsafe { cmp_flags };
    // These bits match the generated C option flags, checked in optionstr.c.
    let casemap = CaseMap {
        internal: flags & 0x01 != 0,
        keep_ascii: flags & 0x02 != 0,
    };

    casemap.map(value, direction, |width| {
        // SAFETY: The caller guarantees a stable locale and valid input for its mapping.
        unsafe {
            match (width, direction) {
                (LocaleWidth::Byte, CaseDirection::Upper) => libc::toupper(value),
                (LocaleWidth::Byte, CaseDirection::Lower) => libc::tolower(value),
                (LocaleWidth::Wide, direction) => {
                    // Preserve the native conversions through the platform's wint_t.
                    let value = value as Wint;
                    let mapped = match direction {
                        CaseDirection::Upper => towupper(value),
                        CaseDirection::Lower => towlower(value),
                    };
                    mapped as libc::c_int
                }
            }
        }
    })
}

/// Obtains the uppercase mapping under the editor's current policy.
///
/// # Safety
/// Call on the editor thread with 'casemap' and the locale stable. The value
/// must be valid for the selected C locale function if it is used.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_toupper(value: libc::c_int) -> libc::c_int {
    // SAFETY: The caller supplies stable settings and a valid native value.
    unsafe { map_editor_case(value, CaseDirection::Upper) }
}

/// Obtains the lowercase mapping under the editor's current policy.
///
/// # Safety
/// The caller must meet the same requirements as mb_toupper().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_tolower(value: libc::c_int) -> libc::c_int {
    // SAFETY: The caller supplies stable settings and a valid native value.
    unsafe { map_editor_case(value, CaseDirection::Lower) }
}

/// Tests whether the editor's uppercase mapping changes the value.
///
/// # Safety
/// The caller must meet the same requirements as mb_toupper().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_islower(value: libc::c_int) -> bool {
    // SAFETY: The caller meets the case conversion's requirements.
    let uppercase = unsafe { mb_toupper(value) };
    uppercase != value
}

/// Tests whether the editor's lowercase mapping changes the value.
///
/// # Safety
/// The caller must meet the same requirements as mb_tolower().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_isupper(value: libc::c_int) -> bool {
    // SAFETY: The caller meets the case conversion's requirements.
    let lowercase = unsafe { mb_tolower(value) };
    lowercase != value
}

/// Tests whether either of the editor's case mappings changes the value.
///
/// # Safety
/// The caller must meet the requirements of both mb_toupper() and mb_tolower().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_isalpha(value: libc::c_int) -> bool {
    // SAFETY: Both case tests use the caller's stable editor settings and value.
    unsafe { mb_islower(value) || mb_isupper(value) }
}

/// Compares strings case-insensitively through independent native byte limits.
///
/// # Safety
///
/// For each nonzero limit, the corresponding pointer must be non-null and
/// readable and immutable for that many bytes or through the first NUL,
/// whichever comes first. A zero limit does not access its pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_strnicmp(
    first: *const libc::c_char,
    second: *const libc::c_char,
    first_len: usize,
    second_len: usize,
) -> libc::c_int {
    let bytes = |input: *const libc::c_char, limit| {
        (0..limit)
            .map(move |offset| {
                // SAFETY: The limit and take_while keep reads within the
                // readable prefix through the first NUL.
                unsafe { *input.cast::<u8>().add(offset) }
            })
            .take_while(|&byte| byte != 0)
    };
    match compare_ignore_case(bytes(first, first_len), bytes(second, second_len)) {
        Comparison::EndOfInput(Ordering::Less) => -1,
        Comparison::EndOfInput(Ordering::Equal) => 0,
        Comparison::EndOfInput(Ordering::Greater) => 1,
        Comparison::Mismatch { first, second } => first - second,
    }
}

/// Compares strings case-insensitively with a common byte limit.
///
/// # Safety
/// For a nonzero limit, each pointer must be non-null and readable and
/// immutable through its first NUL or for limit bytes, whichever comes first.
/// A zero limit does not access either pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_strnicmp(
    first: *const libc::c_char,
    second: *const libc::c_char,
    limit: usize,
) -> libc::c_int {
    // SAFETY: The caller supplies both string prefixes for the shared limit.
    unsafe { utf_strnicmp(first, second, limit, limit) }
}

/// Compares NUL-terminated strings case-insensitively up to MAXCOL bytes.
///
/// # Safety
/// Both pointers must identify readable, immutable NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_stricmp(
    first: *const libc::c_char,
    second: *const libc::c_char,
) -> libc::c_int {
    let limit = usize::try_from(MAX_COL_NUM).expect("MAXCOL fits in usize");
    // SAFETY: The two C strings supply readable prefixes through NUL.
    unsafe { mb_strnicmp(first, second, limit) }
}

/// Uses editor case folding or the platform's case-sensitive byte comparison.
///
/// # Safety
/// Both pointers must identify readable, immutable NUL-terminated strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_strcmp_ic(
    ignore_case: bool,
    first: *const libc::c_char,
    second: *const libc::c_char,
) -> libc::c_int {
    // SAFETY: Both comparisons accept the caller's readable C strings.
    unsafe {
        if ignore_case {
            mb_stricmp(first, second)
        } else {
            libc::strcmp(first, second)
        }
    }
}

// Native conversion tags shared by setup and dispatch, from mbyte_defs.h.
const CONV_NONE: libc::c_int = 0;
const CONV_TO_UTF8: libc::c_int = 1;
const CONV_9_TO_UTF8: libc::c_int = 2;
const CONV_TO_LATIN1: libc::c_int = 3;
const CONV_TO_LATIN9: libc::c_int = 4;
const CONV_ICONV: libc::c_int = 5;

/// C ABI of vimconv_T from mbyte_defs.h.
#[repr(C)]
pub struct NativeConverter {
    /// CONV_* tag that native callers initialize before the first setup.
    kind: libc::c_int,
    /// Maximal expansion factor.
    factor: libc::c_int,
    /// Native iconv descriptor when kind is CONV_ICONV.
    descriptor: *mut libc::c_void,
    /// Treat invalid input as an error in lossy conversion paths.
    strict: bool,
}

impl NativeConverter {
    /// Reset state corresponding to MBYTE_NONE_CONV.
    const NONE: Self = Self {
        kind: CONV_NONE,
        factor: 1,
        descriptor: std::ptr::null_mut(),
        strict: false,
    };

    /// Selects a converter for native names and prepares its C state.
    fn for_names(
        from: &CStr,
        from_unicode_is_utf8: bool,
        to: &CStr,
        to_unicode_is_utf8: bool,
    ) -> Option<Self> {
        if from.is_empty() || to.is_empty() || from == to {
            return Some(Self::NONE);
        }

        match super::select_conversion(
            native_encoding_kind(from),
            from_unicode_is_utf8,
            native_encoding_kind(to),
            to_unicode_is_utf8,
        ) {
            Conversion::Latin(latin) => Some(Self::from(latin)),
            Conversion::Iconv {
                source,
                destination,
            } => Some(Self {
                kind: CONV_ICONV,
                factor: 4,
                descriptor: iconv::open(to, destination, from, source)?,
                ..Self::NONE
            }),
        }
    }
}

impl From<LatinConverter> for NativeConverter {
    /// Encodes the built-in converter tag and expansion factor for C.
    fn from(converter: LatinConverter) -> Self {
        let (kind, factor) = match converter {
            LatinConverter::ToUtf8(LatinEncoding::Latin1) => (CONV_TO_UTF8, 2),
            LatinConverter::ToUtf8(LatinEncoding::Latin9) => (CONV_9_TO_UTF8, 3),
            LatinConverter::FromUtf8(LatinEncoding::Latin1) => (CONV_TO_LATIN1, 1),
            LatinConverter::FromUtf8(LatinEncoding::Latin9) => (CONV_TO_LATIN9, 1),
        };
        Self {
            kind,
            factor,
            ..Self::NONE
        }
    }
}

/// Owns a temporary converter and releases its descriptor on drop.
struct OwnedConverter(NativeConverter);

impl Drop for OwnedConverter {
    /// Releases any iconv descriptor held by the converter.
    fn drop(&mut self) {
        // SAFETY: This guard owns the initialized converter. Null names reset it.
        unsafe { convert_setup(&mut self.0, std::ptr::null(), std::ptr::null()) };
    }
}

/// Canonicalizes a script encoding name after removing one native prefix.
/// Borrows the original spelling when canonicalization leaves it intact.
///
/// # Safety
/// Call on the editor thread while the startup default remains stable.
unsafe fn script_encoding_name(name: &CStr) -> Cow<'_, CStr> {
    let prefix = encoding_prefix_len(name.to_bytes());
    let name = CStr::from_bytes_with_nul(&name.to_bytes_with_nul()[prefix..])
        .expect("the suffix retains the original terminator");
    // SAFETY: The startup default stays valid while we resolve and copy the name.
    let canonical = unsafe { canonical_encoding_name(name.to_bytes()) };
    if canonical.as_ref() == name.to_bytes() {
        return Cow::Borrowed(name);
    }
    Cow::Owned(CString::new(canonical.into_owned()).expect("encoding names contain no NUL"))
}

/// Converts one string with the encoding rules of Vimscript or Lua.
/// A null length selects Vimscript's NUL-terminated input and permits an
/// unchanged result when conversion is unavailable. A non-null length selects
/// Lua's counted input and keeps wide encodings distinct from UTF-8.
///
/// # Safety
/// `from` and `to` must be readable immutable C strings. With a null `length`,
/// `input` must be a readable immutable C string. Otherwise `length` must be
/// writable and initialized to the number of readable input bytes in one
/// allocation, with a readable NUL immediately after them. The length slot
/// must be disjoint from the strings. Call on the editor thread with display
/// options and the startup default stable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rustvim_script_iconv(
    input: *const libc::c_char,
    from: *const libc::c_char,
    to: *const libc::c_char,
    length: *mut usize,
) -> *mut libc::c_char {
    // SAFETY: The caller supplies immutable C strings and a stable default.
    let (from, to) = unsafe {
        (
            script_encoding_name(CStr::from_ptr(from)),
            script_encoding_name(CStr::from_ptr(to)),
        )
    };
    let vimscript = length.is_null();
    let converter = OwnedConverter(
        NativeConverter::for_names(&from, vimscript, &to, vimscript)
            .unwrap_or(NativeConverter::NONE),
    );
    if vimscript && converter.0.kind == CONV_NONE {
        // SAFETY: Vimscript supplies a NUL-terminated string.
        let input = unsafe { CStr::from_ptr(input) };
        return copy_native_string(input.to_bytes());
    }

    // SAFETY: The guard keeps the initialized converter and descriptor live.
    // The input and length slot meet the conversion entry point's requirements.
    unsafe { string_convert(&converter.0, input, length) }
}

/// Sets up conversion between canonical names, treating wide encodings as UTF-8.
///
/// # Safety
/// The caller must meet convert_setup_ext's requirements.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn convert_setup(
    converter: *mut NativeConverter,
    from: *const libc::c_char,
    to: *const libc::c_char,
) -> libc::c_int {
    // SAFETY: The same converter and name requirements apply to both entry points.
    unsafe { convert_setup_ext(converter, from, true, to, true) }
}

/// Resets the converter and sets up conversion between the requested encodings.
/// A null or empty name, or two equal names, leaves conversion disabled.
/// Returns 1 on success or 0 for an unsupported conversion.
///
/// # Safety
/// converter must point to exclusive, writable vimconv_T storage. Its kind
/// must be initialized. For CONV_ICONV the descriptor must be initialized and
/// either live and owned by the converter or the iconv failure sentinel.
/// Non-null names must point to readable, immutable NUL-terminated strings
/// outside that storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn convert_setup_ext(
    converter: *mut NativeConverter,
    from: *const libc::c_char,
    from_unicode_is_utf8: bool,
    to: *const libc::c_char,
    to_unicode_is_utf8: bool,
) -> libc::c_int {
    // SAFETY: Only the kind is initialized on first use. When it identifies a
    // live iconv descriptor, the caller owns that descriptor and relinquishes it here.
    unsafe {
        if (*converter).kind == CONV_ICONV && (*converter).descriptor != iconv::OPEN_FAILED {
            iconv::rustvim_iconv_close((*converter).descriptor);
        }
    }

    let configured = if from.is_null() || to.is_null() {
        Some(NativeConverter::NONE)
    } else {
        // SAFETY: Both non-null names point to readable, immutable C strings.
        let (from, to) = unsafe { (CStr::from_ptr(from), CStr::from_ptr(to)) };
        NativeConverter::for_names(from, from_unicode_is_utf8, to, to_unicode_is_utf8)
    };
    let status = libc::c_int::from(configured.is_some());
    // SAFETY: The caller owns this writable storage. Write every field, including
    // the descriptor sentinel that C callers receive when setup fails.
    unsafe {
        converter.write(configured.unwrap_or(NativeConverter {
            descriptor: iconv::OPEN_FAILED,
            ..NativeConverter::NONE
        }));
    }
    status
}

/// Converts a counted or NUL-terminated string using the configured converter.
///
/// # Safety
/// The caller must meet string_convert_ext's requirements for converter,
/// input and output_len.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn string_convert(
    converter: *const NativeConverter,
    input: *const libc::c_char,
    output_len: *mut usize,
) -> *mut libc::c_char {
    // SAFETY: Both entry points have the same requirements for these arguments.
    unsafe { string_convert_ext(converter, input, output_len, std::ptr::null_mut()) }
}

/// Converts a string and optionally reports the unconverted input tail.
/// Success returns a native allocation for xfree(). Failure returns null and
/// leaves the length slots unchanged.
///
/// # Safety
/// A null output_len requires a readable, immutable NUL-terminated input.
/// Otherwise input must be readable and immutable for the initial *output_len
/// bytes in one allocation, with length <= isize::MAX. A zero counted length
/// requires no readable input or converter. With nonempty input, converter
/// must have an initialized kind. Conversions to Latin or through iconv require an
/// initialized strict flag and stable display settings on the editor thread.
/// For iconv, the descriptor and input must meet iconv::convert_string's
/// requirements. Non-null length slots must be aligned, writable, and
/// disjoint from input and converter. They may alias each other.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn string_convert_ext(
    converter: *const NativeConverter,
    input: *const libc::c_char,
    output_len: *mut usize,
    unconverted_len: *mut usize,
) -> *mut libc::c_char {
    let len = if output_len.is_null() {
        // SAFETY: Without a length slot, the caller supplies a readable C string.
        unsafe { CStr::from_ptr(input) }.count_bytes()
    } else {
        // SAFETY: The slot contains the input length on entry.
        unsafe { output_len.read() }
    };
    if len == 0 {
        return copy_native_string(&[]);
    }

    let save_lengths = |written, unconverted| {
        if let Some(remaining) = unconverted {
            // SAFETY: A converter reports a tail only if the caller supplied a slot.
            unsafe { unconverted_len.write(remaining) };
        }
        if !output_len.is_null() {
            // SAFETY: The caller supplies a writable length slot.
            unsafe { output_len.write(written) };
        }
    };

    // SAFETY: For nonempty input the caller supplies an initialized kind.
    let encoding = match unsafe { (*converter).kind } {
        CONV_TO_LATIN1 => Some(LatinEncoding::Latin1),
        CONV_TO_LATIN9 => Some(LatinEncoding::Latin9),
        _ => None,
    };
    if let Some(encoding) = encoding {
        // SAFETY: The caller supplies the immutable counted byte range.
        let input = unsafe { std::slice::from_raw_parts(input.cast::<u8>(), len) };
        if input.is_ascii() {
            let result = copy_native_string(input);
            save_lengths(len, None);
            return result;
        }

        // SAFETY: Latin conversion runs on the editor thread and len <= isize::MAX.
        // The encoded bytes fit in len bytes, with one extra byte for the NUL.
        let output = unsafe { xmalloc(len + 1).cast::<u8>() };
        // SAFETY: The fresh allocation is exclusively owned and has at least
        // len writable bytes. MaybeUninit allows those bytes to be uninitialized.
        let mut slots =
            unsafe { std::slice::from_raw_parts_mut(output.cast::<MaybeUninit<u8>>(), len) }
                .iter_mut();
        // SAFETY: The caller initializes the strict flag for Latin conversion.
        let strict = unsafe { (*converter).strict };
        let Ok(unconverted) = latin::encode_to(
            encoding,
            input,
            strict,
            !unconverted_len.is_null(),
            |value| super::character_cells(value, width_options()),
            |byte| {
                slots
                    .next()
                    .expect("Latin output fits in the input byte count")
                    .write(byte);
            },
        ) else {
            // SAFETY: The failed conversion still owns the native allocation.
            unsafe { xfree(output.cast()) };
            return std::ptr::null_mut();
        };

        let written = len - slots.len();
        // SAFETY: The allocation contains len + 1 bytes and written <= len.
        unsafe { output.add(written).write(0) };
        save_lengths(written, unconverted);
        return output.cast();
    }

    let finish = |bytes: &[u8], unconverted| {
        let result = copy_native_string(bytes);
        save_lengths(bytes.len(), unconverted);
        result
    };
    // SAFETY: The caller supplies the initialized converter and readable input.
    unsafe { with_native_conversion(converter, input, len, !unconverted_len.is_null(), finish) }
        .unwrap_or(std::ptr::null_mut())
}

/// Runs the configured conversion and lends its bytes to the caller.
///
/// # Safety
/// For nonempty input the converter and the counted input with lookahead
/// must meet the requirements of string_convert_ext(). Display settings must
/// remain stable. The callback must not invalidate the input during the call.
unsafe fn with_native_conversion<R>(
    converter: *const NativeConverter,
    input: *const libc::c_char,
    len: usize,
    report_unconverted: bool,
    use_output: impl FnOnce(&[u8], Option<usize>) -> R,
) -> Option<R> {
    if len == 0 {
        return Some(use_output(&[], None));
    }

    // SAFETY: For nonempty input the caller supplies an initialized kind.
    let latin = match unsafe { (*converter).kind } {
        CONV_TO_UTF8 => LatinConverter::ToUtf8(LatinEncoding::Latin1),
        CONV_9_TO_UTF8 => LatinConverter::ToUtf8(LatinEncoding::Latin9),
        CONV_TO_LATIN1 => LatinConverter::FromUtf8(LatinEncoding::Latin1),
        CONV_TO_LATIN9 => LatinConverter::FromUtf8(LatinEncoding::Latin9),
        CONV_ICONV => {
            // SAFETY: The caller supplies a live descriptor, readable input
            // and strict flag, and stable native display options.
            let result = unsafe {
                iconv::convert_string(
                    (*converter).descriptor,
                    input,
                    len,
                    (*converter).strict,
                    report_unconverted,
                )
            };
            return result.map(|result| use_output(&result.bytes, result.unconverted));
        }
        _ => return None,
    };

    // SAFETY: The caller supplies the immutable counted byte range.
    let input = unsafe { std::slice::from_raw_parts(input.cast::<u8>(), len) };
    // SAFETY: Only the Latin encoding path requires an initialized strict flag.
    let strict = matches!(latin, LatinConverter::FromUtf8(_)) && unsafe { (*converter).strict };
    latin
        .convert(input, strict, report_unconverted, |value| {
            super::character_cells(value, width_options())
        })
        .ok()
        .map(|result| use_output(&result.bytes, result.unconverted))
}

/// Converts a semantic word group to the number used by C callers.
fn native_word_class(class: WordClass) -> libc::c_int {
    match class {
        WordClass::Blank => 0,
        WordClass::Punctuation => 1,
        WordClass::Word => 2,
        WordClass::Emoji => 3,
        WordClass::Superscript => 0x2070,
        WordClass::Subscript => 0x2080,
        WordClass::Braille => 0x2800,
        WordClass::Hiragana => 0x3040,
        WordClass::Katakana => 0x30a0,
        WordClass::Ideograph => 0x4e00,
        WordClass::Hangul => 0xac00,
    }
}

/// Tests a byte's bit in the native keyword bitmap.
///
/// # Safety
///
/// chartab must point to four readable, aligned u64 words in one allocation.
/// The bitmap must remain immutable for the access.
unsafe fn keyword_contains(chartab: *const u64, byte: u8) -> bool {
    assert!(
        !chartab.is_null(),
        "byte classification requires a keyword bitmap"
    );
    // SAFETY: The byte selects one of the caller's four readable words.
    let word = unsafe { chartab.add(usize::from(byte / 64)).read() };
    word & (1_u64 << (byte % 64)) != 0
}

/// Classifies a codepoint using the current buffer's keyword membership.
///
/// # Safety
/// Call on the editor thread while the current buffer is valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_class(codepoint: libc::c_int) -> libc::c_int {
    native_word_class(super::word_class_for_codepoint(codepoint, |byte| {
        // SAFETY: The caller guarantees a valid current buffer on the editor thread.
        unsafe { vim_iswordc(libc::c_int::from(byte)) }
    }))
}

/// Classifies the first sequence or single byte using the current buffer.
///
/// # Safety
/// Call on the editor thread while the current buffer is valid. Input must expose
/// the first byte and, for a multibyte lead, the sequence through its last byte
/// or first invalid continuation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_get_class(input: *const libc::c_char) -> libc::c_int {
    let input = input.cast::<u8>();
    // SAFETY: The caller guarantees the first byte is readable.
    let width = sequence_len(unsafe { input.read() }).unwrap_or(1);
    // SAFETY: The readable prefix ends at this width or the first invalid continuation.
    let bytes = unsafe { read_prefix(input, width) };
    native_word_class(super::word_class_for_prefix(bytes, |byte| {
        // SAFETY: The caller guarantees a valid current buffer on the editor thread.
        unsafe { vim_iswordc(libc::c_int::from(byte)) }
    }))
}

/// Classifies a native codepoint using the supplied keyword bitmap.
///
/// # Safety
///
/// For Latin-1 values other than NUL, tab, space, and NBSP, chartab must point to
/// four aligned, readable u64 words in one allocation, immutable for the call.
/// All other values may use a null bitmap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_class_tab(codepoint: libc::c_int, chartab: *const u64) -> libc::c_int {
    native_word_class(super::word_class_for_codepoint(codepoint, |byte| {
        // SAFETY: Values reaching this closure require a readable bitmap.
        unsafe { keyword_contains(chartab, byte) }
    }))
}

/// Classifies the first sequence or single byte, preserving raw byte membership.
///
/// # Safety
///
/// input must expose the first byte and, for a multibyte lead, the remainder of
/// the sequence through its last byte or the first invalid continuation.
/// If classification uses keyword membership, chartab must point to four
/// aligned, readable u64 words in one allocation, immutable for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_get_class_tab(
    input: *const libc::c_char,
    chartab: *const u64,
) -> libc::c_int {
    let input = input.cast::<u8>();
    // SAFETY: The caller guarantees the first byte is readable.
    let width = sequence_len(unsafe { input.read() }).unwrap_or(1);
    // SAFETY: The readable prefix ends at this width or the first invalid continuation.
    let bytes = unsafe { read_prefix(input, width) };
    native_word_class(super::word_class_for_prefix(bytes, |byte| {
        // SAFETY: Keyword membership requires a readable bitmap under the caller's contract.
        unsafe { keyword_contains(chartab, byte) }
    }))
}

/// Checks whether punctuation suppresses a join space through the C ABI.
#[unsafe(no_mangle)]
pub extern "C" fn utf_eat_space(value: libc::c_int) -> bool {
    punctuation::suppresses_join_space(value)
}

/// Checks whether a value can begin a wrapped line through the C ABI.
#[unsafe(no_mangle)]
pub extern "C" fn utf_allow_break_before(value: libc::c_int) -> bool {
    punctuation::allows_break_before(value)
}

/// Checks whether a value can end a wrapped line through the C ABI.
#[unsafe(no_mangle)]
pub extern "C" fn utf_allow_break_after(value: libc::c_int) -> bool {
    punctuation::allows_break_after(value)
}

/// Checks whether wrapping can split between two values through the C ABI.
#[unsafe(no_mangle)]
pub extern "C" fn utf_allow_break(first: libc::c_int, second: libc::c_int) -> bool {
    punctuation::allows_break_between(first, second)
}

/// Applies Neovim's printability policy through the existing C ABI.
///
/// ASCII is classified by the caller. Negative values and legacy values above
/// Unicode retain the native result of true. SIMD only handles U+180B..=U+FFFF.
#[unsafe(no_mangle)]
pub extern "C" fn utf_printable(value: libc::c_int) -> bool {
    is_printable(value.cast_unsigned())
}

/// Applies the display rule using the available printability backend.
pub(super) fn is_printable(value: u32) -> bool {
    if !(0x180b..=0xffff).contains(&value) {
        return value != 0x070f;
    }
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if std::is_x86_feature_detected!("avx2") {
            // SAFETY: Runtime detection verifies AVX2 and its OS-managed register state.
            return unsafe { printability::x86::avx2(value as u16) };
        }
        if std::is_x86_feature_detected!("sse2") {
            // SAFETY: Runtime detection verifies the SSE2 requirement of this kernel.
            return unsafe { printability::x86::sse2(value as u16) };
        }
        printability::scalar(value)
    }
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        // SAFETY: This target's baseline guarantees NEON support.
        unsafe { printability::aarch64::neon(value as u16) }
    }
    #[cfg(not(any(
        target_arch = "x86",
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    {
        printability::scalar(value)
    }
}

/// Checks the first codepoint and an immediate VS16 through the native ambiguity ABI.
///
/// # Safety
///
/// input must be non-null. A non-NUL first byte requires a readable second byte.
/// The first sequence must be readable through completion or its first invalid
/// continuation. A following VS16 prefix must be readable through its first
/// mismatch or NUL when the base does not already establish ambiguity.
/// Inspected bytes must remain immutable within one allocation during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_ambiguous_width(input: *const libc::c_char) -> bool {
    let bytes = (0..).map(|offset| {
        // SAFETY: The classifier consumes only its required prefix, including
        // the two-byte initial check, and stops at NUL or the first suffix mismatch.
        // The caller guarantees each requested byte in the same allocation.
        unsafe { *input.cast::<u8>().add(offset) }
    });
    super::width::has_ambiguous_width_iter(bytes)
}

/// Checks a screen glyph for a trailing codepoint with nonzero intrinsic width.
///
/// # Safety
///
/// text must be non-null and readable for len immutable bytes in one allocation.
/// The byte count must fit in isize.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rustvim_has_spacing_tail(text: *const libc::c_char, len: usize) -> bool {
    // SAFETY: The caller supplies the initialized byte range of the glyph.
    let glyph = unsafe { std::slice::from_raw_parts(text.cast::<u8>(), len) };
    super::width::has_spacing_tail(glyph)
}

/// Captures C-owned settings as ordinary Rust values for one cluster scan.
pub(crate) fn display_options(glyph_capacity: usize) -> DisplayOptions {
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

/// Combines Rust Unicode properties with the current editor display width.
///
/// ASCII controls use the native escape width; printable ASCII occupies one
/// cell. Other decoded values use the Rust character-width policy directly.
pub(crate) fn codepoint_properties(value: u32) -> CodepointProperties {
    let cells = match value {
        0x20..=0x7e => 1,
        0..=0x7f => {
            // SAFETY: Rendering copies the native escape width on the editor
            // thread while the display option remains stable.
            let width = unsafe { dy_escape_width };
            usize::try_from(width).expect("native ASCII escape widths are nonnegative")
        }
        _ => super::character_cells(value, width_options()),
    };
    CodepointProperties::new(value, cells)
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

/// C representation of a cluster and its first decoded character.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NativeDecodedCluster {
    /// Codepoint or malformed-byte marker, with its source length.
    first: NativeCharInfo,
    /// Display width and location of the next decoded character.
    cluster: NativeClusterInfo,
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
    assert!(current.chr.len > 0 && current.chr.len <= unsafe { *remaining });
    // SAFETY: The caller supplies the input span, count, and stable settings.
    unsafe { rustvim_cluster_info_len(current.ptr, remaining) }
}

/// Measures the first cluster and deducts its byte length from the native count.
///
/// # Safety
///
/// `text` must be non-null and reference the positive count at `remaining`
/// of readable, immutable bytes in one allocation. `remaining` must be aligned,
/// readable, exclusively writable, and disjoint from the input. Native display
/// settings must be initialized and stable during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rustvim_cluster_info_len(
    text: *const libc::c_char,
    remaining: *mut libc::c_int,
) -> NativeClusterInfo {
    // SAFETY: The caller supplies aligned, readable remaining-count storage.
    let available =
        usize::try_from(unsafe { *remaining }).expect("a positive byte count is required");
    assert!(available > 0);
    // SAFETY: The caller retains this entire counted span as immutable input.
    let input = unsafe { std::slice::from_raw_parts(text.cast::<u8>(), available) };
    let cluster = cluster_info(
        input,
        display_options(crate::grid::MAX_SCHAR_SIZE - 1),
        codepoint_properties,
    )
    .expect("the counted input contains a first character");
    let tail = &input[cluster.len..];
    // SAFETY: The caller grants exclusive writable access; the result fits the original count.
    unsafe { *remaining = tail.len() as libc::c_int };
    NativeClusterInfo {
        next: NativeStrCharInfo {
            ptr: text.wrapping_add(cluster.len),
            chr: NativeCharInfo::from_bytes(tail),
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
    // SAFETY: The caller supplies the readable prefix for this width, including
    // the two-byte prefix for an illegal lead.
    unsafe { read_prefix(input, width) }
}

/// Decodes one C character from its already read lead byte.
///
/// # Safety
///
/// `text` must satisfy the prefix requirements of [`read_character`], and
/// `lead` must be its first byte.
#[inline(always)]
unsafe fn decode_native_char(text: *const libc::c_char, lead: u8) -> NativeCharInfo {
    if lead.is_ascii() {
        return NativeCharInfo {
            value: i32::from(lead),
            len: 1,
        };
    }

    // SAFETY: The caller supplies the first sequence and decoder lookahead.
    NativeCharInfo::from_bytes(unsafe { read_character(text) })
}

/// Decodes the first value and byte length, including a leading NUL.
///
/// # Safety
///
/// `text` must satisfy the readable and immutable prefix requirements of
/// [`read_character`], including lookahead for malformed input.
#[unsafe(export_name = "utf_ptr2CharInfo")]
pub unsafe extern "C" fn utf_char_info(text: *const libc::c_char) -> NativeCharInfo {
    // SAFETY: The caller supplies the readable first byte and required prefix.
    unsafe { decode_native_char(text, *text.cast::<u8>()) }
}

/// Pairs the source pointer with its first decoded value and byte length.
///
/// # Safety
///
/// `text` must satisfy the readable and immutable prefix requirements of
/// [`read_character`], including lookahead for malformed input.
#[unsafe(export_name = "utf_ptr2StrCharInfo")]
pub unsafe extern "C" fn utf_str_char_info(text: *const libc::c_char) -> NativeStrCharInfo {
    // SAFETY: The caller supplies the readable first byte and required prefix.
    let chr = unsafe { decode_native_char(text, *text.cast::<u8>()) };
    NativeStrCharInfo { ptr: text, chr }
}

/// Decodes the first character and scans its cluster for the C redraw loop.
///
/// # Safety
///
/// `text` must be non-null and readable through the cluster and its next
/// character, or through the first NUL. The input and settings must meet the
/// allocation, decoder lookahead, and stability requirements of [`utf_cluster_info`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rustvim_decode_cluster(text: *const libc::c_char) -> NativeDecodedCluster {
    // SAFETY: The caller supplies a readable first byte.
    let first_byte = unsafe { *text.cast::<u8>() };
    // SAFETY: The caller supplies the first sequence and decoder lookahead.
    let first = unsafe { decode_native_char(text, first_byte) };
    let current = NativeStrCharInfo {
        ptr: text,
        chr: first,
    };
    // SAFETY: The input and its decoded first character meet the scanner's contract.
    let cluster = unsafe { cluster_from_decoded(current, first_byte) };
    NativeDecodedCluster { first, cluster }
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
    let first = unsafe { *current.ptr.cast::<u8>() };
    // SAFETY: The caller supplies the decoded first character and readable lookahead.
    unsafe { cluster_from_decoded(current, first) }
}

/// Scans a cluster with its first character already decoded.
///
/// # Safety
///
/// `current` must satisfy the requirements of [`utf_cluster_info`] and `first`
/// must be the byte at `current.ptr`.
#[inline(always)]
unsafe fn cluster_from_decoded(current: NativeStrCharInfo, first: u8) -> NativeClusterInfo {
    if first == 0 {
        return NativeClusterInfo {
            next: current,
            cells: libc::c_int::try_from(codepoint_properties(0).cells)
                .expect("native display widths fit in a C int"),
            first_compose: false,
        };
    }

    if (b' '..=b'~').contains(&first) {
        let next_ptr = current.ptr.wrapping_add(1);
        // SAFETY: After a non-NUL ASCII byte the caller supplies readable lookahead.
        let next_byte = unsafe { *next_ptr.cast::<u8>() };
        if next_byte.is_ascii() {
            // Printable ASCII occupies one cell and ends before an ASCII successor.
            return NativeClusterInfo {
                next: NativeStrCharInfo {
                    ptr: next_ptr,
                    chr: NativeCharInfo {
                        value: i32::from(next_byte),
                        len: 1,
                    },
                },
                cells: 1,
                first_compose: false,
            };
        }
    }

    // SAFETY: The non-NUL input satisfies the scanner's prefix and settings requirements.
    unsafe { scan_native_cluster(current) }
}

/// Scans a non-NUL cluster using the full grapheme and display-width rules.
///
/// # Safety
///
/// `current` must satisfy the requirements of [`utf_cluster_info`] and start
/// with a non-NUL byte.
#[inline(never)]
unsafe fn scan_native_cluster(current: NativeStrCharInfo) -> NativeClusterInfo {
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

/// Measures one C cluster, preserving escape widths and leading-NUL behavior.
///
/// # Safety
///
/// text must satisfy the readable, immutable prefix and native-setting
/// requirements of utf_cluster_info(). No terminator beyond that prefix is needed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ptr2cells(text: *const libc::c_char) -> libc::c_int {
    // SAFETY: The caller supplies the first sequence and required decoder lookahead.
    let first = unsafe { read_character(text) };
    let current = NativeStrCharInfo {
        ptr: text,
        chr: NativeCharInfo::from_bytes(first),
    };
    // SAFETY: The decoded first character and remaining prefix meet the scanner contract.
    unsafe { utf_cluster_info(current) }.cells
}

/// Measures one C cluster, treating every raw ASCII byte as one cell.
///
/// # Safety
///
/// text must have a readable first byte. Non-ASCII input must also satisfy
/// ptr2cells() requirements for the cluster, lookahead, and native settings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_ptr2cells(text: *const libc::c_char) -> libc::c_int {
    // SAFETY: The caller guarantees a readable first byte.
    if unsafe { *text.cast::<u8>() } < 0x80 {
        return 1;
    }
    // SAFETY: The caller guarantees the full non-ASCII cluster prefix.
    unsafe { ptr2cells(text) }
}

/// Measures display cells up to the first NUL, including unprintable escapes.
/// Widths above the C return range are capped at INT_MAX.
///
/// # Safety
///
/// text must be non-null and immutable through a NUL terminator in one
/// allocation that fits in a Rust slice. Queried native settings must be
/// initialized and must not change concurrently.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_string2cells(text: *const libc::c_char) -> libc::c_int {
    // SAFETY: The caller retains an immutable, readable NUL-terminated string.
    let input = unsafe { CStr::from_ptr(text) }.to_bytes();
    let cells = string_cells_until_nul(
        input,
        display_options(crate::grid::MAX_SCHAR_SIZE - 1),
        codepoint_properties,
    );
    libc::c_int::try_from(cells).unwrap_or(libc::c_int::MAX)
}

/// Measures a C byte range with escape widths, including embedded NULs.
///
/// The size_t-to-int conversion stays at this boundary to preserve the native
/// count behavior. Widths above the C return range are capped at INT_MAX.
///
/// # Safety
///
/// text must be non-null and immutable for the positive signed-int conversion
/// of size bytes in one allocation. Queried native settings must be initialized
/// and must not change concurrently.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_string2cells_len(
    text: *const libc::c_char,
    size: libc::size_t,
) -> libc::c_int {
    let count = (size as libc::c_int).max(0) as usize;
    if count == 0 {
        return 0;
    }
    // SAFETY: The caller retains exactly this readable, immutable counted prefix.
    let input = unsafe { std::slice::from_raw_parts(text.cast::<u8>(), count) };
    libc::c_int::try_from(super::string_cells(input)).unwrap_or(libc::c_int::MAX)
}

/// Checks native encoding, case, word classification, and display entry points.
#[cfg(test)]
mod tests {
    use std::mem::MaybeUninit;
    use std::ptr::null;

    use super::CONV_9_TO_UTF8;
    use super::CONV_ICONV;
    use super::CONV_NONE;
    use super::CONV_TO_LATIN1;
    use super::CONV_TO_LATIN9;
    use super::CONV_TO_UTF8;
    use super::NativeCharInfo;
    use super::NativeConverter;
    use super::NativeStrCharInfo;
    use super::convert_setup;
    use super::convert_setup_ext;
    use super::iconv;
    use super::mb_get_class_tab;
    use super::mb_strcmp_ic;
    use super::mb_stricmp;
    use super::mb_string2cells;
    use super::mb_string2cells_len;
    use super::mb_strnicmp;
    use super::native_locale_codeset;
    use super::normalize_native_encoding_name;
    use super::printability;
    use super::ptr2cells;
    use super::remove_bom;
    use super::rustvim_bom_size;
    use super::string_convert_ext;
    use super::utf_allow_break;
    use super::utf_allow_break_after;
    use super::utf_allow_break_before;
    use super::utf_ambiguous_width;
    use super::utf_class_tab;
    use super::utf_cluster_info;
    use super::utf_cluster_info_len;
    use super::utf_eat_space;
    use super::utf_fold;
    use super::utf_ptr2cells;
    use super::utf_strnicmp;
    use super::xfree;

    /// Built-in Latin converters retain their native tags and expansion factors.
    #[test]
    fn conversion_setup_preserves_latin_expansion_factors() {
        for (from, to, kind, factor) in [
            (c"latin1", c"utf-8", 1, 2),
            (c"iso-8859-15", c"utf-8", 2, 3),
            (c"utf-8", c"latin1", 3, 1),
            (c"utf-8", c"iso-8859-15", 4, 1),
        ] {
            let mut converter = MaybeUninit::<NativeConverter>::uninit();
            let ptr = converter.as_mut_ptr();
            // SAFETY: Initialize only the kind as C callers do. Setup initializes
            // the entire converter, and both names are NUL-terminated literals.
            let (status, converter) = unsafe {
                (*ptr).kind = CONV_NONE;
                let status = convert_setup(ptr, from.as_ptr(), to.as_ptr());
                (status, converter.assume_init())
            };
            assert_eq!(status, 1);
            assert_eq!(converter.kind, kind, "{from:?} to {to:?}");
            assert_eq!(converter.factor, factor, "{from:?} to {to:?}");
        }
    }

    /// Wide encoding flags independently control source and destination handling.
    #[test]
    fn conversion_setup_honors_wide_encoding_options() {
        let mut converter = NativeConverter::NONE;
        for (from, to, from_as_utf8, to_as_utf8, kind) in [
            (c"utf-16le", c"latin1", false, true, CONV_ICONV),
            (c"utf-16le", c"latin1", true, false, CONV_TO_LATIN1),
            (c"latin1", c"utf-16le", true, false, CONV_ICONV),
            (c"latin1", c"utf-16le", false, true, CONV_TO_UTF8),
        ] {
            // SAFETY: Setup receives exclusive converter storage and valid names.
            let status = unsafe {
                convert_setup_ext(
                    &mut converter,
                    from.as_ptr(),
                    from_as_utf8,
                    to.as_ptr(),
                    to_as_utf8,
                )
            };
            assert_eq!(status, 1);
            assert_eq!(converter.kind, kind);
        }
    }

    /// A failed reconfiguration resets an active converter and its strictness.
    #[test]
    fn conversion_setup_resets_active_iconv_on_failure() {
        let mut converter = NativeConverter::NONE;
        // SAFETY: The converter is exclusive, and non-null names are C literals.
        unsafe {
            assert_eq!(
                convert_setup_ext(
                    &mut converter,
                    c"utf-8".as_ptr(),
                    false,
                    c"utf-16le".as_ptr(),
                    false,
                ),
                1
            );
            assert_eq!(converter.kind, CONV_ICONV);
            converter.strict = true;

            assert_eq!(
                convert_setup(
                    &mut converter,
                    c"utf-8".as_ptr(),
                    c"rustvim-unknown-encoding".as_ptr(),
                ),
                0
            );
            assert_eq!(converter.kind, CONV_NONE);
            assert_eq!(converter.factor, 1);
            assert_eq!(converter.descriptor, iconv::OPEN_FAILED);
            assert!(!converter.strict);

            assert_eq!(convert_setup(&mut converter, null(), null()), 1);
            assert!(converter.descriptor.is_null());
        }
    }

    /// The built-in dispatcher preserves counted NULs, strict errors, and tail lengths.
    #[test]
    fn conversion_dispatch_preserves_counted_latin_results() {
        for (kind, input, strict, expected, tail) in [
            (
                CONV_9_TO_UTF8,
                b"\xa4\0Z".as_slice(),
                false,
                Some("€\0Z".as_bytes()),
                99,
            ),
            (
                CONV_TO_LATIN9,
                "€\0Z".as_bytes(),
                true,
                Some(b"\xa4\0Z".as_slice()),
                99,
            ),
            (
                CONV_TO_LATIN1,
                b"A\0Z".as_slice(),
                true,
                Some(b"A\0Z".as_slice()),
                99,
            ),
            (CONV_TO_LATIN1, b"A\xe2(", false, Some(b"A".as_slice()), 2),
            (CONV_TO_LATIN1, "A界".as_bytes(), true, None, 99),
        ] {
            let converter = NativeConverter {
                kind,
                strict,
                ..NativeConverter::NONE
            };
            let mut output_len = input.len();
            let mut unconverted = 99;
            // SAFETY: All inputs and length slots are valid. The built-in paths
            // use no iconv descriptor or native display width for these cases.
            let result = unsafe {
                string_convert_ext(
                    &converter,
                    input.as_ptr().cast(),
                    &mut output_len,
                    &mut unconverted,
                )
            };
            assert_eq!(result.is_null(), expected.is_none());
            assert_eq!(unconverted, tail);
            let Some(expected) = expected else {
                assert_eq!(output_len, input.len());
                continue;
            };
            assert_eq!(output_len, expected.len());
            // SAFETY: Success returns output_len bytes plus a NUL in one allocation.
            let output = unsafe { std::slice::from_raw_parts(result.cast::<u8>(), output_len + 1) };
            assert_eq!(&output[..output_len], expected);
            assert_eq!(output[output_len], 0);
            // SAFETY: The allocation is no longer borrowed and this test owns it.
            unsafe { xfree(result.cast()) };
        }

        let mut output_len = 0;
        let mut unconverted = 99;
        // SAFETY: Zero counted length requires only the writable length slots.
        let empty =
            unsafe { string_convert_ext(null(), null(), &mut output_len, &mut unconverted) };
        assert!(!empty.is_null());
        // SAFETY: The test owns the returned NUL-terminated empty string.
        unsafe {
            assert_eq!(empty.read(), 0);
            xfree(empty.cast());
        }
        assert_eq!((output_len, unconverted), (0, 99));
    }

    /// The C boundary preserves signed values and values outside the scalar range.
    #[test]
    fn native_folding_preserves_invalid_values() {
        for value in [
            i32::MIN,
            -1,
            0,
            0xd800,
            0xdbff,
            0xdc00,
            0xdfff,
            0x110000,
            9_000_000,
            i32::MAX,
        ] {
            assert_eq!(utf_fold(value), value, "{value:#x}");
        }
    }

    /// Checks exact C results, including byte fallback and legacy end markers.
    #[test]
    fn comparison_preserves_neovim_byte_rules() {
        let cases: &[(&[u8], &[u8], i32)] = &[
            (b"A", b"Z", -25),
            ("K".as_bytes(), b"k", 0),
            ("Ã".as_bytes(), "ã".as_bytes(), 0),
            (b"A\0x", b"a\0Y", 0),
            (b"\xc0\x80Z", b"", 0),
            (b"a", b"a\x80", -1),
            (b"\xc3", "Ã".as_bytes(), -1),
            (b"\xe0\x83\xa0", "à".as_bytes(), 29),
            (b"abc\x80DEF", b"ABC\x80def", -32),
            ("Ｚ".as_bytes(), b"\xef\xbc\xff", 1),
            (b"\xfd\xbf\xbf\xbf\xbf\xbf", b"a", i32::MAX - 97),
        ];

        for &(first, second, expected) in cases {
            // SAFETY: Each byte limit is the corresponding slice's length.
            let (actual, reversed) = unsafe {
                (
                    utf_strnicmp(
                        first.as_ptr().cast(),
                        second.as_ptr().cast(),
                        first.len(),
                        second.len(),
                    ),
                    utf_strnicmp(
                        second.as_ptr().cast(),
                        first.as_ptr().cast(),
                        second.len(),
                        first.len(),
                    ),
                )
            };
            assert_eq!(actual, expected, "{first:x?} {second:x?}");
            assert_eq!(reversed, -expected, "{second:x?} {first:x?}");
        }
    }

    /// Checks independently bounded, NUL-terminated, and empty native inputs.
    #[test]
    fn comparison_reads_only_within_each_native_input() {
        let kelvin = "K".as_bytes();
        let lower = c"k";
        // SAFETY: kelvin supplies the exact counted bytes and lower has a NUL
        // terminator. The null pointer is passed with a zero limit.
        unsafe {
            assert_eq!(
                utf_strnicmp(kelvin.as_ptr().cast(), lower.as_ptr(), 3, usize::MAX),
                0
            );
            assert_eq!(
                utf_strnicmp(kelvin.as_ptr().cast(), lower.as_ptr(), 2, 1),
                119
            );
            assert_eq!(utf_strnicmp(std::ptr::null(), lower.as_ptr(), 0, 1), -1);
        }
    }

    /// The wrappers retain their byte limit and compare with the selected case mode.
    #[test]
    fn comparison_wrappers_preserve_bounds_and_case_mode() {
        let first = c"Åx".as_ptr();
        let second = c"åz".as_ptr();
        // SAFETY: Both strings are terminated literals. A zero byte limit
        // also allows null pointers because the comparator never reads them.
        unsafe {
            assert_eq!(mb_strnicmp(std::ptr::null(), std::ptr::null(), 0), 0);
            assert_eq!(mb_strnicmp(first, second, 2), 0);
            assert_eq!(mb_stricmp(first, second), -2);
            assert_eq!(mb_strcmp_ic(true, first, second), -2);
            assert_eq!(
                mb_strcmp_ic(false, first, second),
                libc::strcmp(first, second)
            );
        }
    }

    /// A malformed name may match a wide-encoding prefix.
    #[test]
    fn bom_size_uses_exact_utf8_name_and_wide_prefixes() {
        let cases: &[(&[u8], libc::c_int)] = &[
            (b"\xff\0", 0),
            (b"utf-8\xff\0", 0),
            (b"utf-16\xff\0", 2),
            (b"ucs-4\xff\0", 4),
        ];
        for &(name, expected) in cases {
            // SAFETY: Each test name includes a readable NUL terminator.
            assert_eq!(unsafe { rustvim_bom_size(name.as_ptr().cast()) }, expected);
        }
    }

    /// Removal terminates the compacted string and preserves storage after NUL.
    #[test]
    fn remove_bom_stops_at_the_first_native_nul() {
        let mut bytes = *b"A\xef\xbb\xbfB\0\xef\xbb\xbf\0";
        // SAFETY: This array exclusively owns the writable terminated string.
        unsafe { remove_bom(bytes.as_mut_ptr().cast()) };
        assert_eq!(&bytes[..3], b"AB\0");
        assert_eq!(&bytes[6..], b"\xef\xbb\xbf\0");
    }

    /// The locale adapter accepts valid UTF-8 and rejects malformed names.
    #[test]
    fn locale_codeset_requires_utf8_at_the_boundary() {
        assert_eq!(
            native_locale_codeset(c"en_US.UTF-8@modifier").as_deref(),
            Some("utf-8")
        );
        assert!(native_locale_codeset(c"en_US.UTF-8\xff").is_none());
    }

    /// Locale suffixes and encoding aliases are resolved in the same path.
    #[test]
    fn locale_codeset_aliases_use_the_canonical_spelling() {
        let codeset = native_locale_codeset(c"en_US.ISO8859-1@modifier").expect("valid locale");
        assert_eq!(
            normalize_native_encoding_name(codeset.as_bytes()).as_ref(),
            b"latin1"
        );
    }

    /// Invalid byte names retain their bytes and use ASCII spelling rules.
    #[test]
    fn encoding_names_preserve_invalid_bytes_at_the_boundary() {
        let cases: &[(&[u8], &[u8])] = &[
            (b"\xff_A", b"\xff-a"),
            (b"8BIT_Private_\xff", b"8bit-private-\xff"),
            (b"UTF8\xff", b"utf8\xff"),
            (b"2byte-ISO8859\xff_A", b"2byte-iso-8859\xff-a"),
            (b"8bit-microsoft-cp\xff", b"8bit-cp\xff"),
        ];
        for &(name, expected) in cases {
            assert_eq!(
                normalize_native_encoding_name(name).as_ref(),
                expected,
                "{name:?}"
            );
        }
    }

    /// Compares every BMP bit pattern, excluding U+070F handled by the entrypoint.
    #[cfg(any(
        target_arch = "x86",
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    ))]
    fn check_printability_kernel(check: impl Fn(u16) -> bool) {
        for value in 0..=u16::MAX {
            let expected = value == 0x070f || printability::scalar(u32::from(value));
            assert_eq!(check(value), expected, "U+{value:04X}");
        }
    }

    /// NEON preserves all eight native intervals, including signed 16-bit boundaries.
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    #[test]
    fn neon_printability_matches_scalar() {
        check_printability_kernel(|value| {
            // SAFETY: This target's baseline guarantees NEON support.
            unsafe { printability::aarch64::neon(value) }
        });
    }

    /// SSE2 preserves all native intervals on CPUs that support its instructions.
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    #[test]
    fn sse2_printability_matches_scalar() {
        if std::is_x86_feature_detected!("sse2") {
            check_printability_kernel(|value| {
                // SAFETY: Runtime detection verified SSE2 before entering this loop.
                unsafe { printability::x86::sse2(value) }
            });
        }
    }

    /// AVX2's combined comparison preserves both halves of the native interval mask.
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    #[test]
    fn avx2_printability_matches_scalar() {
        if std::is_x86_feature_detected!("avx2") {
            check_printability_kernel(|value| {
                // SAFETY: Runtime detection verified AVX2 and its OS-managed register state.
                unsafe { printability::x86::avx2(value) }
            });
        }
    }

    /// The exported predicate retains its result for legacy signed inputs.
    #[test]
    fn printability_export_preserves_signed_values() {
        for value in [i32::MIN, -1, 0, 0x070f, 0xd800, 0x110000, i32::MAX] {
            assert_eq!(
                super::utf_printable(value),
                printability::scalar(value as u32),
                "{value:#x}"
            );
        }
    }

    /// Measures a complete scalar entrypoint, retaining indirect-call overhead.
    fn measure_printability(check: fn(i32) -> bool, input: &[i32]) -> f64 {
        let check = std::hint::black_box(check);
        let mut best = f64::INFINITY;
        for _ in 0..5 {
            let start = std::time::Instant::now();
            let mut printable = 0;
            for _ in 0..100_000 {
                for &value in input {
                    printable += usize::from(check(std::hint::black_box(value)));
                }
            }
            std::hint::black_box(printable);
            let calls = 100_000 * input.len();
            best = best.min(start.elapsed().as_nanos() as f64 / calls as f64);
        }
        best
    }

    /// Compares complete entrypoints on representative inputs when run manually in release mode.
    #[test]
    #[ignore = "manual release-mode benchmark; run with --ignored --nocapture"]
    fn benchmark_printability_backends() {
        for (name, input) in [
            (
                "mixed text",
                [
                    0x41, 0x3bb, 0x416, 0x4e2d, 0x6587, 0x1f9d1, 0x1f600, 0x10ffff,
                ],
            ),
            (
                "ordinary BMP",
                [
                    0x180a, 0x2000, 0x202f, 0x2070, 0x3000, 0x4e2d, 0x6587, 0xe000,
                ],
            ),
            (
                "excluded",
                [
                    0x70f, 0x180b, 0x200d, 0x202a, 0x2060, 0xd800, 0xfeff, 0xffff,
                ],
            ),
            (
                "boundaries",
                [
                    0x200a, 0x200b, 0x200f, 0x2010, 0xd7ff, 0xd800, 0xdfff, 0xe000,
                ],
            ),
        ] {
            println!(
                "{name}: scalar {:.2} ns/call, dispatch {:.2} ns/call",
                measure_printability(|value| printability::scalar(value as u32), &input),
                measure_printability(|value| super::utf_printable(value), &input),
            );
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            {
                if std::is_x86_feature_detected!("sse2") {
                    println!(
                        "{name}: SSE2 {:.2} ns/call",
                        measure_printability(
                            |value| {
                                let value = value as u32;
                                if !(0x180b..=0xffff).contains(&value) {
                                    return value != 0x070f;
                                }
                                // SAFETY: Runtime detection verified SSE2 for every call in this measurement.
                                unsafe { printability::x86::sse2(value as u16) }
                            },
                            &input
                        ),
                    );
                }
                if std::is_x86_feature_detected!("avx2") {
                    println!(
                        "{name}: AVX2 {:.2} ns/call",
                        measure_printability(
                            |value| {
                                let value = value as u32;
                                if !(0x180b..=0xffff).contains(&value) {
                                    return value != 0x070f;
                                }
                                // SAFETY: Runtime detection verified AVX2 and its OS-managed register state.
                                unsafe { printability::x86::avx2(value as u16) }
                            },
                            &input
                        ),
                    );
                }
            }
        }
    }

    /// Raw pointers need only the prefix establishing ambiguity or ending lookahead.
    #[test]
    fn ambiguity_adapter_preserves_required_prefixes() {
        for (input, expected) in [
            (b"\0".as_slice(), false),
            (b"A\0", false),
            (b"AB", false),
            ("α".as_bytes(), true),
            ("©".as_bytes(), true),
            ("🌾".as_bytes(), true),
            ("界\0".as_bytes(), false),
            (b"\xff\xef\xb8\x8f", true),
            (b"A\xef\xb8X", false),
            (b"\xed\xa0\x80\0", false),
            (b"\xf8\x80\x80\x8e\xb1", true),
        ] {
            // SAFETY: Each immutable array contains the exact prefix needed for
            // the early property result, NUL, or failed selector comparison.
            assert_eq!(
                unsafe { utf_ambiguous_width(input.as_ptr().cast()) },
                expected,
                "{input:x?}",
            );
        }
    }

    /// Non-scalars impose no punctuation restriction on either side of a break.
    #[test]
    fn punctuation_exports_preserve_non_scalar_values() {
        for value in [i32::MIN, -1, 0xd800, 0x110000, i32::MAX] {
            assert!(!utf_eat_space(value));
            assert!(utf_allow_break_before(value));
            assert!(utf_allow_break_after(value));
            assert!(utf_allow_break(value, value));
            assert!(!utf_allow_break(0x300c, value)); // 「 stays with the next value.
            assert!(!utf_allow_break(value, 0x300d)); // 」 stays with the previous value.
        }
    }

    /// Every Latin-1 bit position reaches the native keyword or punctuation class.
    #[test]
    fn word_class_adapter_reads_keyword_bitmap() {
        for value in 1..=u8::MAX {
            if matches!(value, 9 | 32 | 160) {
                continue;
            }
            let mut keywords = [0_u64; 4];
            keywords[usize::from(value / 64)] = 1 << (value % 64);
            // SAFETY: Both calls borrow the full initialized four-word bitmap.
            assert_eq!(
                unsafe { utf_class_tab(i32::from(value), keywords.as_ptr()) },
                2,
                "{value:#x}"
            );
            keywords.fill(0);
            // SAFETY: The initialized bitmap remains readable for this call.
            assert_eq!(
                unsafe { utf_class_tab(i32::from(value), keywords.as_ptr()) },
                1,
                "{value:#x}"
            );
        }
    }

    /// Fixed blanks, Unicode groups, and legacy integers never access an unused bitmap.
    #[test]
    fn word_class_adapter_accepts_unused_null_bitmap() {
        for (value, expected) in [
            (i32::MIN, 1),
            (-1, 1),
            (0, 0),
            (9, 0),
            (32, 0),
            (160, 0),
            (0x100, 2),
            (0x1680, 0),
            (0x203c, 3),
            (0x2070, 0x2070),
            (0x2080, 0x2080),
            (0x2800, 0x2800),
            (0x3040, 0x3040),
            (0x30a0, 0x30a0),
            (0x4e00, 0x4e00),
            (0xac00, 0xac00),
            (0xd800, 2),
            (0xdfff, 2),
            (0x1f02c, 1),
            (0x1f600, 3),
            (0x110000, 2),
            (i32::MAX, 2),
        ] {
            // SAFETY: These values select paths that never read the keyword bitmap.
            assert_eq!(
                unsafe { utf_class_tab(value, std::ptr::null()) },
                expected,
                "{value:#x}"
            );
        }
    }

    /// Raw NBSP uses the bitmap, while decoded NBSP belongs to the blank class.
    #[test]
    fn pointer_word_class_distinguishes_raw_bytes_from_decoded_values() {
        let mut keywords = [0_u64; 4];
        for byte in [0xa0, 0xc3] {
            keywords[byte / 64] |= 1 << (byte % 64);
        }
        for (input, expected) in [
            (b"\xa0".as_slice(), 2),
            (b"\xc2\xa0", 0),
            (c"\xc3".to_bytes_with_nul(), 2),
            (b"\xc3\xa9", 1),
            ("界".as_bytes(), 0x4e00),
        ] {
            // SAFETY: The first sequence or its first invalid continuation is
            // readable and the bitmap is initialized for the call.
            assert_eq!(
                unsafe { mb_get_class_tab(input.as_ptr().cast(), keywords.as_ptr()) },
                expected,
                "{input:x?}"
            );
        }
    }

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

    /// Cluster and width APIs stop after their required bytes, including at NUL.
    #[test]
    #[cfg(unix)]
    fn c_cluster_and_width_scans_do_not_read_the_next_page() {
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

        let invalid = result.next.ptr;
        // SAFETY: Only the final malformed byte is readable before the protected page.
        // The count is writable and the same native settings remain stable.
        let result = unsafe { super::rustvim_cluster_info_len(invalid, &mut remaining) };
        assert_eq!(remaining, 0);
        assert_eq!(result.next.ptr, invalid.wrapping_add(1));
        assert_eq!((result.next.chr.value, result.next.chr.len), (-1, 1));
        assert_eq!((result.cells, result.first_compose), (4, false));

        for (input, consumed, next_value, cells, counted_cells, terminated_cells) in [
            (b"ax".as_slice(), 1, i32::from(b'x'), 1, 2, None),
            (b"a\0", 1, 0, 1, 3, Some(1)),
            (b"\ta", 1, i32::from(b'a'), 2, 3, None),
            (c"a\u{0301}".to_bytes_with_nul(), 3, 0, 1, 3, Some(1)),
            ("界x".as_bytes(), 3, i32::from(b'x'), 2, 3, None),
            (b"a\xe2\0", 1, -1, 1, 7, Some(5)),
            (b"a\x80\x80", 1, i32::MIN + 0x2080, 1, 9, None),
            (b"\x80\x80\0", 1, -1, 4, 10, Some(8)),
            (b"\xe2\0", 1, 0, 4, 6, Some(4)),
            (b"\0", 0, 0, 2, 2, Some(0)),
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
            // SAFETY: The first sequence and its required lookahead are readable.
            let chr = unsafe { super::utf_char_info(current.ptr) };
            // SAFETY: This entry point needs the same readable prefix.
            let with_ptr = unsafe { super::utf_str_char_info(current.ptr) };
            assert_eq!(with_ptr.ptr, current.ptr);
            for chr in [chr, with_ptr.chr] {
                assert_eq!((chr.value, chr.len), (current.chr.value, current.chr.len));
            }
            // SAFETY: The cluster and its decoder lookahead fit these bytes.
            // No suffix beyond the next character is required; native settings stay stable.
            let decoded = unsafe { super::rustvim_decode_cluster(current.ptr) };
            assert_eq!(
                (decoded.first.value, decoded.first.len),
                (current.chr.value, current.chr.len)
            );
            // SAFETY: The same readable prefix and settings satisfy this entry point.
            let result = unsafe { utf_cluster_info(current) };
            for cluster in [result, decoded.cluster] {
                assert_eq!(cluster.next.ptr, current.ptr.wrapping_add(consumed));
                assert_eq!(
                    (cluster.next.chr.value, cluster.next.chr.len),
                    (next_value, 1)
                );
                assert_eq!((cluster.cells, cluster.first_compose), (cells, false));
            }
            // SAFETY: These widths use the same established cluster and lookahead.
            assert_eq!(unsafe { ptr2cells(current.ptr) }, cells);
            let ascii_cells = if input[0] < 0x80 { 1 } else { cells };
            // SAFETY: ASCII needs one byte; other input has the established cluster prefix.
            assert_eq!(unsafe { utf_ptr2cells(current.ptr) }, ascii_cells);
            // SAFETY: Every byte in the exact counted input is readable and immutable.
            assert_eq!(
                unsafe { mb_string2cells_len(current.ptr, input.len()) },
                counted_cells
            );
            if let Some(terminated_cells) = terminated_cells {
                // SAFETY: The first NUL terminates this readable, immutable test prefix.
                assert_eq!(unsafe { mb_string2cells(current.ptr) }, terminated_cells);
            }
        }
        // SAFETY: This one-byte slice ends at the protected page.
        let ascii = unsafe { mapping.cast::<u8>().add(page_size - 1) };
        // SAFETY: The byte belongs to the writable first page.
        unsafe { *ascii = b'a' };
        // SAFETY: The raw ASCII width requires only this readable byte.
        assert_eq!(unsafe { utf_ptr2cells(ascii.cast()) }, 1);
        // SAFETY: A positive count of one grants exactly this single input byte.
        assert_eq!(unsafe { mb_string2cells_len(ascii.cast(), 1) }, 1);
        for count in [0, libc::c_int::MAX as usize + 1] {
            // SAFETY: The pointer is non-null; a nonpositive converted count reads no bytes.
            assert_eq!(unsafe { mb_string2cells_len(ascii.cast(), count) }, 0);
        }
        // SAFETY: No borrowed input is used after releasing the complete mapping.
        assert_eq!(unsafe { libc::munmap(mapping, page_size * 2) }, 0);
    }
}
