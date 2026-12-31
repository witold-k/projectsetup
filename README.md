# projectsetup

Generate a Conan 2 recipe and a Pixi workspace for an existing Meson,
CMake or BitBake project. Uses the same Linux/Pixi compiler setup,
Conan-driven native build and generator layout as libdir. No source
build or dependency installation is performed during generation.

## Install

    cargo install --path .

## Usage

    projectsetup /path/to/project --dry-run
    projectsetup /path/to/project
    projectsetup . --system cmake --require OpenSSL=openssl/3.2.1

The current directory is used if no project is specified. If both native
build systems exist, the existing Conan toolchain selects the backend
when unambiguous; otherwise choose one explicitly. Existing output files
are protected unless --force is supplied; --dry-run does not write
project files. Review generated recipes before use, particularly custom
options, exported source files, dependency components and library names.

### Native Meson and CMake

The generator reads literal project name, version and dependency calls,
including straightforward pre-project CMake version variables, literal
Meson subdir and CMake add_subdirectory/include paths.
It extracts explicit installed library names where possible, and
recovers literal public definitions from installed pkg-config metadata.
A uniquely name-matched BitBake recipe is automatically read for
additional metadata. Dynamic expressions, build conditions, and external
CMake modules are not executed. Use --name, --version, --library and
--export to override or supplement inferred metadata. An absent project
version defaults to 0.1.0 with a warning. A CMake project name that
differs from the checkout directory is reported, not silently replaced.
CMake library declarations and install(TARGETS ...) may be in different
files. If both shared and -static variants are installed, choose --library
for the intended consumer library. Conan packaging uses the project's
existing install rules.

The generated conanfile.py uses MesonToolchain/PkgConfigDeps or
CMakeToolchain/CMakeDeps/PkgConfigDeps, VirtualBuildEnv, native build and
tests, and the project's install rules. In Pixi it validates the
native compiler/profile combination. Generated CMake recipes also select
a version-matched GCC coverage tool (including target-prefixed Pixi gcov)
when available and repair a stale CMake GCOV_EXECUTABLE cache entry.
Platforms default to linux-64,
matching libdir. Run the wrapper (installed separately) via:

    pixi run build
    pixi run install

Alternatively:

    pixi run conan profile detect
    pixi run conan build . --output-folder=build --build=missing

The wrapper detects a missing default profile automatically. Do not
overwrite an existing incompatible Conan profile without reviewing it.

### Dependencies and local Conan recipes

Build-system identifiers do not uniquely identify Conan packages or
versions. Discovered dependencies are printed and unresolved mappings
are listed as comments in the generated recipe; no versions are guessed.

Automatic resolution uses the following evidence in priority order:

- Explicit --require / --tool-require overrides.
- Literal unconditional requirements from an existing conanfile.py or
  conanfile.txt. Existing literal package_info component requirements,
  defines, system libraries and pkg-config names are also recovered.
- Matching local recipe name/version (also literal pkg_config_name and
  cmake_file_name aliases).
  The conventional conan-recipes/, recipes/, conan/recipes/ trees and
  existing build-wrapper.toml recipe directories are discovered automatically.
- A matching adjacent project supplies version evidence but is not
  automatically exported outside the project root.
- A unique version in the local Conan cache, if the conan executable is on
  PATH. Matching exported CMake recipe metadata can also be inspected from
  the cache. The query never contacts a remote. Ambiguous choices are
  reported instead of guessed.

For CMake, a legacy find_package(Alloc) can resolve to liballoc when the
literal recipe declares a matching alloc component. The generator adapts
CMakeDeps config file names and verified component/library target aliases,
without editing CMakeLists.txt. A lib prefix alone is not sufficient
evidence; dynamic Python metadata and ambiguous target names require
manual review. Adjacent dependencies must still be built/exported separately.

Supply exact references or Conan version ranges when needed:

    projectsetup . --require 'zlib/[>=1.2 <2]' --require OpenSSL=openssl/3.2.1
    projectsetup . --tool-require cmake-native=cmake/3.30.0

A local recipe directory must be under the project and contain a
conanfile.py. Only needed local recipes are automatically added,
including literal transitive references in dependency order. Use repeated
--local-recipe flags to supply additional directories in the intended
export order. The generator creates build-wrapper.toml only when needed,
with the wrapper's actual [conan].local_recipes schema.

    projectsetup . --local-recipe conan-recipes/liballoc

Literal conanfile.txt requirements are migrated; custom generators,
options and arbitrary Python are not.

### BitBake / Yocto

Use an individual recipe, an initialized build directory, or select
explicit metadata within a project. The parser is the tree-sitter-bitbake
Rust grammar, not a BitBake interpreter.

    projectsetup . --system bitbake --recipe recipes/widget_1.2.bb
    projectsetup . --system bitbake --bitbake-target widget --bitbake-build-dir build

