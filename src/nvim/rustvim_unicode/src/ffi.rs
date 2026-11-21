//! C boundary adapters for Neovim-compatible codepoint and indexing operations.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::ffi::CStr;
use std::ffi::c_char;
use std::ffi::c_int;
use std::ffi::c_void;
use std::ptr;
use std::slice;

use crate::bom;
use crate::case::Comparison;
use crate::case::compare_ignore_case;
use crate::case::fold;
use crate::case::lowercase;
use crate::case::map_case;
use crate::case::uppercase;
use crate::decoding::DecodeError;
use crate::decoding::DecodedCodepoint;
use crate::decoding::decode;
use crate::decoding::sequence_len;
use crate::decoding::validate;
use crate::encoding::EncodedCodepoint;
use crate::encoding::encoded_len;
use crate::encoding_names;
use crate::encoding_names::EncodingKind;
use crate::graphemes::Cluster;
use crate::graphemes::arabic_combines;
use crate::graphemes::cluster_count;
use crate::graphemes::codepoints_combine;
use crate::graphemes::combines_with_space;
use crate::graphemes::grapheme_character;
use crate::graphemes::has_composing_pair;
use crate::graphemes::head_offset;
use crate::graphemes::last_composing_range;
use crate::graphemes::state::BoundaryClass;
use crate::graphemes::state::BoundaryContext;
use crate::graphemes::state::GraphemeState;
use crate::graphemes::state::IndicClass;
use crate::graphemes::state::Properties;
use crate::indexing::IndexEncoding;
use crate::indexing::byte_offset;
use crate::indexing::codepoint_bounds;
use crate::indexing::measure_prefix;
use crate::latin;
use crate::punctuation;
use crate::words::WordClass;

// Native option storage remains owned by the C option subsystem.
unsafe extern "C" {
    /// Nonzero when Arabic shaping is enabled.
    static mut p_arshape: c_int;
    /// Nonzero when the terminal handles bidirectional text.
    static mut p_tbidi: c_int;
}

unsafe extern "C" {
    /// Copies bytes into a NUL-terminated native allocation freed by xfree().
    ///
    /// # Safety
    ///
    /// The source must be non-null and readable for len bytes.
    fn xmemdupz(data: *const c_void, len: usize) -> *mut c_void;

    /// Tests character classification under the native LC_CTYPE.
    ///
    /// # Safety
    ///
    /// value must be representable as an unsigned char or be EOF.
    fn isalnum(value: c_int) -> c_int;
}

/// Copies counted bytes into a NUL-terminated allocation owned by the C caller.
/// The caller releases it with xfree().
pub fn copy_native_string(bytes: &[u8]) -> *mut c_char {
    let source = if bytes.is_empty() {
        c"".as_ptr().cast()
    } else {
        bytes.as_ptr().cast()
    };
    // SAFETY: The source is readable for the entire copy, including empty names.
    unsafe { xmemdupz(source, bytes.len()).cast() }
}

/// A native grapheme property or packed state has an unsupported representation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum NativeGraphemeError {
    /// The byte does not identify a supported Unicode boundary class.
    #[error("invalid native grapheme boundary class {value}")]
    BoundaryClass {
        /// Unsupported native property tag.
        value: u8,
    },
    /// The byte does not identify a Unicode Indic role.
    #[error("invalid native Indic conjunct role {value}")]
    IndicClass {
        /// Unsupported native property tag.
        value: u8,
    },
    /// The packed state contains bits outside the native context fields.
    #[error("invalid native grapheme state {value:#x}")]
    State {
        /// Unsupported packed native state.
        value: i32,
    },
}

impl TryFrom<u8> for BoundaryClass {
    type Error = NativeGraphemeError;

    /// Decodes a native property tag, rejecting unknown and context-only values.
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        use BoundaryClass::*;

        Ok(match value {
            1 => Other,
            2 => CarriageReturn,
            3 => LineFeed,
            4 => Control,
            5 => Extend,
            6 => HangulL,
            7 => HangulV,
            8 => HangulT,
            9 => HangulLv,
            10 => HangulLvt,
            11 => RegionalIndicator,
            12 => SpacingMark,
            13 => Prepend,
            14 => Zwj,
            19 => ExtendedPictographic,
            _ => return Err(NativeGraphemeError::BoundaryClass { value }),
        })
    }
}

impl From<BoundaryClass> for u8 {
    /// Encodes a Unicode boundary class as its native property tag.
    fn from(value: BoundaryClass) -> Self {
        use BoundaryClass::*;

        match value {
            Other => 1,
            CarriageReturn => 2,
            LineFeed => 3,
            Control => 4,
            Extend => 5,
            HangulL => 6,
            HangulV => 7,
            HangulT => 8,
            HangulLv => 9,
            HangulLvt => 10,
            RegionalIndicator => 11,
            SpacingMark => 12,
            Prepend => 13,
            Zwj => 14,
            ExtendedPictographic => 19,
        }
    }
}

impl TryFrom<u8> for IndicClass {
    type Error = NativeGraphemeError;

    /// Decodes a native Indic tag, returning an error for unsupported values.
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::None),
            1 => Ok(Self::Linker),
            2 => Ok(Self::Consonant),
            3 => Ok(Self::Extend),
            _ => Err(NativeGraphemeError::IndicClass { value }),
        }
    }
}

impl From<IndicClass> for u8 {
    /// Encodes a Unicode Indic role as its native property tag.
    fn from(value: IndicClass) -> Self {
        match value {
            IndicClass::None => 0,
            IndicClass::Linker => 1,
            IndicClass::Consonant => 2,
            IndicClass::Extend => 3,
        }
    }
}

impl TryFrom<i32> for GraphemeState {
    type Error = NativeGraphemeError;

    /// Restores scan context, rejecting unsupported tags and unused state bits.
    fn try_from(value: i32) -> Result<Self, Self::Error> {
        if value == 0 {
            return Ok(Self::default());
        }
        // Native state uses one boundary byte followed by two Indic bits.
        if value & !0x3ff != 0 {
            return Err(NativeGraphemeError::State { value });
        }
        let previous = match value as u8 {
            20 => BoundaryContext::EmojiJoiner,
            boundary => BoundaryContext::Class(boundary.try_into()?),
        };
        Ok(Self {
            previous: Some(previous),
            indic: ((value >> 8) as u8).try_into()?,
        })
    }
}

impl From<GraphemeState> for i32 {
    /// Packs scan context into the existing native state representation.
    fn from(value: GraphemeState) -> Self {
        let Some(previous) = value.previous else {
            return 0;
        };
        let boundary = match previous {
            BoundaryContext::Class(boundary) => u8::from(boundary),
            BoundaryContext::EmojiJoiner => 20,
        };
        i32::from(boundary) | (i32::from(u8::from(value.indic)) << 8)
    }
}

/// Converts optional C state storage into a typed query and stores its result.
///
/// # Safety
///
/// A non-null state must be aligned, readable, and writable for one i32 and
/// contain zero or a state returned by a previous query. Exclude concurrent access.
unsafe fn native_grapheme_query(first: i32, second: i32, state: *mut i32) -> bool {
    // Invalid and legacy non-scalar values have U+FFFD's neutral properties.
    let first = Properties::from(grapheme_character(first as u32));
    let second = Properties::from(grapheme_character(second as u32));
    if state.is_null() {
        return GraphemeState::combines_without_context(first, second);
    }
    // SAFETY: The caller guarantees an initialized, aligned state slot.
    let stored = unsafe { state.read() };
    let mut context = GraphemeState::try_from(stored)
        .expect("the caller supplies zero or a previously returned native state");
    let combines = context.combines(first, second);
    // SAFETY: The slot is writable, and encoding preserves its native representation.
    unsafe { state.write(context.into()) };
    combines
}

/// Checks decoded native values, optionally updating the existing 32-bit state.
///
/// Null state requests pair-local rules. Native Arabic shaping is applied after
/// the Unicode state has been updated, including when the pair forms a boundary.
///
/// # Safety
///
/// A non-null state must be aligned, readable, and writable for one i32,
/// contain zero or a state returned by a previous query, and exclude concurrent
/// access. Native Arabic options must remain stable during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_iscomposing(first: c_int, second: c_int, state: *mut i32) -> bool {
    // SAFETY: The caller provides valid optional native state storage.
    if unsafe { native_grapheme_query(first, second, state) } {
        return true;
    }
    // SAFETY: The caller keeps C-owned options stable for this synchronous query.
    let arabic_ligatures = unsafe { p_arshape != 0 && p_tbidi == 0 };
    arabic_combines(first as u32, second as u32, arabic_ligatures)
}

/// Checks native character pointers while retaining the stateful C ABI.
///
/// Raw ASCII at second returns false without reading first or changing state.
///
/// # Safety
///
/// Both pointers must be non-null and second must expose its first byte.
/// For non-ASCII second, both pointers must satisfy utf_ptr2char(). A non-null
/// state must be aligned, readable, and writable for one i32, contain zero or a
/// previous query's state, and exclude concurrent access. Native Arabic options
/// must remain stable during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_composinglike(
    first: *const c_char,
    second: *const c_char,
    state: *mut i32,
) -> bool {
    // SAFETY: The caller guarantees second's first byte is readable.
    if unsafe { *second.cast::<u8>() } < 0x80 {
        return false;
    }
    // SAFETY: The caller provides both readable sequences and optional state storage.
    unsafe { utf_iscomposing(utf_ptr2char(first), utf_ptr2char(second), state) }
}

