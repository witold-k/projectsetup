# projectsetup

Generate a Conan 2 recipe and a Pixi workspace for an existing Meson,
CMake, Autotools, Make or BitBake project. Uses the same Linux/Pixi compiler setup,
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
CIDE `sm: true` (or detected .gitmodules) and Yocto `gitsm://` fetch recursive submodules at the
commits recorded by the pinned superproject, not at their branch heads.
The source and submodule revisions are checked on reuse, and Conan's
source/build/package steps operate on that source. Regenerate the recipe
with `projectsetup . --force` when a module pin changes, and use a clean
build directory for the new source revision. Native
Git recipes and single, SHA256-pinned archive SRC_URI recipes are supported
for standard Yocto cmake/meson/autotools/make classes as well.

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
--bitbake-target NAME), or use recursive conversion below. Native
CMake, Meson, Autotools (simpleconfigure) and Make (simplemake) are
supported. Literal -D options are
supported, including simple source-relative `${S}/path` values, but arbitrary
Python/shell tasks, arbitrary patches, conditional includes,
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

### Recursive BitBake workspace

From a CIDE checkout or the parent of a BitBake recipe tree:

    projectsetup . --recursive --dry-run
    projectsetup . --recursive
    pb

The recursive converter scans the CIDE meta-layer/meta-cide tree (or all
nested .bb files in a generic workspace), reads literal DEPENDS and DEPEND,
CIDE BD.depends including DEPEND_LIST, and native build requirements.
It resolves the complete discovered catalog before generating any file,
so dependencies do not depend on discovery order, old conanfile.py files
or the contents of the local Conan cache. Native source pins, including
recursive Git submodules, are preserved. CIDE Git checkouts with a .gitmodules
file also initialize the pinned gitlinks even when the manifest does not
explicitly request submodules. For dependency aliases outside
the tree, use repeatable --require and --tool-require options.

Each recipe directory receives conanfile.py and pixi.toml. The workspace
root receives conanfile.py, pixi.toml, build-wrapper.toml (local_recipes
in dependency order), and projectsetup-graph.json, which records resolved
references, source pins, build roles, build order, warnings and blockers.
The root Conan graph builds the packages in dependency order using Pixi's
combined toolchain and Conan's cache; it does not call BitBake, Docker,
or the CIDE Justfile. After the aggregate build, individual generated
recipes can be built with pb; sibling dependencies must already be in
the Conan cache because build-wrapper only exports recipes inside the
current project root.

Autotools and Make recipes compile in a separate disposable work copy
and package with DESTDIR. The immutable pin is never patched in place.
A shipped configure script takes precedence over regeneration; missing
scripts are bootstrapped with Autoconf or autoreconf as needed. Literal
configure options, Make assignments, flags and recognized CIDE Git patch
file references are translated. Unportable sysroot/cross-toolchain
arguments are omitted with warnings; arbitrary custom Python tasks are
not evaluated. Test/check targets are run when detected.

CIDE stage recipes are represented as dependency-only packages, not
executed BitBake tasks. Unsupported classes, explicitly disabled recipes,
missing source pins or dependencies, ambiguities and dependency cycles
produce explicit blocked recipes. Strict aggregate builds refuse to
proceed with blockers. When intentionally building only the supported
dependency closure, regenerate using:

    projectsetup . --recursive --allow-partial --force
    pb

This is static metadata translation, not a full implementation of BitBake
or all CIDE custom tasks. A graph-ready recipe may still require adjustments
to upstream build options, patches, package components or installed tools.
One .bb per recipe directory is currently required. A preflight checks all
outputs before writing; --force is needed to overwrite existing files.
The graph is a reviewable report, not a guarantee of upstream build success.

### Split CIDE into a standalone component project

Select only the packages needed for a new native workspace. From the CIDE
checkout root, for example:

```sh
projectsetup . --split ../graphics-sdk \
    --component libpng --component wayland --dry-run

projectsetup . --split ../graphics-sdk \
    --component libpng --component wayland

cd ../graphics-sdk
pb                # build selected components and dependencies using Conan/Pixi
pb                # skip an unchanged successful build
```

`--component` is repeatable and accepts a recipe name or an exact Conan
`name/version`. The same recursive resolver computes the complete transitive
closure of local host and build-tool requirements, deduplicates shared
dependencies, and keeps the original build order and pinned source commits.
Only the selected closure's Pixi tools are merged into the new manifest.
The aggregate Conan recipe directly requires the requested components;
Conan resolves their dependencies, with the local recipe exports in
dependency order. Explicit external aliases (`--require`, `--tool-require`)
work as in recursive generation and are recorded in the split provenance.

