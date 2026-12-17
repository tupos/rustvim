# Extract the upstream Zig packages so Ghostty can build without network access.
get_externalproject_options(ghostty_packages ${DEPS_IGNORE_SHA})
ExternalProject_Add(ghostty_packages
  DOWNLOAD_DIR ${DEPS_DOWNLOAD_DIR}/ghostty
  CONFIGURE_COMMAND ""
  BUILD_COMMAND ""
  INSTALL_COMMAND ""
  ${EXTERNALPROJECT_OPTIONS})
ExternalProject_Get_Property(ghostty_packages source_dir)
set(GHOSTTY_PACKAGES_DIR "${source_dir}")

get_externalproject_options(ghostty ${DEPS_IGNORE_SHA})
if(EMSCRIPTEN)
  include(BuildGhosttyWasm)
  return()
endif()

set(GHOSTTY_CMAKE_ARGS ${DEPS_CMAKE_ARGS} "-DZIG_EXECUTABLE:FILEPATH=${ZIG_EXECUTABLE}")

# Ghostty's Debug mode makes terminal tests slow enough for check_term_rep() in
# test/functional/terminal/buffer_spec.lua to hit a 30-second timeout on some CI
# runners, so we always build in release mode.
list(APPEND GHOSTTY_CMAKE_ARGS -D CMAKE_BUILD_TYPE=RelWithDebInfo)

# Zig targets the build machine's CPU by default, so the library may crash with SIGILL on other
# machines, e.g. CI runners restoring a cached .deps.
set(GHOSTTY_ZIG_BUILD_FLAGS -Dcpu=baseline --system "${GHOSTTY_PACKAGES_DIR}")
if(APPLE)
  list(APPEND GHOSTTY_ZIG_BUILD_FLAGS -Demit-xcframework=false)
endif()

cmake_host_system_information(RESULT GHOSTTY_HOST_MEMORY QUERY TOTAL_PHYSICAL_MEMORY)  # MiB
if(GHOSTTY_HOST_MEMORY LESS 4096 AND WIN32)
  # TODO: drop this WIN32 branch after libghostty is fixed: https://github.com/ghostty-org/ghostty/discussions/15614
  list(APPEND GHOSTTY_ZIG_BUILD_FLAGS -j1)
elseif(GHOSTTY_HOST_MEMORY LESS 4096)
  # Zig parallelizes shared + static builds. To avoid OOM on a low-memory system,
  # skip debug info and serialize the builds. Peak RSS: 1.3 GB => 0.8 GB.
  list(APPEND GHOSTTY_ZIG_BUILD_FLAGS -j1 -Dstrip=true)
endif()

string(REPLACE ";" "|" GHOSTTY_ZIG_BUILD_FLAGS "${GHOSTTY_ZIG_BUILD_FLAGS}")
list(APPEND GHOSTTY_CMAKE_ARGS -DGHOSTTY_ZIG_BUILD_FLAGS=${GHOSTTY_ZIG_BUILD_FLAGS})

ExternalProject_Add(ghostty
  DEPENDS ghostty_packages
  DOWNLOAD_DIR ${DEPS_DOWNLOAD_DIR}/ghostty
  BUILD_COMMAND ${CMAKE_COMMAND} -E env "ZIG_GLOBAL_CACHE_DIR=<BINARY_DIR>/zig-cache"
    ${CMAKE_COMMAND} --build <BINARY_DIR> --config $<CONFIG>
  LIST_SEPARATOR |
  CMAKE_ARGS ${GHOSTTY_CMAKE_ARGS}
  ${EXTERNALPROJECT_OPTIONS})
