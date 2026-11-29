#pragma once

#include <assert.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <sys/types.h>  // IWYU pragma: keep
#include <uv.h>  // IWYU pragma: keep

#include "nvim/api/private/defs.h"
#include "nvim/ascii_defs.h"
#include "nvim/cmdexpand_defs.h"  // IWYU pragma: keep
#include "nvim/eval/typval_defs.h"  // IWYU pragma: keep
#include "nvim/func_attr.h"
#include "nvim/macros_defs.h"
#include "nvim/mbyte_defs.h"  // IWYU pragma: keep
#include "nvim/option_vars.h"
#include "nvim/pos_defs.h"
#include "nvim/types_defs.h"  // IWYU pragma: keep

#define GRAPHEME_STATE_INIT 0

#include "mbyte.h.generated.h"
#include "mbyte.h.inline.generated.h"

#ifdef MSWIN
/// Converts UTF-8 to UTF-16. With length -1, includes the input NUL.
/// Returns zero and a NUL-terminated buffer to xfree(), or a libuv error and NULL.
EXTERN_EXPORT(int, utf8_to_utf16)(const char *utf8, int utf8len, wchar_t **utf16)
  REAL_FATTR_NONNULL_ALL;
/// Converts UTF-16 to UTF-8. With length -1, includes the input NUL.
/// Returns zero and a NUL-terminated buffer to xfree(), or a libuv error and NULL.
EXTERN_EXPORT(int, utf16_to_utf8)(const wchar_t *utf16, int utf16len, char **utf8)
  REAL_FATTR_NONNULL_ALL;
#endif

/// Returns the byte length of Neovim's extended UTF-8 representation.
DLLEXPORT int utf_char2len(int c) REAL_FATTR_CONST REAL_FATTR_WARN_UNUSED_RESULT;
/// Encodes one value without a NUL terminator; writes utf_char2len(c) bytes.
DLLEXPORT int utf_char2bytes(int c, char *buf) REAL_FATTR_NONNULL_ALL;
/// Returns the leading-byte width; invalid leading bytes occupy one byte.
DLLEXPORT int utf_byte2len(int b) REAL_FATTR_PURE REAL_FATTR_WARN_UNUSED_RESULT;
/// Decodes one value; malformed sequences return their first byte.
DLLEXPORT int utf_ptr2char(const char *p)
  REAL_FATTR_PURE REAL_FATTR_WARN_UNUSED_RESULT REAL_FATTR_NONNULL_ALL;
/// Returns zero for NUL, one for malformed input, or the sequence width.
DLLEXPORT int utf_ptr2len(const char *p)
  REAL_FATTR_PURE REAL_FATTR_WARN_UNUSED_RESULT REAL_FATTR_NONNULL_ALL;
/// Returns the first codepoint and advances past its cluster.
/// A raw NUL returns zero without advancing.
DLLEXPORT int mb_ptr2char_adv(const char **const pp) REAL_FATTR_NONNULL_ALL;
/// Copies the first display cluster and advances both pointers. Buffers may overlap.
DLLEXPORT void mb_copy_char(const char **const fp, char **const tp) REAL_FATTR_NONNULL_ALL;
/// Returns one codepoint and advances past its bytes; combining marks stay separate.
/// A raw NUL returns zero without advancing.
DLLEXPORT int mb_cptr2char_adv(const char **pp) REAL_FATTR_NONNULL_ALL;
/// Returns the required width, including for incomplete bounded sequences.
DLLEXPORT int utf_ptr2len_len(const char *p, int size)
  REAL_FATTR_PURE REAL_FATTR_NONNULL_ALL REAL_FATTR_WARN_UNUSED_RESULT;
/// Decodes an explicit multibyte width; malformed input returns a negative value.
DLLEXPORT int32_t utf_ptr2CharInfo_impl(const uint8_t *p, uintptr_t len)
  REAL_FATTR_PURE REAL_FATTR_NONNULL_ALL REAL_FATTR_WARN_UNUSED_RESULT;
/// Adds UTF-32/UTF-16 lengths for len bytes, including embedded NULs.
/// Completes a final partial codepoint using readable bytes beyond len.
DLLEXPORT void mb_utflen(const char *s, size_t len, size_t *codepoints, size_t *codeunits)
  REAL_FATTR_NONNULL_ALL;
