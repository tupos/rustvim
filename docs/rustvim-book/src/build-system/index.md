# Build system

Rustvim's build combines C and Rust code with generated source files and
runtime files. Three tools have different responsibilities:

| Tool | Responsibility |
| --- | --- |
| Make | Provides commands such as `make`, `make rust-toolchains`, and `make wasmtest`. |
| CMake | Configures dependencies, generators, C compilation, Cargo invocations, and the final link. |
| Cargo | Compiles the Rust workspace and produces the Rust static library used by CMake. |

For a native build, run these commands from the repository root:

```sh
make rust-toolchains
make -j"$(nproc)"
```

The default build uses `.deps` for bundled third-party dependencies and
`build` for generated files and editor binaries. The native executable is
`build/bin/nvim`. CMake records its configuration in `build/CMakeCache.txt`.

The stable compiler is selected by `rust-toolchain.toml`. The Makefile
selects one nightly toolchain for formatting and the WASM build.
`make rust-toolchains` installs both.

## Bundled terminal library

Rustvim uses libghostty-vt to interpret escape sequences and track the
contents and cursor of a terminal buffer.

When CMake configures `.deps`, `GetZig.cmake` downloads a Zig compiler
for the build host and extracts it to `.deps/zig`. This applies to the
bundled build on FreeBSD and OpenBSD as well. `cmake.deps/deps.txt` pins
the archives and checksums for Zig, Ghostty, and Ghostty's source
packages.

During the dependency build, `BuildGhostty.cmake` gives Ghostty the
bundled compiler and its extracted source packages. Zig resolves those
packages locally through `--system`. An offline build with
`USE_EXISTING_SRC_DIR=ON` reuses the compiler and the extracted sources.

Ghostty installs its library and headers under `.deps/usr`. The editor's
CMake configuration records the selected library in `GHOSTTY_LIBRARY`.
Cargo reads the same entry when linking Rust tests. Set
`USE_BUNDLED_GHOSTTY=OFF` when configuring the dependencies to use an
installed libghostty-vt.

A cross build also needs programs that run on the build machine. Lua and a
native editor execute generators; the resulting editor is compiled for the
target platform. The [WASM build](wasm.md) explains this separation and the
browser runtime that uses the generated module.