/// Folds a native value when its full Unicode fold contains one codepoint.
///
/// Invalid scalars, negative values, and legacy values beyond Unicode remain
/// unchanged. The safe implementation leaves expanding folds unchanged too.
#[unsafe(no_mangle)]
pub extern "C" fn utf_fold(value: c_int) -> c_int {
    map_case(value, fold)
}

/// Returns the locale-independent simple uppercase mapping for a native value.
#[unsafe(no_mangle)]
pub extern "C" fn rustvim_toupper(value: c_int) -> c_int {
    map_case(value, uppercase)
}

/// Returns the locale-independent simple lowercase mapping for a native value.
#[unsafe(no_mangle)]
pub extern "C" fn rustvim_tolower(value: c_int) -> c_int {
    map_case(value, lowercase)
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
    first: *const c_char,
    second: *const c_char,
    first_len: usize,
    second_len: usize,
) -> c_int {
    let bytes = |input: *const c_char, limit| {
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

impl From<EncodingKind> for c_int {
    /// Converts an encoding class to the property bits in mbyte_defs.h.
    fn from(kind: EncodingKind) -> Self {
        const ENC_8BIT: c_int = 0x01;
        const ENC_DBCS: c_int = 0x02;
        const ENC_UNICODE: c_int = 0x04;
        const ENC_ENDIAN_B: c_int = 0x10;
        const ENC_ENDIAN_L: c_int = 0x20;
        const ENC_2BYTE: c_int = 0x40;
        const ENC_4BYTE: c_int = 0x80;
        const ENC_2WORD: c_int = 0x100;
        const ENC_LATIN1: c_int = 0x200;
        const ENC_LATIN9: c_int = 0x400;
        const ENC_MACROMAN: c_int = 0x800;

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
pub unsafe extern "C" fn enc_canon_props(name: *const c_char) -> c_int {
    // SAFETY: The caller supplies the readable, immutable C string.
    let bytes = unsafe { CStr::from_ptr(name) }.to_bytes();
    let text = encoding_name_prefix(bytes);
    let kind = if text.len() == bytes.len() {
        encoding_names::kind(text)
    } else {
        encoding_names::prefix_kind(text)
    };
    kind.map_or(0, c_int::from)
}

/// Returns a pointer into the supplied name past a native encoding prefix.
///
/// # Safety
///
/// name must point to a readable NUL-terminated string. Its bytes must remain
/// immutable during this call. The returned pointer borrows the same storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn enc_skip(name: *mut c_char) -> *mut c_char {
    // SAFETY: The caller supplies the string and excludes concurrent writes.
    let bytes = unsafe { CStr::from_ptr(name) }.to_bytes();
    let text = encoding_name_prefix(bytes);
    let offset = text.len() - encoding_names::skip_prefix(text).len();
    // SAFETY: The prefix ends within the original string, including its NUL.
    unsafe { name.add(offset) }
}

/// Normalizes an encoding name and returns a native allocation for xfree().
///
/// # Safety
///
/// name must point to a readable, immutable NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rustvim_normalize_encoding_name(name: *const c_char) -> *mut c_char {
    // SAFETY: The caller supplies the readable, immutable C string.
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    let normalized = normalize_native_encoding_name(name);
    copy_native_string(&normalized)
}

/// Writes the locale's codeset spelling as a NUL-terminated string.
///
/// capacity includes the terminating NUL. Invalid UTF-8 or zero capacity
/// returns false without writing to output.
///
/// # Safety
///
/// locale must point to a readable, immutable NUL-terminated string.
/// For nonzero capacity, output must point to capacity writable bytes
/// that do not overlap locale.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rustvim_extract_locale_codeset(
    locale: *const c_char,
    output: *mut c_char,
    capacity: usize,
) -> bool {
    let Some(max_len) = capacity.checked_sub(1) else {
        return false;
    };
    // SAFETY: The caller supplies a readable, immutable C string.
    let Ok(locale) = unsafe { CStr::from_ptr(locale) }.to_str() else {
        return false;
    };
    let codeset = encoding_names::locale_codeset(locale, max_len, |byte| {
        // SAFETY: A widened u8 is a valid input to isalnum.
        unsafe { isalnum(c_int::from(byte)) != 0 }
    });
    // SAFETY: The parser limits the codeset to max_len bytes, leaving room
    // for the terminator. The caller supplies disjoint output storage.
    unsafe {
        ptr::copy_nonoverlapping(codeset.as_ptr(), output.cast(), codeset.len());
        output.add(codeset.len()).write(0);
    }
    true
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
pub unsafe extern "C" fn rustvim_bom_size(encoding: *const c_char) -> c_int {
    // SAFETY: The caller supplies a readable C string.
    let bytes = unsafe { CStr::from_ptr(encoding) }.to_bytes();
    let name = encoding_name_prefix(bytes);
    let size = if name.len() == bytes.len() {
        bom::size_for_encoding(name)
    } else {
        bom::size_for_wide_prefix(name)
    };
    c_int::from(size)
}

/// Removes UTF-8 byte-order marks in place through the C ABI.
///
/// # Safety
///
/// input must be non-null and exclusively readable and writable through its
/// first NUL, within one allocation whose counted length fits in a Rust slice.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn remove_bom(input: *mut c_char) {
    // SAFETY: The caller provides the readable NUL-terminated string.
    let len = unsafe { CStr::from_ptr(input) }.to_bytes().len();
    // SAFETY: The string bytes and original terminator are exclusively
    // writable. Only the length from the immutable borrow remains.
    let bytes = unsafe { slice::from_raw_parts_mut(input.cast::<u8>(), len + 1) };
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
pub extern "C" fn get_encoding_name(_expand: *mut c_void, index: c_int) -> *mut c_char {
    usize::try_from(index)
        .ok()
        .and_then(|index| COMPLETION_NAMES.get(index))
        .map_or_else(ptr::null_mut, |name| {
            name.as_ptr().cast::<c_char>().cast_mut()
        })
}

/// Converts Latin-1 or Latin-9 to a native UTF-8 allocation freed by xfree().
/// Counted NUL bytes contribute to the result length. A separate NUL terminates
/// the allocation.
///
/// # Safety
///
/// input must be non-null and readable for len immutable bytes in one
/// allocation, with len <= isize::MAX. When output_len is non-null, it must
/// be aligned and writable for one size_t and must not overlap input.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rustvim_latin_to_utf8(
    input: *const c_char,
    len: usize,
    latin9: bool,
    output_len: *mut usize,
) -> *mut c_char {
    // SAFETY: The caller supplies the readable byte range in one allocation.
    let input = unsafe { slice::from_raw_parts(input.cast::<u8>(), len) };
    let output = if input.is_ascii() {
        Cow::Borrowed(input)
    } else if latin9 {
        Cow::Owned(latin::from_latin9(input).into_bytes())
    } else {
        Cow::Owned(latin::from_latin1(input).into_bytes())
    };
    let result = copy_native_string(&output);
    if !output_len.is_null() {
        // SAFETY: The caller supplies a writable length slot.
        unsafe { output_len.write(output.len()) };
    }
    result
}

/// Checks whether punctuation suppresses a join space through the C ABI.
#[unsafe(no_mangle)]
pub extern "C" fn utf_eat_space(value: c_int) -> bool {
    punctuation::suppresses_join_space(value)
}

/// Checks whether a value can begin a wrapped line through the C ABI.
#[unsafe(no_mangle)]
pub extern "C" fn utf_allow_break_before(value: c_int) -> bool {
    punctuation::allows_break_before(value)
}

/// Checks whether a value can end a wrapped line through the C ABI.
#[unsafe(no_mangle)]
pub extern "C" fn utf_allow_break_after(value: c_int) -> bool {
    punctuation::allows_break_after(value)
}

/// Checks whether wrapping can split between two values through the C ABI.
#[unsafe(no_mangle)]
pub extern "C" fn utf_allow_break(first: c_int, second: c_int) -> bool {
    punctuation::allows_break_between(first, second)
}

/// Applies Neovim's printability policy through the existing C ABI.
///
/// ASCII is classified by the caller. Negative values and legacy values above
/// Unicode retain the native result of true. SIMD only handles U+180B..=U+FFFF.
#[unsafe(no_mangle)]
pub extern "C" fn utf_printable(value: c_int) -> bool {
    let value = value as u32;
    if !(0x180b..=0xffff).contains(&value) {
        return value != 0x070f;
    }
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if std::is_x86_feature_detected!("avx2") {
            // SAFETY: Runtime detection verifies AVX2 and its OS-managed register state.
            return unsafe { crate::printability::x86::avx2(value as u16) };
        }
        if std::is_x86_feature_detected!("sse2") {
            // SAFETY: Runtime detection verifies the SSE2 requirement of this kernel.
            return unsafe { crate::printability::x86::sse2(value as u16) };
        }
        crate::printability::scalar(value)
    }
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        // SAFETY: This target's baseline guarantees NEON support.
        unsafe { crate::printability::aarch64::neon(value as u16) }
    }
    #[cfg(not(any(
        target_arch = "x86",
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    {
        crate::printability::scalar(value)
    }
}