/// Converts a character index; returns -1 when it is out of range.
/// Uses the same partial-codepoint rule as mb_utflen().
/// Returned byte offsets never exceed len.
DLLEXPORT ssize_t mb_utf_index_to_bytes(const char *s, size_t len, size_t index, bool use_utf16_units)
  REAL_FATTR_PURE REAL_FATTR_NONNULL_ALL;
/// Finds the containing codepoint; malformed bytes have offsets { 0, 1 }.
/// base limits backward lookup; p_len limits bytes starting at p_in.
DLLEXPORT CharBoundsOff utf_cp_bounds_len(const char *base, const char *p_in, int p_len)
  REAL_FATTR_PURE REAL_FATTR_NONNULL_ALL;
/// Finds the containing codepoint in a NUL-terminated byte stream.
DLLEXPORT CharBoundsOff utf_cp_bounds(const char *base, const char *p_in)
  REAL_FATTR_PURE REAL_FATTR_NONNULL_ALL;
/// Validates Neovim-compatible sequences; a null end stops at the first NUL.
/// With an explicit end, embedded NUL bytes are included.
DLLEXPORT bool utf_valid_string(const char *s, const char *end)
  REAL_FATTR_PURE REAL_FATTR_NONNULL_ARG(1);
/// Returns the first cluster's byte length, including combining characters.
/// NUL occupies zero bytes; malformed first sequences occupy one byte.
DLLEXPORT int utfc_ptr2len(const char *p)
  REAL_FATTR_PURE REAL_FATTR_WARN_UNUSED_RESULT REAL_FATTR_NONNULL_ALL;
/// Measures at most size bytes; a nonpositive size returns zero without reading p.
DLLEXPORT int utfc_ptr2len_len(const char *p, int size)
  REAL_FATTR_PURE REAL_FATTR_WARN_UNUSED_RESULT;
/// Shows the bytes of the cluster under the cursor for g8.
DLLEXPORT void show_utf8(void);
/// Searches for an illegal byte through the supplied line reader.
/// Returns a position with lnum zero when no match is found.
pos_T rustvim_find_illegal(pos_T start, linenr_T last, const char *encoding,
                         const char *fileencoding, String (*read_line)(linenr_T))
  REAL_FATTR_NONNULL_ARG(3, 4, 5) REAL_FATTR_WARN_UNUSED_RESULT;
/// Adjusts a cursor's byte column and virtual offset for the supplied line.
pos_T rustvim_adjust_cursor_columns(const char *line, colnr_T len, pos_T cursor)
  REAL_FATTR_NONNULL_ARG(1) REAL_FATTR_WARN_UNUSED_RESULT;

/// Unescapes a multibyte key into five writable bytes and advances input on success.
const char *rustvim_unescape_multibyte(const char **input, char *output)
  REAL_FATTR_NONNULL_ALL REAL_FATTR_WARN_UNUSED_RESULT;

/// One setcellwidths() list item and its leading run of numbers.
typedef struct {
  const listitem_T *item;  ///< Current item, used to advance the list iterator.
  varnumber_T numbers[4];  ///< At most three fields plus one extra number.
  size_t count;  ///< Number of fields read.
  bool is_list;  ///< The item is a non-null Vimscript list.
} CellWidthRow;

/// Returns one value's display width; ASCII and negative values occupy one cell.
/// Unprintable non-ASCII values use four- or six-cell escapes.
DLLEXPORT int utf_char2cells(int c) REAL_FATTR_PURE;
/// Reports the first overlapping range found when preparing a replacement.
DLLEXPORT void cellwidths_report_overlap(varnumber_T start);
/// Validates the list in order, then installs it if check_options accepts it.
/// Returns false and reports the native error if any item or option is invalid.
bool rustvim_cellwidths_update(const list_T *list, int size,
                               CellWidthRow (*read_row)(const list_T *, const listitem_T *),
                               bool (*check_options)(void))
  REAL_FATTR_NONNULL_ARG(1, 3, 4) REAL_FATTR_WARN_UNUSED_RESULT;
/// Writes the active sorted ranges into a Vimscript return list.
DLLEXPORT void rustvim_cellwidths_list(typval_T *rettv) REAL_FATTR_NONNULL_ALL;

