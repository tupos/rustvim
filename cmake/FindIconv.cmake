find_path2(ICONV_INCLUDE_DIR NAMES iconv.h)
find_library2(ICONV_LIBRARY NAMES iconv libiconv)
find_package_handle_standard_args(Iconv DEFAULT_MSG
  ICONV_INCLUDE_DIR)
mark_as_advanced(ICONV_INCLUDE_DIR ICONV_LIBRARY)

include(CheckCSourceCompiles)
include(CMakePushCheckState)
cmake_push_check_state(RESET)
set(CMAKE_REQUIRED_INCLUDES "${ICONV_INCLUDE_DIR}")
# Use the same symbol name as the header selected for this build.
check_c_source_compiles([=[
  #include <iconv.h>
  #define NVIM_ICONV_SYMBOL_libiconv 1
  #define NVIM_ICONV_SYMBOL_(name) NVIM_ICONV_SYMBOL_##name
  #define NVIM_ICONV_SYMBOL(name) NVIM_ICONV_SYMBOL_(name)
  #if !NVIM_ICONV_SYMBOL(iconv)
  #error The header uses the unprefixed symbol
  #endif
  int main(void) { return 0; }
]=] ICONV_USES_LIBICONV)
cmake_pop_check_state()

add_library(iconv INTERFACE)
target_include_directories(iconv SYSTEM BEFORE INTERFACE ${ICONV_INCLUDE_DIR})
if(ICONV_LIBRARY)
  target_link_libraries(iconv INTERFACE ${ICONV_LIBRARY})
endif()