/// Byte distances returned by Neovim's C codepoint-boundary ABI.
///
/// This layout stays at the FFI boundary; safe Rust returns a byte range.
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CharBoundsOff {
    /// Number of bytes to move backward to the first byte of the codepoint.
    pub begin_off: i8,
    /// Number of bytes to move forward to the byte after the codepoint.
    pub end_off: i8,
}

impl From<WordClass> for c_int {
    /// Converts semantic word groups to the class numbers expected by native callers.
    #[inline]
    fn from(value: WordClass) -> Self {
        match value {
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
}

/// Classifies a native codepoint with the supplied buffer keyword bitmap.
///
/// Negative values retain the punctuation class. Surrogates and values above
/// U+10FFFF retain the ordinary word class.
///
/// # Safety
///
/// For Latin-1 values other than NUL, tab, space, and NBSP, chartab must point to
/// an aligned, readable four-u64 bitmap that remains immutable during the call.
/// Other inputs do not read chartab, which may therefore be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_class_tab(codepoint: c_int, chartab: *const u64) -> c_int {
    let character = if let Ok(byte) = u8::try_from(codepoint) {
        char::from(byte)
    } else if let Some(character) = u32::try_from(codepoint).ok().and_then(char::from_u32) {
        character
    } else {
        return if codepoint < 0 {
            WordClass::Punctuation
        } else {
            WordClass::Word
        }
        .into();
    };
    let latin1_keyword =
        if character <= '\u{ff}' && !matches!(character, '\0' | '\t' | ' ' | '\u{a0}') {
            assert!(
                !chartab.is_null(),
                "Latin-1 classification requires a keyword bitmap"
            );
            let byte = character as u8;
            // SAFETY: The caller supplies four readable aligned words. A Latin-1
            // byte selects one of them; no pointer or reference escapes this call.
            let word = unsafe { chartab.add(usize::from(byte / 64)).read() };
            word & (1_u64 << (byte % 64)) != 0
        } else {
            false
        };
    crate::words::classify(character, latin1_keyword).into()
}

/// Checks the legacy nonspacing/enclosing-mark categories through the C ABI.
///
/// Negative values, surrogates, and values above U+10FFFF return false.
#[unsafe(no_mangle)]
pub extern "C" fn utf_iscomposing_legacy(codepoint: c_int) -> bool {
    u32::try_from(codepoint)
        .ok()
        .and_then(char::from_u32)
        .is_some_and(crate::classification::is_legacy_composing)
}

/// Checks Unicode letter, mark, and number categories through the C ABI.
///
/// Negative values, surrogates, and values above U+10FFFF return false.
#[unsafe(no_mangle)]
pub extern "C" fn utf_isalnum(codepoint: c_int) -> bool {
    u32::try_from(codepoint)
        .ok()
        .and_then(char::from_u32)
        .is_some_and(crate::classification::is_alphanumeric)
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
pub unsafe extern "C" fn utf_ambiguous_width(input: *const c_char) -> bool {
    let bytes = (0..).map(|offset| {
        // SAFETY: The classifier consumes only its required prefix, including
        // the two-byte initial check, and stops at NUL or the first suffix mismatch.
        // The caller guarantees each requested byte in the same allocation.
        unsafe { *input.cast::<u8>().add(offset) }
    });
    crate::width::has_ambiguous_width_iter(bytes)
}

/// Reports whether a native codepoint needs a leading display space.
///
/// ASCII, negative values, surrogates, and values above Unicode's range return false.
#[unsafe(no_mangle)]
pub extern "C" fn utf_iscomposing_first(codepoint: c_int) -> bool {
    u32::try_from(codepoint)
        .ok()
        .and_then(char::from_u32)
        .is_some_and(combines_with_space)
}

/// Checks two independently positioned native characters without earlier context.
///
/// Raw ASCII at second returns false before first or native options are read.
/// The positions may overlap or belong to different allocations.
///
/// # Safety
///
/// Both pointers must be non-null and second must expose its first byte.
/// If that byte is non-ASCII, both pointers must satisfy utf_ptr2char's
/// readable-prefix requirements. Input bytes and native Arabic options must
/// remain stable during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_composinglike_pair(
    first: *const c_char,
    second: *const c_char,
) -> bool {
    // SAFETY: The caller guarantees second's first byte is readable.
    if unsafe { *second.cast::<u8>() } < 0x80 {
        return false;
    }
    // SAFETY: Both characters satisfy utf_ptr2char's readable-prefix contract.
    let (first, second) = unsafe { (utf_ptr2char(first) as u32, utf_ptr2char(second) as u32) };
    // SAFETY: The caller keeps native option storage stable during this query.
    let arabic_ligatures = unsafe { p_arshape != 0 && p_tbidi == 0 };
    codepoints_combine(first, second, arabic_ligatures)
}

/// Checks the first native pair using null-state composing rules.
///
/// Empty input returns false. Only the first two codepoints are examined.
///
/// # Safety
///
/// For nonzero len, input must be non-null and readable for len immutable bytes
/// in one allocation, with len <= isize::MAX. Native Arabic options must remain
/// stable during the call. Zero len accesses neither input nor native options.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_has_composing_char(input: *const c_char, len: usize) -> bool {
    if len == 0 {
        return false;
    }
    // SAFETY: The caller provides one immutable allocation spanning len bytes.
    let bytes = unsafe { slice::from_raw_parts(input.cast::<u8>(), len) };
    // SAFETY: The caller keeps native option storage stable during this query.
    let arabic_ligatures = unsafe { p_arshape != 0 && p_tbidi == 0 };
    has_composing_pair(bytes, arabic_ligatures)
}

/// Returns the last composing component of a counted native cluster, or null.
///
/// Empty input and clusters without composing components return null. Raw NUL
/// ends the scan; malformed sequences use the native one-byte recovery rule.
///
/// # Safety
///
/// For nonzero len, input must be non-null and readable for len immutable bytes
/// in one allocation, with len <= isize::MAX. Native Arabic options must remain
/// stable during the call. Zero len accesses neither input nor native options.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_last_composing_char(
    input: *const c_char,
    len: usize,
) -> *const c_char {
    if len == 0 {
        return ptr::null();
    }
    // SAFETY: The caller provides one immutable allocation spanning len bytes.
    let bytes = unsafe { slice::from_raw_parts(input.cast::<u8>(), len) };
    // SAFETY: The caller keeps native option storage stable throughout this scan.
    let arabic_ligatures = unsafe { p_arshape != 0 && p_tbidi == 0 };
    match last_composing_range(bytes, arabic_ligatures) {
        // SAFETY: The helper returns a nonempty range within the borrowed input.
        Some(range) => unsafe { input.add(range.start) },
        None => ptr::null(),
    }
}

/// Returns the encoded length through Neovim's existing C ABI.
#[unsafe(no_mangle)]
pub extern "C" fn utf_char2len(codepoint: c_int) -> c_int {
    encoded_len(codepoint) as c_int
}

/// Encodes one value into the caller's buffer without a NUL terminator.
///
/// # Safety
///
/// `buffer` must be non-null and writable for `utf_char2len(codepoint)` bytes.
/// The function writes between one and six bytes and retains no pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_char2bytes(codepoint: c_int, buffer: *mut c_char) -> c_int {
    let encoded = EncodedCodepoint::new(codepoint);
    let bytes = encoded.as_bytes();
    // SAFETY: The caller provides enough writable bytes. The source is
    // distinct stack storage, and the copy remains within both buffers.
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.cast::<u8>(), bytes.len()) };
    bytes.len() as c_int
}

/// Borrows only the readable prefix needed by one sequence.
///
/// # Safety
///
/// The first byte and each byte inspected before an invalid continuation or
/// `limit` must be readable in one allocation. `limit` must be in 1..=6.
/// The prefix must remain valid and immutable for the returned lifetime.
unsafe fn read_prefix<'a>(input: *const u8, limit: usize) -> &'a [u8] {
    let mut len = 1;
    for index in 1..limit {
        // SAFETY: The caller guarantees this byte, and the previous iteration
        // stops before advancing past a NUL or other invalid continuation.
        let byte = unsafe { *input.add(index) };
        len = index + 1;
        if byte & 0xc0 != 0x80 {
            break;
        }
    }
    // SAFETY: The first byte is guaranteed by the caller; every later byte
    // in this prefix was just read. The caller guarantees the borrow lifetime.
    unsafe { slice::from_raw_parts(input, len) }
}

/// Decodes a C pointer while retaining the safe decoder's structured errors.
///
/// # Safety
///
/// `input` must be non-null and readable through the first sequence, the
/// first invalid continuation, or `limit` bytes, whichever comes first.
/// The first byte must remain readable even when `limit` is zero.
unsafe fn decode_pointer(input: *const u8, limit: usize) -> Result<DecodedCodepoint, DecodeError> {
    // SAFETY: The first byte is readable under the caller's contract.
    let first = unsafe { *input };
    let available = sequence_len(first)?.min(limit.max(1));
    // SAFETY: The bound is in 1..=6 and the caller guarantees this readable
    // prefix through the first invalid continuation.
    let bytes = unsafe { read_prefix(input, available) };
    decode(bytes)
}