/// Folds one value only when its full Unicode fold contains one codepoint.
/// Expanding folds, invalid codepoints, and legacy values remain unchanged.
DLLEXPORT int utf_fold(int c) REAL_FATTR_PURE;

/// Compares case-folded values within independent byte limits or until NUL.
/// Malformed sequences use unsigned byte comparison.
DLLEXPORT int utf_strnicmp(const char *s1, const char *s2, size_t n1, size_t n2)
  REAL_FATTR_PURE REAL_FATTR_WARN_UNUSED_RESULT;

/// Compares case-folded values with the same byte limit for both strings.
DLLEXPORT int mb_strnicmp(const char *s1, const char *s2, size_t n)
  REAL_FATTR_PURE REAL_FATTR_WARN_UNUSED_RESULT;
/// Compares case-folded strings up to MAXCOL bytes.
DLLEXPORT int mb_stricmp(const char *s1, const char *s2)
  REAL_FATTR_PURE REAL_FATTR_NONNULL_ALL REAL_FATTR_WARN_UNUSED_RESULT;
/// Compares strings with optional case folding.
DLLEXPORT int mb_strcmp_ic(bool ic, const char *s1, const char *s2)
  REAL_FATTR_PURE REAL_FATTR_NONNULL_ALL REAL_FATTR_WARN_UNUSED_RESULT;

/// Returns the BOM size for a buffer encoding name.
int rustvim_bom_size(const char *encoding) REAL_FATTR_PURE REAL_FATTR_NONNULL_ALL;
/// Removes UTF-8 BOMs in place up to the first NUL.
DLLEXPORT void remove_bom(char *s) REAL_FATTR_NONNULL_ALL;

/// Returns the native properties of a canonical encoding name.
DLLEXPORT int enc_canon_props(const char *name) REAL_FATTR_PURE;
/// Returns a pointer past a leading 2byte- or 8bit- prefix.
DLLEXPORT char *enc_skip(char *name) REAL_FATTR_PURE REAL_FATTR_NONNULL_ALL;
/// Returns an allocated canonical name. Exact "default" uses the startup encoding.
DLLEXPORT char *enc_canonize(char *name) REAL_FATTR_NONNULL_ALL REAL_FATTR_NONNULL_RET;
/// Returns the canonical encoding for the current locale, or NULL when unavailable.
/// Release the result of either function with xfree().
DLLEXPORT char *enc_locale(void);

/// Returns a borrowed encoding name for completion, or NULL after the last entry.
DLLEXPORT char *get_encoding_name(expand_T *xp, int idx) REAL_FATTR_PURE;

/// Sets up conversion between canonical encoding names, using UTF-8 for wide encodings.
/// Initialize vc_type to CONV_NONE before first use. Pass NULL names to release the converter.
/// Returns FAIL for an unsupported conversion, leaving vcp reset.
DLLEXPORT int convert_setup(vimconv_T *vcp, char *from, char *to) REAL_FATTR_NONNULL_ARG(1);
/// Sets up conversion with independent wide-encoding handling for each name.
DLLEXPORT int convert_setup_ext(vimconv_T *vcp, char *from, bool from_unicode_is_utf8, char *to,
                               bool to_unicode_is_utf8)
  REAL_FATTR_NONNULL_ARG(1);
/// Converts *lenp bytes, or a NUL-terminated string when lenp is NULL.
/// The caller frees the result with xfree(). Failure returns NULL and leaves lenp unchanged.
DLLEXPORT char *string_convert(const vimconv_T *vcp, char *ptr, size_t *lenp);
/// Also reports an incomplete input tail when unconvlenp is supplied.
DLLEXPORT char *string_convert_ext(const vimconv_T *vcp, char *ptr, size_t *lenp, size_t *unconvlenp);

/// Converts a script string and returns storage for xfree(), or NULL on failure.
/// With a NULL length, use Vimscript's NUL-terminated input and conversion rules.
/// Otherwise use *length input bytes and update *length with the output size.
char *rustvim_script_iconv(const char *input, const char *from, const char *to, size_t *length)
  REAL_FATTR_NONNULL_ARG(1, 2, 3) REAL_FATTR_WARN_UNUSED_RESULT;

