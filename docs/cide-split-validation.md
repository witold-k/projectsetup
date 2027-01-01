# Standalone CIDE split validation

Tested the native split feature against CIDE `1b05a0f5acf0ae1d7c60ed351a2c5cfb0988f490` and build-wrapper `112450d2dee0134a6e0cbf820e33f557a74b3131` on 2027-01-01. The generator and validator changes are Rust-only; generated `conanfile.py` files implement Conan's recipe API. No BitBake, CIDE Justfile, Docker or standalone Python scripts were used.

## Selected graphics project

```sh
projectsetup /path/to/cide --split /path/to/graphics \
    --component libpng --component wayland
cd /path/to/graphics
projectsetup . --validate --recheck --jobs 3 --prune-builds
```

The full CIDE catalog contained 146 recipes. Precisely seven were selected, all dependency-ready; no unrelated recipes, module records or Pixi tools were included. The graph and build-wrapper local recipe list preserve this topological order:

| Package | Direct local dependencies | Result | Ordinary repeat |
|---|---|---|---|
| `libexpat/2.6.4` | — | Passed | Skipped |
| `libffi/3.4.6` | — | Passed | Skipped |
| `liblzma/5.6.3` | — | Passed | Skipped |
| `zlib/1.3.1` | — | 18/18 tests passed | Skipped |
| `libxml2/2.16` | liblzma, zlib | Passed (no CTest tests registered) | Skipped |
| `libpng/1.6.45` | zlib | 37/37 tests passed | Skipped |
| `wayland/0.1.0` | libexpat, libffi, libxml2 | Compiled; 17 tests passed, 9 failed | Not run after failure |

All seven packages underwent native source builds in a fresh Conan home using the independently generated top-level Pixi manifest. The six successful packages all reported `Nothing to do.` on the second build-wrapper call. The Wayland failures reproduce the socket/assertion failures in the earlier full CIDE test environment. They were not disabled or counted as passed. The root aggregate invocation exported exactly these seven recipes, reused the successful dependencies, and stopped when Wayland's upstream suite again failed 9 tests. This is not a successful aggregate graphics build.

The relocated split used a location outside the scratch workspace's inert enclosing `.git` directory; build-wrapper's cache otherwise correctly refuses to identify an invalid enclosing Git revision. No Git repository or initial commit is required for a split in an ordinary non-repository directory. `PROJECTSETUP_CIDE_ROOT` was unset; the generated project used its own metadata and upstream pinned sources, not the parent CIDE checkout. The first attempt with parallel jobs and a new Conan home also exposed a default-profile detection race. The Rust validator now detects the missing profile once in preflight before starting workers, without replacing an existing profile. The clean relocated run confirmed this fix.

## Smaller aggregate and repeated builds

A second split was generated from the already-split graphics project:

```sh
projectsetup /path/to/graphics --split /path/to/png-only --component libpng
cd /path/to/png-only
build-wrapper
build-wrapper
```

Using another fresh Conan home and its own generated Pixi manifest, the root aggregate built precisely zlib and libpng from source (18 and 37 CTest tests passed respectively) and succeeded. An ordinary second top-level invocation reported `Nothing to do.`. The first call took about 130 seconds, including environment initialization and tests; the second took about 2 seconds.

## Regression checks

`cargo test --offline --all-targets`: 6 unit and 61 integration tests passed. `cargo fmt --all -- --check`, `cargo clippy --offline --all-targets -- -D warnings`, and `cargo build --offline` passed. New tests cover transitive host/tool closure, shared dependency deduplication, filtered manifests and recursive submodule pins, auxiliary Gnulib pins, re-splitting after relocating the original checkout, refusal of missing/blocked/ambiguous targets, external dependency overrides, destination safety, exclusion of stale output/cache files and serial default-profile initialization.