/// Returns the lead-byte width through Neovim's existing C ABI.
///
/// Invalid leading bytes and integers outside the byte range return one.
#[unsafe(no_mangle)]
pub extern "C" fn utf_byte2len(byte: c_int) -> c_int {
    match u8::try_from(byte) {
        Ok(first) => sequence_len(first).unwrap_or(1) as c_int,
        Err(_) => 1,
    }
}

/// Decodes one codepoint, returning the first byte for invalid input.
///
/// # Safety
///
/// `input` must be non-null and readable through its first sequence or the
/// first invalid continuation byte, including a terminating NUL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_ptr2char(input: *const c_char) -> c_int {
    // SAFETY: The caller guarantees the sequence or its first invalid byte.
    let result = unsafe { decode_pointer(input.cast(), usize::MAX) };
    match result {
        Ok(decoded) => decoded.value as c_int,
        // SAFETY: The first byte remains readable even when decoding fails.
        Err(_) => c_int::from(unsafe { *input.cast::<u8>() }),
    }
}

/// Returns zero for NUL, one for invalid input, or the first sequence's width.
///
/// # Safety
///
/// `input` must satisfy the readable-prefix requirements of utf_ptr2char().
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_ptr2len(input: *const c_char) -> c_int {
    // SAFETY: The caller guarantees the first byte.
    if unsafe { *input } == 0 {
        return 0;
    }
    // SAFETY: The caller guarantees the sequence or its first invalid byte.
    unsafe { decode_pointer(input.cast(), usize::MAX) }.map_or(1, |decoded| decoded.len as c_int)
}

/// Returns the first codepoint and advances the stored pointer past its cluster.
///
/// A raw NUL returns zero and leaves the stored pointer unchanged.
///
/// # Safety
///
/// input must be non-null, aligned, and readable and writable for one pointer.
/// Its value must satisfy utfc_ptr2len(), including readable cluster lookahead.
/// Source bytes must remain immutable while read, and Arabic options must remain stable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_ptr2char_adv(input: *mut *const c_char) -> c_int {
    // SAFETY: The caller supplies a readable, aligned pointer slot.
    let current = unsafe { *input };
    // SAFETY: The cluster's readable prefix includes its first sequence or invalid byte.
    let value = unsafe { utf_ptr2char(current) };
    // SAFETY: The caller supplies the cluster, its lookahead, and stable native options.
    let len = unsafe { utfc_ptr2len(current) } as usize;
    // SAFETY: len is the consumed readable prefix; the caller's pointer slot is writable.
    unsafe { *input = current.add(len) };
    value
}

/// Returns one codepoint and advances the stored pointer past its encoded bytes.
///
/// Combining marks remain separate. A raw NUL returns zero without advancing.
///
/// # Safety
///
/// input must be non-null, aligned, and readable and writable for one pointer.
/// Its value must satisfy utf_ptr2char(). Source bytes must remain immutable while read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_cptr2char_adv(input: *mut *const c_char) -> c_int {
    // SAFETY: The caller supplies a readable, aligned pointer slot.
    let current = unsafe { *input };
    // SAFETY: The caller supplies the first sequence or its first invalid continuation.
    let value = unsafe { utf_ptr2char(current) };
    // SAFETY: The same readable sequence satisfies the codepoint-length adapter.
    let len = unsafe { utf_ptr2len(current) } as usize;
    // SAFETY: len is within the readable input; the caller's pointer slot is writable.
    unsafe { *input = current.add(len) };
    value
}

/// Returns the required width, including for valid incomplete prefixes.
///
/// # Safety
///
/// `input` must be non-null and its first byte must always be readable.
/// Later bytes must be readable up to `size`, the sequence width, or the
/// first invalid continuation byte, whichever comes first.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_ptr2len_len(input: *const c_char, size: c_int) -> c_int {
    let limit = usize::try_from(size).unwrap_or(0);
    // SAFETY: The caller guarantees the bounded prefix and its first byte.
    match unsafe { decode_pointer(input.cast(), limit) } {
        Ok(decoded) => decoded.len as c_int,
        Err(DecodeError::IncompleteSequence { required, .. }) => required as c_int,
        Err(_) => 1,
    }
}

/// Decodes the explicit width used by Neovim's CharInfo helper.
///
/// # Safety
///
/// For widths zero through six, `input` must be non-null and readable
/// through `len.max(2)` bytes or the first invalid continuation, whichever
/// comes first. Widths above six return -1 without reading the pointer.
#[unsafe(export_name = "utf_ptr2CharInfo_impl")]
pub unsafe extern "C" fn utf_ptr2_char_info(input: *const u8, len: usize) -> i32 {
    if len > 6 {
        return -1;
    }
    // SAFETY: The requested prefix is in 2..=6 under the caller's contract.
    let bytes = unsafe { read_prefix(input, len.max(2)) };
    if len < 2 {
        if bytes[1] & 0xc0 != 0x80 {
            return -1;
        }
        // The old C helper encodes illegal lead bytes with the high bit set.
        let value = (u32::from(bytes[0]) << 6) + u32::from(bytes[1]);
        return (value | (1 << 31)) as i32;
    }
    if sequence_len(bytes[0]) == Ok(len) {
        return decode(bytes).map_or(-1, |decoded| decoded.value as i32);
    }

    // Retain C results when an explicit width differs from the leading byte.
    // Decode a canonical lead and adjust the value for the original byte.
    let mut canonical = [0; 6];
    canonical[..bytes.len()].copy_from_slice(bytes);
    canonical[0] = (u8::MAX << (8 - len)) | (bytes[0] & (0x7f >> len));
    let adjustment = u32::from(bytes[0]).wrapping_sub(u32::from(canonical[0])) << (6 * (len - 1));
    decode(&canonical[..bytes.len()])
        .map_or(-1, |decoded| decoded.value.wrapping_add(adjustment) as i32)
}

/// Borrows an indexed prefix and completes its final partial sequence.
///
/// # Safety
///
/// `input` must be non-null and readable for `len` bytes. If the prefix ends
/// inside a valid sequence, its remaining bytes through the first invalid
/// continuation must also be readable in the same allocation. The bytes must
/// remain immutable and valid for the returned lifetime.
unsafe fn read_indexing_input<'a>(input: *const u8, len: usize) -> &'a [u8] {
    // SAFETY: The caller guarantees the counted prefix and its borrow lifetime.
    let prefix = unsafe { slice::from_raw_parts(input, len) };
    let Some(start) = prefix.iter().rposition(|byte| byte & 0xc0 != 0x80) else {
        return prefix;
    };
    let Err(DecodeError::IncompleteSequence { required, .. }) = decode(&prefix[start..]) else {
        return prefix;
    };
    // SAFETY: The caller guarantees the incomplete sequence's readable tail,
    // and read_prefix stops at its first invalid continuation, including NUL.
    let tail = unsafe { read_prefix(input.add(start), required) };
    // SAFETY: Both parts occupy the same allocation and remain immutable.
    unsafe { slice::from_raw_parts(input, start + tail.len()) }
}

/// Adds a byte prefix's UTF-32 and UTF-16 lengths to native counters.
///
/// # Safety
///
/// `input` must satisfy read_indexing_input() for `len` bytes. Both output
/// pointers must be non-null, aligned, and readable and writable for one usize.
/// The output counters may alias each other.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_utflen(
    input: *const c_char,
    len: usize,
    codepoints: *mut usize,
    codeunits: *mut usize,
) {
    // SAFETY: The caller provides the counted prefix and any partial final tail.
    let input = unsafe { read_indexing_input(input.cast(), len) };
    let lengths = measure_prefix(input, len).expect("borrowed input includes the measured prefix");
    // SAFETY: Both counters are valid. Sequential raw accesses preserve aliasing
    // behavior, and wrapping addition retains C's unsigned counter arithmetic.
    unsafe {
        *codepoints = (*codepoints).wrapping_add(lengths.utf32);
        *codeunits = (*codeunits).wrapping_add(lengths.utf16);
    }
}

/// Converts a native character index, returning -1 when it is out of range.
///
/// # Safety
///
/// For nonzero `index`, `input` must be non-null and readable for `len` bytes.
/// If UTF-16 lookup reaches a partial final sequence, its remaining bytes
/// through the first invalid continuation must also be readable in the same
/// allocation. Index zero returns zero without accessing the input.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_utf_index_to_bytes(
    input: *const c_char,
    len: usize,
    index: usize,
    use_utf16_units: bool,
) -> isize {
    if index == 0 {
        return 0;
    }
    // SAFETY: The caller provides the readable indexed prefix.
    let prefix = unsafe { slice::from_raw_parts(input.cast::<u8>(), len) };
    let encoding = if use_utf16_units {
        IndexEncoding::Utf16
    } else {
        IndexEncoding::Utf32
    };
    match byte_offset(prefix, len, index, encoding) {
        Ok(offset) => offset as isize,
        Err(_) if use_utf16_units => {
            // A complete non-BMP tail can supply one additional UTF-16 unit.
            // SAFETY: Lookup reached the final sequence; the caller supplies its tail.
            let input = unsafe { read_indexing_input(input.cast(), len) };
            byte_offset(input, len, index, encoding).map_or(-1, |offset| offset as isize)
        }
        Err(_) => -1,
    }
}