/// Opens a converter after removing any Vim-specific encoding prefix.
DLLEXPORT void *my_iconv_open(char *to, char *from) REAL_FATTR_NONNULL_ALL;
/// Converts one chunk or resets shift state when input and input_left are NULL.
size_t rustvim_iconv(iconv_t descriptor, const char **input, size_t *input_left,
                     char **output, size_t *output_left);
/// Releases a converter opened by my_iconv_open().
int rustvim_iconv_close(iconv_t descriptor);

/// Returns true when punctuation suppresses the space inserted by a line join.
DLLEXPORT bool utf_eat_space(int c) REAL_FATTR_CONST REAL_FATTR_WARN_UNUSED_RESULT;
/// Returns true when a formatted line can start with this value.
DLLEXPORT bool utf_allow_break_before(int c) REAL_FATTR_CONST REAL_FATTR_WARN_UNUSED_RESULT;
/// Returns true when a formatted line can end with this value.
DLLEXPORT bool utf_allow_break_after(int c) REAL_FATTR_CONST REAL_FATTR_WARN_UNUSED_RESULT;
/// Returns true when wrapping can split between the two values.
DLLEXPORT bool utf_allow_break(int first, int second) REAL_FATTR_CONST REAL_FATTR_WARN_UNUSED_RESULT;

/// Returns the uppercase equivalent under the current 'casemap' and locale.
DLLEXPORT int mb_toupper(int c);
/// Returns the lowercase equivalent under the current 'casemap' and locale.
DLLEXPORT int mb_tolower(int c);
/// Tests whether the uppercase mapping changes this value.
DLLEXPORT bool mb_islower(int c);
/// Tests whether the lowercase mapping changes this value.
DLLEXPORT bool mb_isupper(int c);
/// Tests whether either case mapping changes this value.
DLLEXPORT bool mb_isalpha(int c) REAL_FATTR_WARN_UNUSED_RESULT;

/// Applies native printability ranges; callers handle ASCII classification.
/// Legacy values outside the excluded ranges retain their native result.
DLLEXPORT bool utf_printable(int c) REAL_FATTR_CONST;

/// Checks the first codepoint or immediate VS16 for potentially varying terminal width.
/// Reads the required prefix; malformed bases retain one-byte recovery.
DLLEXPORT bool utf_ambiguous_width(const char *p) REAL_FATTR_PURE REAL_FATTR_NONNULL_ALL;

/// Returns the word class of a codepoint using the current buffer's 'iskeyword'.
EXTERN_EXPORT(int, utf_class)(int c) REAL_FATTR_PURE;
/// Returns the word class at p using the current buffer's 'iskeyword'.
EXTERN_EXPORT(int, mb_get_class)(const char *p) REAL_FATTR_PURE;

/// Returns Neovim's word class using the supplied buffer keyword bitmap.
/// Negative values are punctuation; non-scalar positive values are ordinary words.
/// chartab is read only for Latin-1 values other than NUL, tab, space, and NBSP.
DLLEXPORT int utf_class_tab(int c, const uint64_t *chartab) REAL_FATTR_PURE;
/// Returns the word class of the first sequence or single byte at p.
DLLEXPORT int mb_get_class_tab(const char *p, const uint64_t *chartab) REAL_FATTR_PURE;

/// Checks legacy composing categories Mn and Me; invalid codepoints return false.
/// Retained for legacy regular-expression, spelling, and conversion behavior.
DLLEXPORT bool utf_iscomposing_legacy(int c) REAL_FATTR_CONST;
/// Checks all Unicode letter, mark, and number categories; invalid codepoints return false.
DLLEXPORT bool utf_isalnum(int c) REAL_FATTR_CONST;

/// Checks character pointers with optional native-compatible grapheme state.
/// Raw ASCII at p2 returns false without changing state.
DLLEXPORT bool utf_composinglike(const char *p1, const char *p2, GraphemeState *state)
  REAL_FATTR_NONNULL_ARG(1, 2);
/// Checks decoded values; NULL state selects pair-local rules.
DLLEXPORT bool utf_iscomposing(int c1, int c2, GraphemeState *state);

/// Checks two separately positioned characters using null-state rules.
/// Raw ASCII at p2 returns false before p1 is read.
DLLEXPORT bool utf_composinglike_pair(const char *p1, const char *p2)
  REAL_FATTR_PURE REAL_FATTR_NONNULL_ALL;

