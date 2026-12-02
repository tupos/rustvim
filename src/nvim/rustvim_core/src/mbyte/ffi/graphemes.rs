//! Native grapheme composition, measurement, and navigation adapters.

use std::ffi::CStr;

use rustvim_unicode::decoding::sequence_len;
use rustvim_unicode::graphemes::BoundaryClass;
use rustvim_unicode::graphemes::IndicClass;
use rustvim_unicode::graphemes::Properties;
use rustvim_unicode::graphemes::grapheme_character;

use super::codepoints::read_indexing_input;
use super::codepoints::read_prefix;
use super::codepoints::utf_cp_bounds;
use super::codepoints::utf_ptr2char;
use super::p_arshape;
use super::p_tbidi;
use crate::mbyte::graphemes::Cluster;
use crate::mbyte::graphemes::arabic_combines;
use crate::mbyte::graphemes::cluster_count;
use crate::mbyte::graphemes::codepoints_combine;
use crate::mbyte::graphemes::combines_with_space;
use crate::mbyte::graphemes::has_composing_pair;
use crate::mbyte::graphemes::head_offset;
use crate::mbyte::graphemes::last_composing_range;
use crate::mbyte::graphemes::state::BoundaryContext;
use crate::mbyte::graphemes::state::GraphemeState;

/// A native grapheme property or packed state has an unsupported representation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub(in crate::mbyte) enum NativeGraphemeError {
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

/// Encoded boundary class in the low byte of the C state.
struct NativeBoundaryTag(u8);

/// Encoded Indic role in the two bits above the boundary byte.
struct NativeIndicTag(u8);

impl TryFrom<NativeBoundaryTag> for BoundaryClass {
    type Error = NativeGraphemeError;