/// Finds codepoint boundaries within a native byte stream.
///
/// Malformed or incomplete sequences return the current byte's bounds.
///
/// # Safety
///
/// `base` and `input` must be non-null pointers into the same allocation,
/// with `base <= input` and `len > 0`. The bytes from `base` through `input`
/// must be readable. Later bytes must be readable through the end of the
/// sequence, the first invalid continuation (including NUL), or `len` bytes
/// starting at `input`, whichever comes first. All bytes remain immutable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_cp_bounds_len(
    base: *const c_char,
    input: *const c_char,
    len: c_int,
) -> CharBoundsOff {
    let input = input.cast::<u8>();
    let mut start = input;
    let mut index = 0;
    while start != base.cast() && index < 5 {
        // SAFETY: The current byte is between base and input, inclusive.
        if unsafe { *start } & 0xc0 != 0x80 {
            break;
        }
        // SAFETY: start has not reached base, so the previous byte is readable.
        start = unsafe { start.sub(1) };
        index += 1;
    }

    // SAFETY: start remains between base and input, inclusive.
    let width = sequence_len(unsafe { *start }).unwrap_or(1);
    let remaining = width.saturating_sub(index);
    let limit = if remaining > 0 && remaining <= len as usize {
        remaining
    } else {
        1
    };
    // SAFETY: limit is in 1..=6 and within len; the caller provides the
    // sequence through its first invalid continuation, where reading stops.
    let tail = unsafe { read_prefix(input, limit) };
    // SAFETY: The scanned prefix and tail occupy one readable, immutable allocation.
    let bytes = unsafe { slice::from_raw_parts(start, index + tail.len()) };
    let bounds = codepoint_bounds(bytes, index).expect("the borrowed window includes input");
    CharBoundsOff {
        begin_off: (index - bounds.start) as i8,
        end_off: (bounds.end - index) as i8,
    }
}

/// Finds codepoint boundaries in a native stream terminated by NUL.
///
/// # Safety
///
/// The pointers must satisfy utf_cp_bounds_len() with a limit of c_int::MAX.
/// A complete sequence or an invalid continuation, including a terminating
/// NUL, must be readable before that limit is reached.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_cp_bounds(base: *const c_char, input: *const c_char) -> CharBoundsOff {
    // SAFETY: The caller guarantees the readable prefix and terminated tail.
    unsafe { utf_cp_bounds_len(base, input, c_int::MAX) }
}

/// Finds the containing cluster's start through Neovim's C ABI.
///
/// ASCII and NUL need only one readable byte and do not inspect base.
///
/// # Safety
///
/// input must be non-null and readable. For non-ASCII input, base must be
/// non-null and at or before input in the same allocation. The entire prefix
/// must be readable and immutable, as must the containing sequence through its
/// end or first invalid continuation. The span must fit in a Rust slice.
/// Native Arabic options must remain stable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_head_off(base: *const c_char, input: *const c_char) -> c_int {
    // SAFETY: The caller supplies a readable first byte.
    if unsafe { *input.cast::<u8>() }.is_ascii() {
        return 0;
    }
    // SAFETY: The caller supplies the readable prefix and the containing sequence's tail.
    let bounds = unsafe { utf_cp_bounds(base, input) };
    // SAFETY: Both pointers belong to the same allocation with base at or before input.
    let index = usize::try_from(unsafe { input.offset_from(base) })
        .expect("base precedes the input position");
    let tail = usize::try_from(bounds.end_off).expect("codepoint bounds have a positive tail");
    // SAFETY: The caller retains the prefix; the existing boundary adapter establishes
    // exactly the containing sequence's readable tail, without scanning the suffix.
    let bytes = unsafe { slice::from_raw_parts(base.cast::<u8>(), index + tail) };
    // SAFETY: C owns these option values and excludes concurrent writes for this call.
    let arabic_ligatures = unsafe { p_arshape != 0 && p_tbidi == 0 };
    head_offset(bytes, index, arabic_ligatures)
        .expect("the borrowed prefix contains the input position") as c_int
}

/// Returns the distance to the cluster's end, or zero at its first byte.
///
/// # Safety
///
/// input must satisfy utf_head_off() for base. When it lies inside a cluster,
/// the cluster's start must also satisfy utfc_ptr2len(), including its readable
/// tail and next candidate or NUL. Native Arabic options must remain stable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_off_next(base: *const c_char, input: *const c_char) -> c_int {
    // SAFETY: The caller provides the prefix and current sequence required by head lookup.
    let backward = unsafe { utf_head_off(base, input) };
    if backward == 0 {
        return 0;
    }
    // SAFETY: The backward distance identifies the cluster's start in the same allocation.
    let start = unsafe { input.offset(-(backward as isize)) };
    // SAFETY: The caller supplies this cluster and its terminating candidate.
    let len = unsafe { utfc_ptr2len(start) };
    len - backward
}

/// Returns the previous cluster's start without crossing base.
///
/// An input at or before base is returned unchanged without accessing memory.
///
/// # Safety
///
/// When input is after base, both pointers must belong to the same allocation,
/// and the byte before input must satisfy utf_head_off() for base. This can
/// require readable bytes after input when it lies inside an encoded sequence.
/// Native Arabic options must remain stable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_prevptr(base: *mut c_char, input: *mut c_char) -> *mut c_char {
    if input <= base {
        return input;
    }
    // SAFETY: input follows base in the same allocation, so its preceding byte is readable.
    let previous = unsafe { input.sub(1) };
    // SAFETY: The caller supplies the preceding byte's prefix and containing sequence.
    let backward = unsafe { utf_head_off(base, previous) };
    // SAFETY: The returned distance stays within the caller's readable prefix.
    unsafe { previous.offset(-(backward as isize)) }
}

/// Validates a native byte span or a NUL-terminated string.
///
/// A null `end` stops at NUL; an explicit end includes embedded NUL bytes.
/// An end at or before `input` denotes an empty, valid range.
///
/// # Safety
///
/// `input` must be non-null. With a null `end`, it must point to a readable,
/// immutable NUL-terminated string. Otherwise both pointers must belong to the
/// same allocation, including its one-past position, and any bytes between
/// `input` and a later `end` must remain readable and immutable for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utf_valid_string(input: *const c_char, end: *const c_char) -> bool {
    let bytes = if end.is_null() {
        // SAFETY: The caller provides an immutable NUL-terminated string.
        unsafe { CStr::from_ptr(input) }.to_bytes()
    } else {
        if end <= input {
            return true;
        }
        // SAFETY: Both pointers belong to the same allocation, with end after input.
        let len = unsafe { end.offset_from(input) } as usize;
        // SAFETY: The caller guarantees this explicit span is readable and immutable.
        unsafe { slice::from_raw_parts(input.cast::<u8>(), len) }
    };
    validate(bytes).is_ok()
}

/// Measures a native cluster while borrowing one candidate at a time.
///
/// # Safety
///
/// For a positive `limit`, `input` must be non-null and readable through the
/// first cluster and its next candidate, a terminating NUL, or `limit` bytes,
/// whichever is reached first. Candidate reads stop at an invalid continuation.
/// The bytes must remain immutable. A zero limit does not access the pointer.
unsafe fn read_cluster_len(input: *const u8, limit: usize, arabic_ligatures: bool) -> c_int {
    if limit == 0 {
        return 0;
    }
    // SAFETY: A positive limit guarantees the first readable byte.
    let first = unsafe { *input };
    let width = sequence_len(first).unwrap_or(1).min(limit);
    // SAFETY: width is in 1..=6, within the limit, and reads stop at invalid bytes.
    let initial = unsafe { read_prefix(input, width) };
    let mut cluster = match Cluster::new(initial, arabic_ligatures) {
        Ok(Some(cluster)) => cluster,
        Ok(None) => return 0,
        Err(_) => return 1,
    };

    while cluster.len() < limit {
        let position = cluster.len();
        // SAFETY: The caller provides the byte following the accepted cluster.
        let next = unsafe { input.add(position) };
        // SAFETY: This candidate's first byte is readable under the caller's contract.
        let byte = unsafe { *next };
        if byte < 0x80 {
            break;
        }
        let width = sequence_len(byte).unwrap_or(1).min(limit - position);
        // SAFETY: width is bounded and the caller provides the readable candidate.
        let candidate = unsafe { read_prefix(next, width) };
        // SAFETY: The accepted prefix and newly read candidate occupy one allocation.
        let bytes = unsafe { slice::from_raw_parts(input, position + candidate.len()) };
        if !cluster.extend(bytes) {
            break;
        }
    }
    cluster.len() as c_int
}