/// Checks whether the first pair combines under null-state rules.
/// Reads at most len bytes; raw ASCII starts a new cluster.
DLLEXPORT bool utf_has_composing_char(const char *p, size_t len) REAL_FATTR_PURE;

/// Returns the last composing component of the first cluster, or NULL.
/// Reads at most len bytes and stops at NUL; malformed bytes retain native recovery.
DLLEXPORT const char *utf_last_composing_char(const char *p, size_t len) REAL_FATTR_PURE;

/// Returns whether c combines with a preceding space and needs a leading space.
/// ASCII and invalid codepoints return false.
DLLEXPORT bool utf_iscomposing_first(int c) REAL_FATTR_PURE;

/// Counts clusters up to NUL; a null string has length zero.
DLLEXPORT int mb_charlen(const char *str) REAL_FATTR_PURE;
/// Counts clusters starting before len, stopping at NUL.
/// A partial final codepoint needs readable bytes beyond len.
DLLEXPORT int mb_charlen_len(const char *str, int len)
  REAL_FATTR_PURE REAL_FATTR_NONNULL_ALL;

/// Finds the byte distance to the containing cluster's start.
/// ASCII, NUL, and malformed bytes return zero; base limits lookbehind.
DLLEXPORT int utf_head_off(const char *base, const char *p)
  REAL_FATTR_PURE REAL_FATTR_NONNULL_ARG(2);

/// Returns the distance to the cluster's end, or zero at its first byte.
DLLEXPORT int mb_off_next(const char *base, const char *p)
  REAL_FATTR_PURE REAL_FATTR_NONNULL_ARG(2);
/// Returns the previous cluster's start; p at or before line is unchanged.
DLLEXPORT char *mb_prevptr(char *line, char *p) REAL_FATTR_PURE;

/// Measures one cluster and returns its next decoded character.
/// A leading NUL leaves cur unchanged and reports its escape width.
DLLEXPORT ClusterInfo utf_ClusterInfo(StrCharInfo cur) REAL_FATTR_PURE;
/// Measures one counted cluster, including embedded NULs, and updates size.
/// cur describes the first character; size must include its positive length.
DLLEXPORT ClusterInfo utf_ClusterInfo_len(StrCharInfo cur, int *size)
  REAL_FATTR_NONNULL_ARG(2);

/// Measures one cluster, including ASCII escape widths and a leading NUL.
DLLEXPORT int ptr2cells(const char *p);
/// Measures one cluster; every raw ASCII byte occupies one cell.
DLLEXPORT int utf_ptr2cells(const char *p) REAL_FATTR_PURE REAL_FATTR_NONNULL_ALL;
/// Measures display cells up to NUL, using escape widths for unprintable text.
DLLEXPORT int mb_string2cells(const char *str) REAL_FATTR_PURE REAL_FATTR_NONNULL_ALL;
/// Measures the signed-int conversion of size bytes, including embedded NULs.
/// A nonpositive converted count returns zero.
DLLEXPORT int mb_string2cells_len(const char *str, size_t size)
  REAL_FATTR_PURE REAL_FATTR_NONNULL_ARG(1);

enum {
  kInvalidByteCells = 4,
};

// Return byte length of character that starts with byte "b".
// Returns 1 for a single-byte character.
// MB_BYTE2LEN_CHECK() can be used to count a special key as one byte.
// Don't call MB_BYTE2LEN(b) with b < 0 or b > 255!
#define MB_BYTE2LEN(b)         utf8len_tab[b]
#define MB_BYTE2LEN_CHECK(b)   (((b) < 0 || (b) > 255) ? 1 : utf8len_tab[b])

extern const uint8_t utf8len_tab_zero[256];

extern const uint8_t utf8len_tab[256];

// Use our own character-case definitions, because the current locale may
// differ from what the .spl file uses.
// These must not be called with negative number!
// Multi-byte implementation.  For Unicode we can call utf_*(), but don't do
// that for ASCII, because we don't want to use 'casemap' here.  Otherwise use
// the "w" library function for characters above 255.
#define SPELL_TOFOLD(c) ((c) >= 128 ? utf_fold(c) : (int)spelltab.st_fold[c])

#define SPELL_TOUPPER(c) ((c) >= 128 ? mb_toupper(c) : (int)spelltab.st_upper[c])