    /// Decodes a native property tag, rejecting unknown and context-only values.
    fn try_from(tag: NativeBoundaryTag) -> Result<Self, Self::Error> {
        use BoundaryClass::*;

        let value = tag.0;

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

impl From<BoundaryClass> for NativeBoundaryTag {
    /// Encodes a Unicode boundary class as its native property tag.
    fn from(value: BoundaryClass) -> Self {
        use BoundaryClass::*;

        Self(match value {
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
        })
    }
}

impl TryFrom<NativeIndicTag> for IndicClass {
    type Error = NativeGraphemeError;

    /// Decodes a native Indic tag, returning an error for unsupported values.
    fn try_from(tag: NativeIndicTag) -> Result<Self, Self::Error> {
        match tag.0 {
            0 => Ok(Self::None),
            1 => Ok(Self::Linker),
            2 => Ok(Self::Consonant),
            3 => Ok(Self::Extend),
            value => Err(NativeGraphemeError::IndicClass { value }),
        }
    }
}

impl From<IndicClass> for NativeIndicTag {
    /// Encodes a Unicode Indic role as its native property tag.
    fn from(value: IndicClass) -> Self {
        Self(match value {
            IndicClass::None => 0,
            IndicClass::Linker => 1,
            IndicClass::Consonant => 2,
            IndicClass::Extend => 3,
        })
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
            boundary => BoundaryContext::Class(NativeBoundaryTag(boundary).try_into()?),
        };
        Ok(Self {
            previous: Some(previous),
            indic: NativeIndicTag((value >> 8) as u8).try_into()?,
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
            BoundaryContext::Class(boundary) => NativeBoundaryTag::from(boundary).0,
            BoundaryContext::EmojiJoiner => 20,
        };
        i32::from(boundary) | (i32::from(NativeIndicTag::from(value.indic).0) << 8)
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
pub unsafe extern "C" fn utf_iscomposing(
    first: libc::c_int,
    second: libc::c_int,
    state: *mut i32,
) -> bool {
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
    first: *const libc::c_char,
    second: *const libc::c_char,
    state: *mut i32,
) -> bool {
    // SAFETY: The caller guarantees second's first byte is readable.
    if unsafe { *second.cast::<u8>() } < 0x80 {
        return false;
    }
    // SAFETY: The caller provides both readable sequences and optional state storage.
    unsafe { utf_iscomposing(utf_ptr2char(first), utf_ptr2char(second), state) }
}

/// Reports whether a native codepoint needs a leading display space.
///
/// ASCII, negative values, surrogates, and values above Unicode's range return false.
#[unsafe(no_mangle)]
pub extern "C" fn utf_iscomposing_first(codepoint: libc::c_int) -> bool {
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
    first: *const libc::c_char,
    second: *const libc::c_char,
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
pub unsafe extern "C" fn utf_has_composing_char(input: *const libc::c_char, len: usize) -> bool {
    if len == 0 {
        return false;
    }
    // SAFETY: The caller provides one immutable allocation spanning len bytes.
    let bytes = unsafe { std::slice::from_raw_parts(input.cast::<u8>(), len) };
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
    input: *const libc::c_char,
    len: usize,
) -> *const libc::c_char {
    if len == 0 {
        return std::ptr::null();
    }
    // SAFETY: The caller provides one immutable allocation spanning len bytes.
    let bytes = unsafe { std::slice::from_raw_parts(input.cast::<u8>(), len) };
    // SAFETY: The caller keeps native option storage stable throughout this scan.
    let arabic_ligatures = unsafe { p_arshape != 0 && p_tbidi == 0 };
    match last_composing_range(bytes, arabic_ligatures) {
        // SAFETY: The helper returns a nonempty range within the borrowed input.
        Some(range) => unsafe { input.add(range.start) },
        None => std::ptr::null(),
    }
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
pub unsafe extern "C" fn utf_head_off(
    base: *const libc::c_char,
    input: *const libc::c_char,
) -> libc::c_int {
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
    let bytes = unsafe { std::slice::from_raw_parts(base.cast::<u8>(), index + tail) };
    // SAFETY: C owns these option values and excludes concurrent writes for this call.
    let arabic_ligatures = unsafe { p_arshape != 0 && p_tbidi == 0 };
    head_offset(bytes, index, arabic_ligatures)
        .expect("the borrowed prefix contains the input position") as libc::c_int
}

/// Returns the distance to the cluster's end, or zero at its first byte.
///
/// # Safety
///
/// input must satisfy utf_head_off() for base. When it lies inside a cluster,
/// the cluster's start must also satisfy utfc_ptr2len(), including its readable
/// tail and next candidate or NUL. Native Arabic options must remain stable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_off_next(
    base: *const libc::c_char,
    input: *const libc::c_char,
) -> libc::c_int {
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
pub unsafe extern "C" fn mb_prevptr(
    base: *mut libc::c_char,
    input: *mut libc::c_char,
) -> *mut libc::c_char {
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

/// Measures a native cluster while borrowing one candidate at a time.
///
/// # Safety
///
/// For a positive `limit`, `input` must be non-null and readable through the
/// first cluster and its next candidate, a terminating NUL, or `limit` bytes,
/// whichever is reached first. Candidate reads stop at an invalid continuation.
/// The bytes must remain immutable. A zero limit does not access the pointer.
unsafe fn read_cluster_len(input: *const u8, limit: usize, arabic_ligatures: bool) -> libc::c_int {
    if limit == 0 {
        return 0;
    }
    // SAFETY: A positive limit guarantees the first readable byte.
    let first = unsafe { *input };
    if first == 0 {
        return 0;
    }
    // SAFETY: A non-NUL ASCII byte has a readable successor when limit exceeds one.
    if first.is_ascii() && (limit == 1 || unsafe { *input.add(1) }.is_ascii()) {
        return 1;
    }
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
        let bytes = unsafe { std::slice::from_raw_parts(input, position + candidate.len()) };
        if !cluster.extend(bytes) {
            break;
        }
    }
    cluster.len() as libc::c_int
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
pub unsafe extern "C" fn utfc_ptr2len_len(
    input: *const libc::c_char,
    size: libc::c_int,
) -> libc::c_int {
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
/// `input` must satisfy utfc_ptr2len_len() with a size of libc::c_int::MAX.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utfc_ptr2len(input: *const libc::c_char) -> libc::c_int {
    // SAFETY: The caller guarantees the terminated stream and stable options.
    unsafe { utfc_ptr2len_len(input, libc::c_int::MAX) }
}

/// Copies one display cluster and advances both native pointers.
/// A leading NUL consumes zero bytes. The copied byte ranges may overlap.
///
/// # Safety
/// `source` and `destination` must point to readable, writable, aligned pointer
/// slots outside the copied bytes. The source value must satisfy utfc_ptr2len()
/// while measuring the cluster. The destination must be non-null and writable
/// for the measured byte count. The caller must allow the byte copy and both
/// pointer updates, keeping the advanced pointers within their allocations or
/// immediately past their ends.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_copy_char(
    source: *mut *const libc::c_char,
    destination: *mut *mut libc::c_char,
) {
    // SAFETY: The caller supplies a readable pointer slot.
    let input = unsafe { *source };
    // SAFETY: The source and native options satisfy the length calculation.
    let len = usize::try_from(unsafe { utfc_ptr2len(input) })
        .expect("cluster byte length is nonnegative");
    // SAFETY: Both ranges cover len bytes, may overlap, and the caller permits
    // advancing the pointer slots by the same measured byte count.
    unsafe {
        std::ptr::copy(input, *destination, len);
        *destination = (*destination).add(len);
        *source = (*source).add(len);
    }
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
pub unsafe extern "C" fn mb_ptr2char_adv(input: *mut *const libc::c_char) -> libc::c_int {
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

/// Counts clusters in a native NUL-terminated string, or zero for null.
///
/// # Safety
///
/// A non-null input must point to an immutable NUL-terminated string that fits
/// in a Rust slice. Native Arabic options must remain stable during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mb_charlen(input: *const libc::c_char) -> libc::c_int {
    if input.is_null() {
        return 0;
    }
    // SAFETY: The caller guarantees the readable, immutable terminated string.
    let bytes = unsafe { CStr::from_ptr(input) }.to_bytes_with_nul();
    // SAFETY: C owns these options and the caller excludes concurrent writes.
    let arabic_ligatures = unsafe { p_arshape != 0 && p_tbidi == 0 };
    cluster_count(bytes, usize::MAX, arabic_ligatures) as libc::c_int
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
pub unsafe extern "C" fn mb_charlen_len(
    input: *const libc::c_char,
    len: libc::c_int,
) -> libc::c_int {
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
    cluster_count(bytes, limit, arabic_ligatures) as libc::c_int
}

#[cfg(test)]
mod tests {
    use super::BoundaryClass;
    use super::GraphemeState;
    use super::IndicClass;
    use super::NativeBoundaryTag;
    use super::NativeGraphemeError;
    use super::NativeIndicTag;
    use super::mb_copy_char;
    use super::read_cluster_len;
    use super::utf_iscomposing_first;

    /// Property conversions reject unknown tags instead of interpreting them as categories.
    #[test]
    fn native_grapheme_property_tags_are_checked() {
        for value in [0, 15, 16, 17, 18, 20, u8::MAX] {
            assert_eq!(
                BoundaryClass::try_from(NativeBoundaryTag(value)),
                Err(NativeGraphemeError::BoundaryClass { value })
            );
        }
        for value in [4, 20, u8::MAX] {
            assert_eq!(
                IndicClass::try_from(NativeIndicTag(value)),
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
            libc::c_int::MIN,
            -1,
            0xd800,
            0xdfff,
            0x11_0000,
            0x20_0000,
            libc::c_int::MAX,
        ] {
            assert!(!utf_iscomposing_first(value), "{value:#x}");
        }
        for value in [0x301, 0x20dd, 0x93e, 0x200d, 0x1f3fb] {
            assert!(utf_iscomposing_first(value), "{value:#x}");
        }
    }

    /// Copies the complete combining cluster even when the byte ranges overlap.
    #[test]
    fn copy_cluster_advances_both_pointers() {
        let mut bytes = *b"e\xcc\x81x\0";
        let start = bytes.as_mut_ptr().cast::<libc::c_char>();
        let mut source = start.cast_const();
        let mut destination = start.wrapping_add(1);

        // SAFETY: The source has readable lookahead, and the destination holds
        // the three copied bytes in the same array. Both pointer slots are writable.
        unsafe { mb_copy_char(&mut source, &mut destination) };

        assert_eq!(&bytes, b"ee\xcc\x81\0");
        assert_eq!(source, start.wrapping_add(3).cast_const());
        assert_eq!(destination, start.wrapping_add(4));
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

    /// Handles ASCII boundaries and incomplete sequences within the supplied bound.
    #[test]
    fn cluster_adapter_handles_bounded_prefixes() {
        for (input, expected) in [
            (b"ab".as_slice(), 1),
            (b"a\0".as_slice(), 1),
            (&[0xf0_u8][..], 1),
            (&[b'e', 0xcc][..], 1),
            (&[b'e', 0xcc, 0x81][..], 3),
        ] {
            // SAFETY: The entire bounded prefix is initialized.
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
}