/// Returns a bounded cluster length through Neovim's C ABI.
///
/// Invalid or incomplete first sequences occupy one byte. NUL and nonpositive
/// sizes return zero.
///
/// # Safety
///
/// For a positive `size`, `input` must satisfy read_cluster_len() for that
/// bound. Native Arabic options must not be modified concurrently. A
/// nonpositive size accesses neither the input nor the options.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utfc_ptr2len_len(input: *const c_char, size: c_int) -> c_int {
    if size < 1 {
        return 0;
    }
    // SAFETY: C initializes these options and the caller excludes concurrent writes.
    let arabic_ligatures = unsafe { p_arshape != 0 && p_tbidi == 0 };
    // SAFETY: The caller supplies the bounded cluster and its candidate lookahead.
    unsafe { read_cluster_len(input.cast(), size as usize, arabic_ligatures) }
}

/// Returns the first cluster's byte length in a native NUL-terminated stream.
///
/// # Safety
///
/// `input` must satisfy utfc_ptr2len_len() with a size of c_int::MAX.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utfc_ptr2len(input: *const c_char) -> c_int {
    // SAFETY: The caller guarantees the terminated stream and stable options.
    unsafe { utfc_ptr2len_len(input, c_int::MAX) }
}

/// Counts clusters in a native NUL-terminated string, or zero for null.
///
/// # Safety
///
/// A non-null input must point to an immutable NUL-terminated string that fits
/// in a Rust slice. Native Arabic options must remain stable during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_charlen(input: *const c_char) -> c_int {
    if input.is_null() {
        return 0;
    }
    // SAFETY: The caller guarantees the readable, immutable terminated string.
    let bytes = unsafe { CStr::from_ptr(input) }.to_bytes_with_nul();
    // SAFETY: C owns these options and the caller excludes concurrent writes.
    let arabic_ligatures = unsafe { p_arshape != 0 && p_tbidi == 0 };
    cluster_count(bytes, usize::MAX, arabic_ligatures) as c_int
}

/// Counts native clusters starting before the byte limit, stopping at NUL.
///
/// # Safety
///
/// For positive len, input must be non-null and readable through NUL or len
/// bytes. If the limit cuts a codepoint, its tail through the first invalid
/// continuation must also be readable. All exposed bytes must be immutable
/// within one allocation that fits in a Rust slice. Native Arabic options
/// must remain stable. A nonpositive len accesses neither input nor options.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_charlen_len(input: *const c_char, len: c_int) -> c_int {
    if len <= 0 {
        return 0;
    }
    let limit = len as usize;
    let mut readable = 0;
    while readable < limit {
        // SAFETY: The caller supplies this prefix; stop at NUL before reading further.
        if unsafe { *input.add(readable) } == 0 {
            break;
        }
        readable += 1;
    }
    // SAFETY: The prefix is readable, and the caller supplies any final partial
    // codepoint's tail. Completing it preserves boundaries before the limit.
    let bytes = unsafe { read_indexing_input(input.cast(), readable) };
    // SAFETY: C owns these options and the caller excludes concurrent writes.
    let arabic_ligatures = unsafe { p_arshape != 0 && p_tbidi == 0 };
    cluster_count(bytes, limit, arabic_ligatures) as c_int
}

/// Checks the C boundary's lengths, write limits, and terminator behavior.
#[cfg(test)]
mod tests {
    use super::BoundaryClass;
    use super::CharBoundsOff;
    use super::GraphemeState;
    use super::IndicClass;
    use super::NativeGraphemeError;
    use super::c_int;
    use super::codepoint_bounds;
    use super::mb_utf_index_to_bytes;
    use super::mb_utflen;
    use super::normalize_native_encoding_name;
    use super::read_cluster_len;
    use super::remove_bom;
    use super::rustvim_bom_size;
    use super::rustvim_extract_locale_codeset;
    use super::utf_allow_break;
    use super::utf_allow_break_after;
    use super::utf_allow_break_before;
    use super::utf_ambiguous_width;
    use super::utf_byte2len;
    use super::utf_char2bytes;
    use super::utf_char2len;
    use super::utf_class_tab;
    use super::utf_cp_bounds;
    use super::utf_cp_bounds_len;
    use super::utf_eat_space;
    use super::utf_iscomposing_first;
    use super::utf_ptr2_char_info;
    use super::utf_ptr2char;
    use super::utf_ptr2len;
    use super::utf_ptr2len_len;
    use super::utf_strnicmp;
    use super::utf_valid_string;
    use crate::encoding::encoded_len;

    /// A malformed name may match a wide-encoding prefix.
    #[test]
    fn bom_size_uses_exact_utf8_name_and_wide_prefixes() {
        let cases: &[(&[u8], c_int)] = &[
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

    /// The locale adapter writes valid input and rejects invalid UTF-8.
    #[test]
    fn locale_codeset_requires_utf8_at_the_boundary() {
        let mut output = [b'x'; 50];
        // SAFETY: The input is NUL-terminated and output is a disjoint array.
        assert!(unsafe {
            rustvim_extract_locale_codeset(
                c"en_US.UTF-8@modifier".as_ptr(),
                output.as_mut_ptr().cast(),
                output.len(),
            )
        });
        assert_eq!(&output[..6], b"utf-8\0");

        let before = output;
        // SAFETY: The input is NUL-terminated and output is a disjoint array.
        assert!(!unsafe {
            rustvim_extract_locale_codeset(
                c"en_US.UTF-8\xff".as_ptr(),
                output.as_mut_ptr().cast(),
                output.len(),
            )
        });
        assert_eq!(output, before);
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

    /// Compares every BMP bit pattern, excluding U+070F handled by the entrypoint.
    #[cfg(any(
        target_arch = "x86",
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    ))]
    fn check_printability_kernel(check: impl Fn(u16) -> bool) {
        for value in 0..=u16::MAX {
            let expected = value == 0x070f || crate::printability::scalar(u32::from(value));
            assert_eq!(check(value), expected, "U+{value:04X}");
        }
    }

    /// NEON preserves all eight native intervals, including signed 16-bit boundaries.
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    #[test]
    fn neon_printability_matches_scalar() {
        check_printability_kernel(|value| {
            // SAFETY: This target's baseline guarantees NEON support.
            unsafe { crate::printability::aarch64::neon(value) }
        });
    }

    /// SSE2 preserves all native intervals on CPUs that support its instructions.
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    #[test]
    fn sse2_printability_matches_scalar() {
        if std::is_x86_feature_detected!("sse2") {
            check_printability_kernel(|value| {
                // SAFETY: Runtime detection verified SSE2 before entering this loop.
                unsafe { crate::printability::x86::sse2(value) }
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
                unsafe { crate::printability::x86::avx2(value) }
            });
        }
    }

