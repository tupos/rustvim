if(ZIG_INSTALL_DIR)
  set(zig_dir "${ZIG_INSTALL_DIR}")
else()
  set(zig_dir "${CMAKE_BINARY_DIR}/zig")
endif()
set(ZIG_EXECUTABLE "${zig_dir}/zig")
if(CMAKE_HOST_WIN32)
  string(APPEND ZIG_EXECUTABLE ".exe")
endif()

if(USE_EXISTING_SRC_DIR OR ZIG_INSTALL_DIR)
  if(NOT EXISTS "${ZIG_EXECUTABLE}")
    message(FATAL_ERROR "Missing bundled Zig compiler at ${ZIG_EXECUTABLE}. "
      "Configure the host dependencies to fetch it.")
  endif()
  return()
endif()

# Zig runs on the build host even when building a target such as WebAssembly.
string(TOLOWER "${CMAKE_HOST_SYSTEM_PROCESSOR}" zig_arch)
if(zig_arch STREQUAL "amd64")
  set(zig_arch x86_64)
elseif(zig_arch STREQUAL "arm64")
  set(zig_arch aarch64)
endif()

string(TOLOWER "${CMAKE_HOST_SYSTEM_NAME}" zig_system)
if(zig_system STREQUAL "darwin")
  set(zig_system macos)
endif()

string(TOUPPER "ZIG_${zig_arch}_${zig_system}" zig_archive)
set(zig_url "${${zig_archive}_URL}")
if(NOT zig_url)
  message(FATAL_ERROR "No bundled Zig archive for ${zig_arch}-${zig_system}. "
    "Set USE_BUNDLED_GHOSTTY=OFF to use an installed libghostty-vt.")
endif()

set(zig_hash)
if(NOT DEPS_IGNORE_SHA)
  set(zig_hash URL_HASH "SHA256=${${zig_archive}_SHA256}")
endif()

include(FetchContent)
FetchContent_Declare(zig
  URL "${zig_url}"
  ${zig_hash}
  DOWNLOAD_DIR "${CMAKE_BINARY_DIR}"
  SOURCE_DIR "${zig_dir}")
FetchContent_MakeAvailable(zig)