Recognizes literal DEPENDS (also DEPEND), simple assignment and
addition operators, unconditional :append/:prepend/:remove,
PN/PV/LICENSE, simple unconditional local variable expansion and
CIDE's BD.depends(d, "...") / BBDepend.depends(d, "...") Python calls.
Versioned recipe filenames supply fallback PN/PV. Conditional overrides,
complex variable expansions, includes, inherited classes and arbitrary
Python are not evaluated. RDEPENDS is runtime metadata and is not
treated as a build dependency.

For `inherit cmake` / `meson` and CIDE's `simplecmake` / `simplemeson`,
`projectsetup` translates the literal recipe metadata to a native Conan 2
package recipe and Pixi environment. It does **not** execute BitBake, the
CIDE Justfile, rundocker, or CIDE's cross-compilation setup. Build with the
host Pixi compiler and Conan dependencies, just like a native project:

    cd cide/meta-layer/meta-cide/recipes-compress/zlib
    projectsetup .
    pb
    pb --install

CIDE's `MODULE = "compress/zlib"` selects the exact Git URL and commit in
`modules/compress.modules`. A matching clean local checkout supplies native
project version, CMake/Meson requirements, and a local Git source mirror.
A clean pinned source from a previous native build is also inspected.
If neither exists, the generator uses declared recipe/pkg-config metadata
and Conan fetches the pinned commit during the build. Both CIDE `.pc` and
`.pc.json` files can supply pkg-config names and package-relative include
directories. If the pkg-config version is stale, inspect a pinned checkout
or use `--version`. The source is
acquired into the build directory (never modifying the original module).
CIDE `sm: true` and Yocto `gitsm://` fetch recursive submodules at the
commits recorded by the pinned superproject, not at their branch heads.
The source and submodule revisions are checked on reuse, and Conan's
source/build/package steps operate on that source. Regenerate the recipe
with `projectsetup . --force` when a module pin changes, and use a clean
build directory for the new source revision. Native
Git recipes and single, SHA256-pinned archive SRC_URI recipes are supported
for standard Yocto cmake/meson classes as well.

Literal `DEPENDS` / `DEPEND` and CIDE BD.depends calls feed the existing
Conan dependency resolver. CMake, Meson, Ninja and pkg-config build tools
are supplied by Pixi where applicable. Existing generated Conan recipes
from other CIDE recipe directories can provide the dependency reference;
build/export them separately or supply `--require` for packages whose
Conan reference is not known. Native Linux recipe tests run with the Conan
host dependency library paths, including transitive dependencies. The
generator does not invent versions or
claim that CIDE's package names necessarily exist in a Conan remote.

For CIDE, select one recipe (directory, .bb file, --recipe FILE, or
--bitbake-target NAME); root/world builds and other CIDE build classes
(e.g. simpleconfigure) are not translated yet. Literal -D options are
supported, including simple source-relative `${S}/path` values, but arbitrary
Python/shell tasks, patches, conditional includes,
cross-toolchain rules, and custom source layouts are not executed or
reproduced. Review the warnings and generated package recipe. Multiple
pkg-config components and their public include directories may require
additional Conan component metadata. For a prepared native source tree,
combine --recipe with Meson/CMake:

    projectsetup /path/to/source --system meson \
      --recipe /path/to/widget_1.2.bb --require zlib/1.3.1

For ordinary BitBake recipes without a supported native class, the legacy
BitBake delegation remains available with an initialized build directory.
This mode owns its own dependencies and does not create a Conan package.
CIDE recipes never use that fallback.

## Build and tests

    just
    just release
    just install

The default Justfile runs formatting verification, build, Clippy and tests.
The Tree-sitter runtime uses 0.27.3 with the BitBake grammar pinned to an
upstream revision using the compatible LanguageFn API.

Tests cover libdir-style Meson, CMake, Yocto DEPENDS, CIDE dependency
calls, native BitBake source conversion and legacy Yocto delegation, static local variables, dry runs, automatic
local/sibling/cache resolution, existing metadata and overwrite protection.
The coverage-tool regression executes generated Python with simulated
GCC tools and requires python3 on Unix. CI additionally checks generated
Python and TOML syntax.

### Reference-project verification

The generated Meson recipe was exercised on a copy of the real libdir
source with its original Conan/Pixi files removed. The adjacent liballoc
checkout supplied the dependency version without command-line hints;
conan create built and packaged libdir, ran both Meson tests and passed
the installed consumer test. A separate generated CMake library also
passed its CTest and packaging steps. A synthetic legacy CMake consumer
using find_package(Alloc) and both namespaced and bare alloc-static
link targets was built, tested, and packaged using the real liballoc
Conan package (adjacent recipe and cache-only scenarios).

The actual CIDE zlib.bb and its pinned Git source were converted to a
native Conan/CMake package, built with all 18 upstream CTests passing,
and packaged with Conan. A synthetic CIDE Meson recipe using the real
libdir source was built, tested, and packaged with liballoc. The actual
CIDE glib.bb dependency metadata is also recognized; its custom patches,
non-CMake/Meson dependencies, and complete consumer components need review.
