/// mbyte.c: Code specifically for handling multi-byte characters.
/// Multibyte extensions partly by Sung-Hoon Baek
///
/// Strings internal to Nvim are always encoded as UTF-8 (thus the legacy
/// 'encoding' option is always "utf-8").
///
/// The cell width on the display needs to be determined from the character
/// value. Recognizing UTF-8 bytes is easy: 0xxx.xxxx is a single-byte char,
/// 10xx.xxxx is a trailing byte, 11xx.xxxx is a leading byte of a multi-byte
/// character. To make things complicated, up to six composing characters
/// are allowed. These are drawn on top of the first char. For most editing
/// the sequence of bytes with composing characters included is considered to
/// be one character.
///
/// UTF-8 is used everywhere in the core. This is in registers, text
/// manipulation, buffers, etc. Nvim core communicates with external plugins
/// and GUIs in this encoding.
///
/// The encoding of a file is specified with 'fileencoding'.  Conversion
/// is to be done when it's different from "utf-8".
///
/// Vim scripts may contain an ":scriptencoding" command. This has an effect
/// for some commands, like ":menutrans".

#include <assert.h>
#include <ctype.h>
#include <limits.h>
#include <stdbool.h>
#include <stddef.h>
#include <wctype.h>

#include "auto/config.h"
#include "nvim/arabic.h"
#include "nvim/ascii_defs.h"
#include "nvim/assert_defs.h"
#include "nvim/buffer_defs.h"
#include "nvim/charset.h"
#include "nvim/cmdexpand_defs.h"
#include "nvim/cursor.h"
#include "nvim/globals.h"
#include "nvim/grid.h"
#include "nvim/input.h"
#include "nvim/macros_defs.h"
#include "nvim/mark.h"
#include "nvim/mbyte.h"
#include "nvim/mbyte_defs.h"
#include "nvim/memline.h"
#include "nvim/message.h"
#include "nvim/option_vars.h"
#include "nvim/optionstr.h"
#include "nvim/os/os.h"
#include "nvim/pos_defs.h"
#include "nvim/strings.h"
#include "nvim/types_defs.h"
#include "nvim/vim_defs.h"

// uncrustify:off
#include "mbyte.c.generated.h"
// uncrustify:on

/// Returns the byte count of the current buffer's BOM.
int bomb_size(void)
  FUNC_ATTR_PURE
{
  return curbuf->b_p_bomb && !curbuf->b_p_bin ? rustvim_bom_size(curbuf->b_p_fenc) : 0;
}

/// Exposes cluster width and screen-character encoding to the native tests.
schar_T unittest_schar_from_cluster(const char *buf, int *firstc, int *cells)
{
  StrCharInfo ci = utf_ptr2StrCharInfo(buf);
  ClusterInfo cli = utf_ClusterInfo(ci);
  *firstc = ci.chr.value;
  *cells = cli.cells;
  return ci.chr.value >= 0 ? schar_from_cluster(ci, cli) : 0;
}

/// Applies the platform's narrow or wide locale case mapping.
int rustvim_locale_case(int c, bool upper, bool wide)
{
  STATIC_ASSERT(kOptCmpFlagInternal == 0x01 && kOptCmpFlagKeepascii == 0x02,
                "Rust and C casemap flag values must agree");
  if (wide) {
    return (int)(upper ? towupper((wint_t)c) : towlower((wint_t)c));
  }
  return upper ? TOUPPER_LOC(c) : TOLOWER_LOC(c);
}

/// Borrows a line and its byte count for the duration of one search step.
static String illegal_search_line(linenr_T lnum)
{
  const colnr_T len = ml_get_len(lnum);
  assert(len >= 0);
  return (String){ .data = ml_get(lnum), .size = (size_t)len };
}

// Find the next illegal byte sequence.
void utf_find_illegal(void)
{
  const pos_T found = rustvim_find_illegal(curwin->w_cursor, curbuf->b_ml.ml_line_count,
                                          p_enc, curbuf->b_p_fenc, illegal_search_line);
  if (found.lnum == 0) {
    beep_flush();
    return;
  }
  curwin->w_cursor = found;
  curwin->w_set_curswant = true;
}

// If the cursor moves on an trail byte, set the cursor on the lead byte.
// Thus it moves left if necessary.
void mb_adjust_cursor(void)
{
  mark_mb_adjustpos(curbuf, &curwin->w_cursor);
}

/// Checks and adjusts cursor column. Not mode-dependent.
/// @see check_cursor_col
///
/// @param  win_  Places cursor on a valid column for this window.
void mb_check_adjust_col(void *win_)
{
  win_T *win = (win_T *)win_;
  if (win->w_cursor.col == 0) {
    return;
  }

  const colnr_T len = ml_get_buf_len(win->w_buffer, win->w_cursor.lnum);
  const char *line = ml_get_buf(win->w_buffer, win->w_cursor.lnum);
  win->w_cursor = rustvim_adjust_cursor_columns(line, len, win->w_cursor);
}

/// Try to unescape a multibyte character
///
/// Used for the rhs and lhs of the mappings.
///
/// @param[in,out]  pp  String to unescape. Is advanced to just after the bytes
///                     that form a multibyte character.
///
/// @return Unescaped string if it is a multibyte character, NULL if no
///         multibyte character was found. Returns a static buffer, always one
///         and the same.
const char *mb_unescape(const char **const pp)
  FUNC_ATTR_WARN_UNUSED_RESULT FUNC_ATTR_NONNULL_ALL
{
  static char buf[5];
  return rustvim_unescape_multibyte(pp, buf);
}
