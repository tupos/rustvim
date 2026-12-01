#pragma once

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#include "nvim/cmdexpand_defs.h"  // IWYU pragma: keep
#include "nvim/eval/typval_defs.h"
#include "nvim/macros_defs.h"
#include "nvim/pos_defs.h"  // IWYU pragma: keep
#include "nvim/types_defs.h"

/// Prototype of C function that implements Vimscript function
typedef void (*VimLFunc)(typval_T *args, typval_T *rvar, EvalFuncData data);

/// Special flags for base_arg @see EvalFuncDef
enum {
  BASE_NONE = 0,          ///< Not a method (no base argument).
  BASE_LAST = UINT8_MAX,  ///< Use the last argument as the method base.
};

/// Structure holding Vimscript function definition
typedef struct {
  char *name;         ///< Name of the function.
  uint8_t min_argc;   ///< Minimal number of arguments.
  uint8_t max_argc;   ///< Maximal number of arguments.
  uint8_t base_arg;   ///< Method base arg # (1-indexed), BASE_NONE or BASE_LAST.
  bool fast;          ///< Can be run in |api-fast| events
  VimLFunc func;      ///< Function implementation.
  EvalFuncData data;  ///< Userdata for function implementation.
} EvalFuncDef;

/// Returns the class of the first character in a string.
EXTERN_EXPORT(void, f_charclass)(typval_T *argvars, typval_T *rettv, EvalFuncData data);
/// Returns the active cell width overrides.
EXTERN_EXPORT(void, f_getcellwidths)(typval_T *argvars, typval_T *rettv, EvalFuncData data);
/// Converts a Vimscript string between encodings.
EXTERN_EXPORT(void, f_iconv)(typval_T *argvars, typval_T *rettv, EvalFuncData data);
/// Installs the supplied cell width overrides.
EXTERN_EXPORT(void, f_setcellwidths)(typval_T *argvars, typval_T *rettv, EvalFuncData data);

/// Borrowed list and item count for the setcellwidths() argument.
typedef struct {
  const list_T *list;  ///< NULL if argument validation failed.
  int length;  ///< Number of items in the list.
} CellWidthList;

/// One setcellwidths() list item and its leading run of numbers.
typedef struct {
  const listitem_T *item;  ///< Current item, used to advance the list iterator.
  varnumber_T numbers[4];  ///< At most three fields plus one extra number.
  size_t count;  ///< Number of fields read.
  bool is_list;  ///< The item is a non-null Vimscript list.
} CellWidthRow;

/// Reports the first overlapping range found when preparing a replacement.
DLLEXPORT void cellwidths_report_overlap(varnumber_T start);

#include "eval/funcs.h.generated.h"
