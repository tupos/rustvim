#include "nvim/mbyte.h"
#include "mbyte_test.h"

/// Exposes the inline bounded decoder to the Lua unit tests.
CharInfo ut_utf_ptr2_char_info_len(const char *input, int size)
{
  return utf_ptr2CharInfo_len(input, size);
}
