# Build only Ghostty's static archive. Emscripten links it into Rustvim.
set(patch_file "${CMAKE_CURRENT_LIST_DIR}/ghostty-wasm/emscripten-page-allocator.patch")
set(patch_script "${CMAKE_CURRENT_LIST_DIR}/ghostty-wasm/ApplyPatch.cmake")
ExternalProject_Add(ghostty
  DEPENDS ghostty_packages
  DOWNLOAD_DIR ${DEPS_DOWNLOAD_DIR}/ghostty
  PATCH_COMMAND ${CMAKE_COMMAND} "-DSOURCE_DIR=<SOURCE_DIR>" "-DPATCH_FILE=${patch_file}"
    -P "${patch_script}"
  CONFIGURE_COMMAND ""
  BUILD_COMMAND ${CMAKE_COMMAND} -E env "ZIG_GLOBAL_CACHE_DIR=<BINARY_DIR>/zig-cache"
    "${ZIG_EXECUTABLE}" build -Dtarget=wasm32-emscripten -Doptimize=ReleaseFast
      -Dcpu=baseline+atomics+bulk_memory+mutable_globals+simd128
      --system "${GHOSTTY_PACKAGES_DIR}"
  INSTALL_COMMAND ${CMAKE_COMMAND} -E make_directory "${DEPS_LIB_DIR}"
  COMMAND ${CMAKE_COMMAND} -E copy <BINARY_DIR>/zig-out/lib/libghostty-vt-static.a
    "${DEPS_LIB_DIR}/libghostty-vt.a"
  COMMAND ${CMAKE_COMMAND} -E copy_directory <SOURCE_DIR>/include/ghostty
    "${DEPS_INSTALL_DIR}/include/ghostty"
  ${EXTERNALPROJECT_OPTIONS})

ExternalProject_Add_StepDependencies(ghostty patch "${patch_file}" "${patch_script}")
ExternalProject_Get_Property(ghostty binary_dir)
configure_file("${CMAKE_CURRENT_LIST_DIR}/ghostty-wasm/build.zig" "${binary_dir}/build.zig" COPYONLY)
configure_file("${CMAKE_CURRENT_LIST_DIR}/ghostty-wasm/build.zig.zon" "${binary_dir}/build.zig.zon" COPYONLY)
ExternalProject_Add_StepDependencies(ghostty build
  "${binary_dir}/build.zig"
  "${binary_dir}/build.zig.zon")