    /// The exported predicate retains its result for legacy signed inputs.
    #[test]
    fn printability_export_preserves_signed_values() {
        for value in [i32::MIN, -1, 0, 0x070f, 0xd800, 0x110000, i32::MAX] {
            assert_eq!(
                super::utf_printable(value),
                crate::printability::scalar(value as u32),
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
                measure_printability(|value| crate::printability::scalar(value as u32), &input),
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
                                unsafe { crate::printability::x86::sse2(value as u16) }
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
                                unsafe { crate::printability::x86::avx2(value as u16) }
                            },
                            &input
                        ),
                    );
                }
            }
        }
    }

    /// Property conversions reject unknown tags instead of interpreting them as categories.
    #[test]
    fn native_grapheme_property_tags_are_checked() {
        for value in [0, 15, 16, 17, 18, 20, u8::MAX] {
            assert_eq!(
                BoundaryClass::try_from(value),
                Err(NativeGraphemeError::BoundaryClass { value })
            );
        }
        for value in [4, 20, u8::MAX] {
            assert_eq!(
                IndicClass::try_from(value),
                Err(NativeGraphemeError::IndicClass { value })
            );
        }
    }

    /// Packed state conversions preserve context and reject bits outside its native fields.
    #[test]
    fn native_grapheme_state_conversions_preserve_and_validate_context() {
        for stored in [0, 1, 0x13, 0x14, 0x105, 0x201, 0x314] {
            let state = GraphemeState::try_from(stored).expect("valid native context");
            assert_eq!(i32::from(state), stored);
        }
        for value in [-1, i32::MAX, 0x400, 0x1_0001] {
            assert_eq!(
                GraphemeState::try_from(value),
                Err(NativeGraphemeError::State { value })
            );
        }
        assert_eq!(
            GraphemeState::try_from(0x100),
            Err(NativeGraphemeError::BoundaryClass { value: 0 })
        );
    }

    /// The native predicate preserves ASCII fast paths and rejects non-scalar integers.
    #[test]
    fn leading_space_export_handles_ascii_and_invalid_values() {
        for value in 0..128 {
            assert!(!utf_iscomposing_first(value), "{value:#x}");
        }
        for value in [
            c_int::MIN,
            -1,
            0xd800,
            0xdfff,
            0x11_0000,
            0x20_0000,
            c_int::MAX,
        ] {
            assert!(!utf_iscomposing_first(value), "{value:#x}");
        }
        for value in [0x301, 0x20dd, 0x93e, 0x200d, 0x1f3fb] {
            assert!(utf_iscomposing_first(value), "{value:#x}");
        }
    }

    /// Checks the exported length at standard and legacy range boundaries.
    #[test]
    fn length_export_preserves_encoding_boundaries() {
        for codepoint in [
            i32::MIN,
            -1,
            0,
            0x7f,
            0x80,
            0x7ff,
            0x800,
            0xffff,
            0x1_0000,
            0x1f_ffff,
            0x20_0000,
            0x3ff_ffff,
            0x400_0000,
            i32::MAX,
        ] {
            assert_eq!(utf_char2len(codepoint) as usize, encoded_len(codepoint));
        }
    }

    /// Checks single-byte payloads without overwriting adjacent bytes.
    #[test]
    fn single_byte_export_does_not_append_a_terminator() {
        for (codepoint, expected) in [(0, 0), (0x41, 0x41), (-1, 0xff)] {
            let mut output = [0xa5_u8; 3];
            // SAFETY: The middle byte is writable and holds the full payload.
            let written = unsafe { utf_char2bytes(codepoint, output.as_mut_ptr().add(1).cast()) };
            assert_eq!(written, 1);
            assert_eq!(output, [0xa5, expected, 0xa5]);
        }
    }

    /// Checks all six legacy output bytes and both surrounding sentinels.
    #[test]
    fn six_byte_export_respects_buffer_boundaries() {
        let mut output = [0xa5_u8; 8];
        // SAFETY: Six bytes are writable starting at the second array element.
        let written = unsafe { utf_char2bytes(0x400_0000, output.as_mut_ptr().add(1).cast()) };
        assert_eq!(written, 6);
        assert_eq!(output, [0xa5, 0xfc, 0x84, 0x80, 0x80, 0x80, 0x80, 0xa5]);
    }

    /// Checks NUL and illegal lead bytes through the public C entry points.
    #[test]
    fn decoder_exports_preserve_nul_and_illegal_lead_bytes() {
        for first in [0_u8, 0x41, 0x80, 0xfe, 0xff] {
            let input = [first];
            // SAFETY: These lead bytes require only the single provided byte.
            unsafe {
                assert_eq!(utf_ptr2char(input.as_ptr().cast()), c_int::from(first));
                assert_eq!(utf_ptr2len(input.as_ptr().cast()), c_int::from(first != 0));
                assert_eq!(utf_ptr2len_len(input.as_ptr().cast(), 1), 1);
            }
            assert_eq!(utf_byte2len(c_int::from(first)), 1);
        }
    }

    /// Checks early termination before reading beyond a two-byte C string.
    #[test]
    fn decoder_exports_stop_at_a_terminating_nul() {
        for (first, len) in [(0xc2, 2), (0xe2, 3), (0xf0, 4), (0xf8, 5), (0xfc, 6)] {
            let input = [first, 0];
            // SAFETY: Both bytes are readable; the NUL stops every adapter.
            unsafe {
                assert_eq!(utf_ptr2char(input.as_ptr().cast()), c_int::from(first));
                assert_eq!(utf_ptr2len(input.as_ptr().cast()), 1);
                assert_eq!(utf_ptr2len_len(input.as_ptr().cast(), 6), 1);
                assert_eq!(utf_ptr2_char_info(input.as_ptr(), len), -1);
            }
        }
    }

    /// Checks required widths without reading beyond the supplied bound.
    #[test]
    fn bounded_export_preserves_incomplete_sequences() {
        let input = [0xf0_u8];
        for size in [-1, 0, 1] {
            // SAFETY: The adapter can read the first byte but no later byte.
            assert_eq!(unsafe { utf_ptr2len_len(input.as_ptr().cast(), size) }, 4);
        }
        let input = [0xf0_u8, 0x90];
        // SAFETY: Exactly two bytes are available under this bound.
        assert_eq!(unsafe { utf_ptr2len_len(input.as_ptr().cast(), 2) }, 4);
    }

    /// Checks CharInfo's negative markers and explicit-width arithmetic.
    #[test]
    fn charinfo_export_preserves_legacy_results() {
        for len in [0, 1] {
            let input = [0x80, 0x80];
            // SAFETY: Widths zero and one require these two readable bytes.
            assert_eq!(
                unsafe { utf_ptr2_char_info(input.as_ptr(), len) },
                i32::MIN + 0x2080
            );
        }
        let input = [0xe2, 0x82, 0xac];
        // SAFETY: The input supplies every byte read for both widths.
        unsafe {
            assert_eq!(utf_ptr2_char_info(input.as_ptr(), 3), 0x20ac);
            assert_eq!(utf_ptr2_char_info(input.as_ptr(), 2), 0x882);
        }
        let input = [0xfd, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf];
        // SAFETY: All six bytes are readable; these calls need no trailing NUL.
        unsafe {
            assert_eq!(utf_ptr2char(input.as_ptr().cast()), i32::MAX);
            assert_eq!(utf_ptr2len(input.as_ptr().cast()), 6);
            assert_eq!(utf_ptr2len_len(input.as_ptr().cast(), 6), 6);
            assert_eq!(utf_ptr2_char_info(input.as_ptr(), 6), i32::MAX);
        }
    }

    /// Keeps existing output counts and includes embedded NUL bytes.
    #[test]
    fn measurement_export_adds_to_native_counters() {
        let input = "A\0😀B".as_bytes();
        let mut codepoints = 7;
        let mut codeunits = 11;
        // SAFETY: The complete input and both independent counters are valid.
        unsafe {
            mb_utflen(
                input.as_ptr().cast(),
                input.len(),
                &mut codepoints,
                &mut codeunits,
            );
        }
        assert_eq!(codepoints, 11);
        assert_eq!(codeunits, 16);
    }

    /// Measures complete tails but clamps byte offsets to the supplied prefix.
    #[test]
    fn indexing_exports_complete_partial_codepoints() {
        let input = "A😀B".as_bytes();
        for len in 2..=5 {
            let mut codepoints = 0;
            let mut codeunits = 0;
            // SAFETY: The allocation includes the complete final sequence.
            unsafe {
                mb_utflen(input.as_ptr().cast(), len, &mut codepoints, &mut codeunits);
                assert_eq!(
                    mb_utf_index_to_bytes(input.as_ptr().cast(), len, 2, false),
                    len as isize
                );
                assert_eq!(
                    mb_utf_index_to_bytes(input.as_ptr().cast(), len, 2, true),
                    len as isize
                );
                assert_eq!(
                    mb_utf_index_to_bytes(input.as_ptr().cast(), len, 3, true),
                    len as isize
                );
                assert_eq!(
                    mb_utf_index_to_bytes(input.as_ptr().cast(), len, 4, true),
                    -1
                );
            }
            assert_eq!(codepoints, 2);
            assert_eq!(codeunits, 3);
        }
    }

    /// Stops tail reads at invalid continuations or a terminating NUL.
    #[test]
    fn indexing_exports_preserve_malformed_and_truncated_offsets() {
        let prefix = [b'A', 0xf0];
        // SAFETY: The indexed ASCII byte is complete; lookup must not inspect the tail.
        assert_eq!(
            unsafe { mb_utf_index_to_bytes(prefix.as_ptr().cast(), prefix.len(), 1, true) },
            1
        );
        for input in [&[0xf0, 0x9f, 0x98, b'A'][..], &[0xe2, 0x82, 0][..]] {
            for len in 1..input.len() {
                let mut codepoints = 0;
                let mut codeunits = 0;
                // SAFETY: Every tail byte through the first invalid byte is present.
                unsafe {
                    mb_utflen(input.as_ptr().cast(), len, &mut codepoints, &mut codeunits);
                    for utf16 in [false, true] {
                        assert_eq!(
                            mb_utf_index_to_bytes(input.as_ptr().cast(), len, 1, utf16),
                            len as isize
                        );
                        assert_eq!(
                            mb_utf_index_to_bytes(input.as_ptr().cast(), len, 2, utf16),
                            -1
                        );
                    }
                }
                assert_eq!(codepoints, 1);
                assert_eq!(codeunits, 1);
            }
        }
    }

    /// Preserves empty inputs, unsigned counter wrapping, and aliased outputs.
    #[test]
    fn indexing_exports_preserve_native_counter_updates() {
        let mut codepoints = usize::MAX;
        let mut codeunits = usize::MAX;
        // SAFETY: An empty prefix requires no input bytes; both counters are valid.
        unsafe {
            mb_utflen(b"".as_ptr().cast(), 0, &mut codepoints, &mut codeunits);
            assert_eq!(mb_utf_index_to_bytes(b"".as_ptr().cast(), 0, 0, false), 0);
            assert_eq!(mb_utf_index_to_bytes(b"".as_ptr().cast(), 0, 1, false), -1);
        }
        assert_eq!(codepoints, usize::MAX);
        assert_eq!(codeunits, usize::MAX);
        // SAFETY: The single ASCII byte and both counters are valid.
        unsafe {
            mb_utflen(b"A".as_ptr().cast(), 1, &mut codepoints, &mut codeunits);
        }
        assert_eq!(codepoints, 0);
        assert_eq!(codeunits, 0);

        let input = "A😀".as_bytes();
        let mut combined = 7;
        let output = &raw mut combined;
        // SAFETY: The complete input is readable, and both outputs may alias.
        unsafe {
            mb_utflen(input.as_ptr().cast(), input.len(), output, output);
        }
        assert_eq!(combined, 12);
    }

    /// Checks native offsets for every byte of standard and six-byte legacy encodings.
    #[test]
    fn boundary_exports_preserve_offsets() {
        for input in [
            "A😀e\u{301}".as_bytes(),
            &[0xfd, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf],
        ] {
            for index in 0..input.len() {
                let range = codepoint_bounds(input, index).unwrap();
                let expected = CharBoundsOff {
                    begin_off: (index - range.start) as i8,
                    end_off: (range.end - index) as i8,
                };
                // SAFETY: Both pointers and each complete sequence are within input.
                unsafe {
                    let base = input.as_ptr().cast();
                    let current = input.as_ptr().add(index).cast();
                    assert_eq!(
                        utf_cp_bounds_len(base, current, (input.len() - index) as c_int),
                        expected
                    );
                    assert_eq!(utf_cp_bounds(base, current), expected);
                }
            }
        }
    }

    /// Avoids reading beyond single-byte inputs even when the native limit is huge.
    #[test]
    fn boundary_exports_do_not_borrow_the_entire_limit() {
        for byte in [0_u8, b'A', 0x80, 0xfe, 0xff] {
            let input = [byte];
            let expected = CharBoundsOff {
                begin_off: 0,
                end_off: 1,
            };
            // SAFETY: These single-byte inputs require no surrounding readable bytes.
            unsafe {
                let pointer = input.as_ptr().cast();
                assert_eq!(utf_cp_bounds_len(pointer, pointer, c_int::MAX), expected);
                assert_eq!(utf_cp_bounds(pointer, pointer), expected);
            }
        }
    }

    /// Honors explicit lower and upper bounds without requiring a trailing NUL.
    #[test]
    fn boundary_exports_respect_native_bounds() {
        let input = [0xfc_u8, 0x84, 0x80, 0x80, 0x80, 0x80];
        let expected = CharBoundsOff {
            begin_off: 0,
            end_off: 1,
        };
        for end in 1..input.len() {
            for index in 0..end {
                // SAFETY: The explicit limit restricts all reads to this prefix.
                assert_eq!(
                    unsafe {
                        utf_cp_bounds_len(
                            input.as_ptr().cast(),
                            input.as_ptr().add(index).cast(),
                            (end - index) as c_int,
                        )
                    },
                    expected
                );
            }
        }
        for start in 1..input.len() {
            for index in start..input.len() {
                // SAFETY: The pointers and bounded suffix belong to the same array.
                assert_eq!(
                    unsafe {
                        utf_cp_bounds_len(
                            input.as_ptr().add(start).cast(),
                            input.as_ptr().add(index).cast(),
                            (input.len() - index) as c_int,
                        )
                    },
                    expected
                );
            }
        }
    }

    /// Stops an unbounded lookup at NUL before reading a missing legacy tail.
    #[test]
    fn boundary_exports_stop_at_terminating_nul() {
        let input = [0xfc_u8, 0];
        let expected = CharBoundsOff {
            begin_off: 0,
            end_off: 1,
        };
        // SAFETY: The readable NUL terminates any attempted continuation lookup.
        unsafe {
            let pointer = input.as_ptr().cast();
            assert_eq!(utf_cp_bounds_len(pointer, pointer, c_int::MAX), expected);
            assert_eq!(utf_cp_bounds(pointer, pointer), expected);
        }
    }

    /// Validates the explicit span, including NULs, without inspecting its suffix.
    #[test]
    fn validation_export_respects_explicit_spans() {
        let input = b"A\xc3\xa9\0\xff";
        for (len, expected) in [
            (0, true),
            (1, true),
            (2, false),
            (3, true),
            (4, true),
            (5, false),
        ] {
            // SAFETY: Both pointers bound a readable span within the same array.
            let actual =
                unsafe { utf_valid_string(input.as_ptr().cast(), input.as_ptr().add(len).cast()) };
            assert_eq!(actual, expected, "length {len}");
        }
    }

    /// Stops at the first NUL only when the native end pointer is null.
    #[test]
    fn validation_export_preserves_nul_termination() {
        let cases: &[(&[u8], bool)] = &[
            (&[0], true),
            (&[b'A', 0, 0xff], true),
            (&[b'A', 0xc3, 0], false),
            (&[0xe2, 0x82, 0], false),
            (&[0xfc, 0x84, 0x80, 0x80, 0x80, 0x80, 0, 0xff], true),
        ];
        for &(input, expected) in cases {
            // SAFETY: Every case contains a readable terminating NUL.
            assert_eq!(
                unsafe { utf_valid_string(input.as_ptr().cast(), std::ptr::null()) },
                expected,
                "{input:x?}"
            );
        }
    }

    /// Accepts a bounded legacy sequence without requiring a trailing NUL.
    #[test]
    fn validation_export_accepts_unterminated_spans() {
        let input = [0xfd_u8, 0xbf, 0xbf, 0xbf, 0xbf, 0xbf];
        for len in 0..=input.len() {
            // SAFETY: The explicit end stays within or one past this readable array.
            let actual =
                unsafe { utf_valid_string(input.as_ptr().cast(), input.as_ptr().add(len).cast()) };
            assert_eq!(actual, len == 0 || len == input.len(), "length {len}");
        }
    }

    /// Preserves empty and reversed ranges without examining the invalid bytes.
    #[test]
    fn validation_export_accepts_empty_ranges() {
        let input = [0xff_u8; 2];
        // SAFETY: All pointers belong to this array; neither range requires a read.
        unsafe {
            let base = input.as_ptr().cast();
            assert!(utf_valid_string(base, base));
            assert!(utf_valid_string(input.as_ptr().add(1).cast(), base));
        }
    }

    /// Reads only the first byte for NUL, illegal leads, and a one-byte bound.
    #[test]
    fn cluster_adapter_respects_single_byte_inputs() {
        // SAFETY: A zero limit performs no pointer access.
        assert_eq!(unsafe { read_cluster_len(std::ptr::null(), 0, false) }, 0);
        for (byte, limit, expected) in [
            (0_u8, usize::MAX, 0),
            (0x80, usize::MAX, 1),
            (0xff, usize::MAX, 1),
            (b'A', 1, 1),
        ] {
            let input = [byte];
            // SAFETY: Each case requires no bytes beyond this single-byte array.
            assert_eq!(
                unsafe { read_cluster_len(input.as_ptr(), limit, false) },
                expected
            );
        }
    }

    /// Stops before incomplete tails and converts an incomplete first sequence to one byte.
    #[test]
    fn cluster_adapter_handles_bounded_prefixes() {
        for (input, expected) in [
            (&[0xf0_u8][..], 1),
            (&[b'e', 0xcc][..], 1),
            (&[b'e', 0xcc, 0x81][..], 3),
        ] {
            // SAFETY: The explicit bound fits each initialized array without a NUL.
            assert_eq!(
                unsafe { read_cluster_len(input.as_ptr(), input.len(), false) },
                expected
            );
        }
    }

    /// Preserves emoji context and applies the supplied Arabic shaping policy.
    #[test]
    fn cluster_adapter_uses_safe_grapheme_rules() {
        for (text, arabic_ligatures, expected) in
            [("🧑‍🌾!", false, 11), ("لاَ!", false, 2), ("لاَ!", true, 6)]
        {
            // SAFETY: The readable ASCII suffix terminates candidate lookup.
            assert_eq!(
                unsafe { read_cluster_len(text.as_ptr(), usize::MAX, arabic_ligatures) },
                expected
            );
        }
        let malformed = [0xd8, 0x80, 0xff, 0];
        // SAFETY: The final NUL terminates this malformed but readable stream.
        assert_eq!(
            unsafe { read_cluster_len(malformed.as_ptr(), usize::MAX, false) },
            3
        );
    }

    /// Advances through all combining marks without rescanning the growing cluster.
    #[test]
    fn cluster_adapter_handles_long_clusters() {
        let input = format!("e{}x", "\u{301}".repeat(4096));
        // SAFETY: All marks and the terminating ASCII lookahead are readable.
        assert_eq!(
            unsafe { read_cluster_len(input.as_ptr(), usize::MAX, false) } as usize,
            input.len() - 1
        );
    }

    /// Every Latin-1 bit position reaches the native keyword or punctuation class.
    #[test]
    fn word_class_adapter_reads_keyword_bitmap() {
        for value in 1_usize..=255 {
            if matches!(value, 9 | 32 | 160) {
                continue;
            }
            let mut keywords = [0_u64; 4];
            keywords[value / 64] = 1 << (value % 64);
            // SAFETY: Both calls borrow the full initialized four-word bitmap.
            assert_eq!(
                unsafe { utf_class_tab(value as c_int, keywords.as_ptr()) },
                2,
                "{value:#x}"
            );
            keywords.fill(0);
            // SAFETY: The initialized bitmap remains readable for this call.
            assert_eq!(
                unsafe { utf_class_tab(value as c_int, keywords.as_ptr()) },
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
}