The new project includes:

- The selected `.bb` recipes in their original `meta-layer/meta-cide` hierarchy,
  recipe-local files/patches and pkg-config metadata, plus generated per-recipe
  `conanfile.py` and `pixi.toml` files.
- Filtered `modules/*.modules` containing only the selected source pins,
  including auxiliary pinned sources such as Gnulib when required. Full module
  records (including recursive submodule flags) are preserved.
- Top-level `conanfile.py`, `pixi.toml`, `build-wrapper.toml`,
  `projectsetup-graph.json`, `projectsetup-split.json`, a README, and local
  build-state exclusions in `.gitignore`.

The source checkout is not modified, and does not have to remain available
after generation. Source checkouts, Pixi environments, Conan/build-wrapper
caches, unrelated recipes and legacy BitBake/CIDE scripts are not copied.
The new native project fetches the declared pinned source URLs when needed;
external source URLs and user-specified external Conan requirements must
remain accessible. This is **not** an initialized BitBake distribution.
The output can be moved or put in its own Git repository.

The destination must be a new directory outside the original CIDE checkout
with an existing parent directory. A missing, ambiguous or blocked component
(including any transitive dependency) fails before publication, rather than
silently omitting part of the selection. `--force` and `--allow-partial` are
intentionally not supported for `--split`. Preview the closure without
writing anything using `--dry-run`.

The generated project can also be validated independently:

```sh
projectsetup . --validate --jobs 3 --prune-builds
```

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

### Validate the dependency-ready recipes independently

After recursive generation, the aggregate build normally stops at the first
failed Conan dependency. For a larger catalog, validate each dependency-ready
recipe separately through build-wrapper and the generated root Pixi environment:

```sh
projectsetup /path/to/cide --recursive --allow-partial --force
projectsetup /path/to/cide --validate --jobs 3
# After correcting the recipes, resume failed and blocked packages:
projectsetup /path/to/cide --validate --jobs 3 --retry
```

The validator is implemented in Rust as part of projectsetup. It first checks
the shared Pixi/Conan environment using the same Pixi executable as build-wrapper
(`PIXI_BIN`, or `~/.pixi/bin/pixi`). An invalid manifest or unavailable environment
stops immediately with the underlying error and `.projectsetup-validation/logs/preflight.log`,
without marking any packages failed. It then exports the
actual generated recipe for each package into an isolated Conan cache, then
forces a build-wrapper validation of a minimal Conan consumer. Conan builds
and runs configured upstream tests when the required binary is missing. The
validator records whether the package was built from source or reused, and
immediately calls build-wrapper without --force to verify its cache skips
unchanged inputs. A recipe with a failed dependency is marked blocked;
other recipes continue. Per-package logs and resumable state are kept in
`.projectsetup-validation/` in the workspace. Use `--recheck` to validate all
packages again after changing the environment or deleting the Conan cache.
By default, the scheduler prioritizes packages with the most downstream
dependents. Use `--prioritize NAME` to move a dependency chain forward,
`--only NAME` to validate a package and its transitive dependencies, and
`--timeout SECONDS` for unusually long upstream tests. The default cache
is isolated; `--conan-home DIR` reuses a dedicated validation cache.
Use `--recheck --rebuild-packages --jobs 1` for a fresh source build of each
selected package (this removes its binaries from the validation cache),
or `--recheck` to repeat wrapper validation while allowing Conan binary reuse.
For limited storage, `--prune-builds` removes successful packages’ generated
source and build folders when the cache is idle or free space is below 3 GiB,
retaining their binaries. Slow independent builds do not normally stall the scheduler.
A failed or blocked
package, or a repeated invocation that does not skip, makes the validator
exit nonzero. A build with no configured CTest suite is explicitly reported
in its log and does not imply that optional or disabled tests were exercised.

Native CIDE conversion recognizes literal `S = "${SOURCE_DIR}/subdir"` and
simple recipe-local `fileutils.copy_file` overlays. Overlays and configure
bootstrap run on a disposable working copy, not the pinned Git checkout.
Conan cache exports can reuse an available CIDE module through the root Pixi
workspace (or an explicitly supplied `PROJECTSETUP_CIDE_ROOT`); the exact
declared Git revision is still checked. Arbitrary BitBake/Python tasks are
not evaluated. Some upstream tests require OS facilities, remote sources, or
additional recipe-specific porting, so dependency-ready does not mean that
every package is guaranteed to build on every host.