#define SPELL_ISUPPER(c) ((c) >= 128 ? mb_isupper(c) : spelltab.st_isu[c])

// MB_PTR_ADV(): advance a pointer to the next character, taking care of
// multi-byte characters if needed. Skip over composing chars.
#define MB_PTR_ADV(p)      (p += utfc_ptr2len((char *)p))

// MB_PTR_BACK(): backup a pointer to the previous character, taking care of
// multi-byte characters if needed. Only use with "p" > "s" !
#define MB_PTR_BACK(s, p) \
  (p -= utf_head_off((char *)(s), (char *)(p) - 1) + 1)

/// Check whether a given UTF-8 byte is a trailing byte (10xx.xxxx).

static inline bool utf_is_trail_byte(uint8_t const byte)
  FUNC_ATTR_CONST FUNC_ATTR_ALWAYS_INLINE
{
  // uint8_t is for clang to use smaller cmp
  return (uint8_t)(byte & 0xC0U) == 0x80U;
}

/// Convert a UTF-8 byte sequence to a Unicode code point.
/// Handles ascii, multibyte sequiences and illegal sequences.
///
/// @param[in]  p_in  String to convert.
///
/// @return information abouth the character. When the sequence is illegal,
/// "value" is negative, "len" is 1.
static inline CharInfo utf_ptr2CharInfo(char const *const p_in)
  FUNC_ATTR_NONNULL_ALL FUNC_ATTR_PURE FUNC_ATTR_WARN_UNUSED_RESULT FUNC_ATTR_ALWAYS_INLINE
{
  uint8_t const *const p = (uint8_t const *)p_in;
  uint8_t const first = *p;
  if (first < 0x80) {
    return (CharInfo){ .value = first, .len = 1 };
  } else {
    int len = utf8len_tab[first];
    int32_t const code_point = utf_ptr2CharInfo_impl(p, (uintptr_t)len);
    if (code_point < 0) {
      len = 1;
    }
    return (CharInfo){ .value = code_point, .len = len };
  }
}

static inline StrCharInfo utf_ptr2StrCharInfo(const char *ptr)
  FUNC_ATTR_NONNULL_ALL FUNC_ATTR_ALWAYS_INLINE FUNC_ATTR_PURE
{
  return (StrCharInfo){ .ptr = ptr, .chr = utf_ptr2CharInfo(ptr) };
}

static inline CharInfo utf_ptr2CharInfo_len(char const *const p_in, int size)
  FUNC_ATTR_NONNULL_ALL FUNC_ATTR_PURE FUNC_ATTR_WARN_UNUSED_RESULT FUNC_ATTR_ALWAYS_INLINE
{
  uint8_t const *const p = (uint8_t const *)p_in;
  assert(size >= 0);
  if (size == 0) {
    return (CharInfo){ .value = -1, .len = 1 };
  }

  uint8_t const first = *p;
  if (first < 0x80) {
    return (CharInfo){ .value = first, .len = 1 };
  } else {
    int len = utf8len_tab[first];
    if (len > size) {
      return (CharInfo){ .value = -1, .len = 1 };
    }
    int32_t const code_point = utf_ptr2CharInfo_impl(p, (uintptr_t)len);
    if (code_point < 0) {
      len = 1;
    }
    return (CharInfo){ .value = code_point, .len = len };
  }
}

static inline StrCharInfo utf_ptr2StrCharInfo_len(const char *ptr, int size)
  FUNC_ATTR_NONNULL_ALL FUNC_ATTR_ALWAYS_INLINE FUNC_ATTR_PURE
{
  return (StrCharInfo){ .ptr = ptr, .chr = utf_ptr2CharInfo_len(ptr, size) };
}

/// Return number of display cells occupied by ASCII byte "b".
///
/// chars outside of the range 0 <= b <= 127 is considered unprintable.
/// Use a proper wrapper for multibyte chars depending on the context, like
/// char2cells() or ptr2cells()
/// A TAB is counted as two or four cells: "^I" or "<09>".
///
/// @param b
///
/// @return Number of display cells.
static inline int ascii2cells(int b)
  FUNC_ATTR_PURE
{
  return (b >= ' ' && b <= '~') ? 1 : dy_escape_width;
}
