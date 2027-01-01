# Native CIDE validation — continuation

CIDE checkout: `1b05a0f5acf0ae1d7c60ed351a2c5cfb0988f490`.
build-wrapper: `112450d2dee0134a6e0cbf820e33f557a74b3131`.
Environment: native Linux x86_64, Pixi, GCC 16.2.0, Conan 2.

This continuation of [the original checkpoint](cide-validation.md) prioritizes foundational dependencies and evaluates real Conan packages via build-wrapper. The inventory is still 146 recipes, of which 113 are dependency-ready and 33 are excluded by the partial dependency graph. A dependency-ready recipe can still be blocked at build time by an unsuccessful prerequisite. This is a cumulative checkpoint across generator revisions and selective retries, **not** a clean all-green build of the final revision. No BitBake, Docker or CIDE Justfile is invoked. Declared Git commits and submodule pins are checked; a moved upstream endpoint is only used to fetch the same exact commit.

## Result

| Status | Original | Continuation |
|---|---:|---:|
| Successful build and package | 54 | 86 |
| Failed or incomplete strict attempt | 21 | 10 |
| Blocked by an unsuccessful dependency | 38 | 17 |
| Verified ordinary repeat skip | 54/54 | 86/86 |

This continuation recorded successful build-wrapper validation and repeat skips for 85 distinct recipes; 75 had a successful validation that logged a Conan source build. One earlier result is retained in the cumulative count. The last large strict selection completed with 80/87 successes; targeted retries and earlier successful checkpoints contribute to the cumulative result.

## Implementation and reproduction

The validator, dependency scheduling, retry state, input fingerprinting, process supervision, cache checks and source generation are implemented in Rust. No standalone Python script is required or tracked; `conanfile.py` is generated solely for Conan's recipe API. The scheduler calls build-wrapper on an isolated Conan consumer, first forcing a wrapper build, then making an ordinary second call and checking the explicit `Nothing to do` message. It does not consider a build successful if the second call builds again. Successfully built packages may be reused across runs unless `--rebuild-packages` is requested.

From the CIDE checkout using the updated `projectsetup` and merged `build-wrapper`:

```sh
projectsetup . --recursive --allow-partial --force
projectsetup . --validate --recheck --jobs 3 --prune-builds --timeout 7200
```

To focus on the remaining prerequisites, preserving successful results:

```sh
projectsetup . --validate --retry --prioritize glib --prioritize wayland --jobs 3 --prune-builds
```

For a completely fresh source-build validation rather than reuse of Conan binaries:

```sh
projectsetup . --validate --recheck --rebuild-packages --jobs 1 --prune-builds
```

The Rust validator writes per-recipe logs and persisted results under `.projectsetup-validation`. Pruning preserves binary packages and removes disposable build/source caches. All 54 generator integration tests and 6 Rust validator unit tests pass; formatting, Clippy (`-D warnings`) and offline Cargo build pass.

## Central dependencies and important corrections

- OpenSSL: exact pinned revision including recursive submodules; 407 test files, 3,706 tests passed, repeat skipped. Later component metadata (proper `OpenSSL::SSL`, `OpenSSL::Crypto`, lib64 and native package version) was corrected; the fresh source rebuild with that final metadata was interrupted for disk safety, so Curl still needs a strict end-to-end retry.
- Libunistring: 637 passed, 37 upstream skips, no failures or errors after fixing the native library search path. GMP builds the C++ library and exposes both archives; MPFR and Nettle pass. The latter's optional PDF manual is not built (would require TeX), while its check suite runs.
- ICU completed its source build and configured test suite. Opus's exact Git revision and SHA-256 model archive were obtained; 15 tests pass. Pixman's exact commit was retrieved from the moved upstream endpoint; 35 tests pass. Fontconfig: 29 pass, one upstream skip. TIFF: 157/157 tests pass; JSON-C: 29/29. Corrected CMake and pkg-config identities, run paths, component dependencies, and installed versions are used rather than guessing package names.
- Additional actual build-wrapper successes include Lua and related packages, sc-im, GloVe, word2vec, WebP, Leptonica, FreeType, libubox, libubus, OpenCL ICD Loader, librtlsdr, libultrahdr, Clipper2, gengen, Abook, libtommath, libtomcrypt, BLIS, ALSA and Xpdf. LAPACK completed all 10,782 build steps and packaged successfully; no CTest tests were registered in that configuration. These builds do not imply any unregistered upstream tests ran.
- Tig's declared compiler flags and Iconv linkage, Xpdf's literal CIDE compatibility patch, and Abook's pre-C23 C language mode are handled natively. Xpdf's patch is applied only to a disposable copy and must match exactly once. No BitBake code is executed.

## Remaining strict-validation blockers

- GLib's original pkg-config and libffi linkage errors are fixed; the improved native run recorded 364 passed, 8 failures, 7 skips and 31 timeouts. Remaining errors include socket/ptrace and D-Bus restrictions in this environment. No failing tests were disabled. This remains a failed strict prerequisite.
- A **separate diagnostic cache only** using the compiled pinned GLib library without claiming its tests passed enabled actual source builds and successful repeat checks of libidn2, libtasn1, libpsl and libsixel. These four are **not** counted as strict successes. p11-kit did not pass its full suite; Curl's missing OpenSSL component was corrected but the latest strict chain was not completed.
- Wayland's assertion-enabled build compiles, but its socket-related tests fail (17 passed, 9 failed). libuv and kakoune also encounter socket-related test failures. e2fsprogs had 390 passing tests and one failed chown-related test. These need a less restricted test environment; failures have not been treated as passes.
- Cairo compiled from the exact moved-source commit and passed three lint tests; the long image test run was interrupted to preserve disk space. Libevent's regression suite reported a failure before interruption. FLAC retains its earlier complete successful validation; a later forced source retry was interrupted. Thus neither Cairo nor libevent is counted as a strict success, and FLAC needs a clean final-revision retry.
- Slang's declared Git endpoint is inaccessible here. SD35 and llama.cpp have explicitly configured CUDA builds, but no CUDA compiler is available in this environment. No CPU-only configuration or another source commit was substituted.
- Some declared recipe versions differ from the actual pinned source version. Package metadata uses the installed version where required by downstream configure checks, while the declared Conan graph reference remains stable; these cases need review against the pinned source.

## Cumulative recipe-by-recipe status

A successful row means a strict successful build/package and an observed ordinary repeated wrapper skip at a recorded checkpoint, not an assertion that all upstream tests exist or the exact final generated recipe has been rebuilt from a clean cache. Failed/incomplete rows may have compiled libraries but not completed their tests.

| Conan reference | Status | Repeat skipped |
|---|---|---|
| `abook/0.1.0` | Passed | Yes |
| `alsa-lib/1.2.14` | Passed | Yes |
| `blis/0.1.0` | Passed | Yes |
| `brotli/1.1.0` | Passed | Yes |
| `bzip2/1.1.0` | Passed | Yes |
| `cairo/0.1.0` | Failed / incomplete | — |
| `clipper2/1.4.0` | Passed | Yes |
| `cmph/2.0.2` | Passed | Yes |
| `curl/8.12.0-dev` | Dependency blocked | — |
| `e2fsprogs/0.1.0` | Failed / incomplete | — |
| `flac/1.4.3` | Passed | Yes |
| `fontconfig/2.17.1` | Passed | Yes |
| `freetype/26.4.20` | Passed | Yes |
| `fribidi/1.0.16` | Passed | Yes |
| `fzy/0.1.0` | Passed | Yes |
| `gengen/0.1.0` | Passed | Yes |
| `glfw/3.5.0` | Dependency blocked | — |
| `glib/2.90.2` | Failed / incomplete | — |
| `glove/0.1.0` | Passed | Yes |
| `gmp/6.2.1` | Passed | Yes |
| `googletest/1.15.2` | Passed | Yes |
| `harfbuzz/12.3.0` | Dependency blocked | — |
| `http-parser/0.1.0` | Passed | Yes |
| `icu/79.0.1` | Passed | Yes |
| `jsonc/0.18.99` | Passed | Yes |
| `kakoune/0.1.0` | Failed / incomplete | — |
| `lapack/0.1.0` | Passed | Yes |
| `leptonica/1.88.0` | Passed | Yes |
| `libao/0.1.0` | Passed | Yes |
| `libcpptest/2.0.0` | Passed | Yes |
| `libdb/0.1.0` | Passed | Yes |
| `libev4/1.0.0` | Passed | Yes |
| `libevent/2.2.1` | Failed / incomplete | — |
| `libexpat/2.6.4` | Passed | Yes |
| `libffi/3.4.6` | Passed | Yes |
| `libglvnd/1.7.0` | Passed | Yes |
| `libharu/1.6.45` | Passed | Yes |
| `libidn2/2.3.7.3-61ee-dirty` | Dependency blocked | — |
| `libjpeg/3.0.3` | Passed | Yes |
| `liblzma/5.6.3` | Passed | Yes |
| `libmetal/0.1.0` | Passed | Yes |
| `libncurses/0.1.0` | Passed | Yes |
| `libnettle/3.10.1` | Passed | Yes |
| `libopus/1.4-9-gc8549975` | Passed | Yes |
| `libpdfio/1.6.0` | Passed | Yes |
| `libpng/1.6.45` | Passed | Yes |
| `libpsl/0.21.5` | Dependency blocked | — |
| `libreadline/8.2` | Passed | Yes |
| `librtlsdr/2.0.1` | Passed | Yes |
| `libsixel/1.8.6` | Dependency blocked | — |
| `libspeex/1.2.1` | Passed | Yes |
| `libtasn1/4.19.0.65-0d539-dirty` | Dependency blocked | — |
| `libtermkey/0.1.0` | Passed | Yes |
| `libtiff/4.7.1` | Passed | Yes |
| `libtomcrypt/0.1.0` | Passed | Yes |
| `libtommath/0.1.0` | Passed | Yes |
| `libubox/0.1.0` | Passed | Yes |
| `libubus/0.1.0` | Passed | Yes |
| `libultrahdr/1.4.0` | Passed | Yes |
| `libunistring/1.0.0` | Passed | Yes |
| `liburiparser/1.0.2` | Passed | Yes |
| `libusb/0.1.0` | Passed | Yes |
| `libuv/1.44.3` | Failed / incomplete | — |
| `libvips/8.19.0` | Dependency blocked | — |
| `libvorbis/1.3.7` | Passed | Yes |
| `libvterm/0.3.3` | Passed | Yes |
| `libwebp/1.6.0` | Passed | Yes |
| `libxcrypt/0.1.0` | Passed | Yes |
| `libxkbcommon/1.8.0` | Dependency blocked | — |
| `libxml2/2.16` | Passed | Yes |
| `llamacpp/1.1.0` | Failed / incomplete | — |
| `lpeg/1.0.0` | Passed | Yes |
| `lua/0.1.0` | Passed | Yes |
| `luabitop/0.1.0` | Passed | Yes |
| `luajit/0.1.0` | Passed | Yes |
| `luv/1.0.0` | Dependency blocked | — |
| `mc/0.1.0` | Dependency blocked | — |
| `mpfr/6.2.1` | Passed | Yes |
| `msgpack-c/6.1.0` | Passed | Yes |
| `ninja/0.1.0` | Passed | Yes |
| `ogg/1.3.6` | Passed | Yes |
| `oggz/1.1.1` | Passed | Yes |
| `opencl-headers/3.0` | Passed | Yes |
| `opencl-icd-loader/3.0` | Passed | Yes |
| `openssl/3.6.0-dev` | Passed | Yes |
| `p11-kit/0.25.5` | Dependency blocked | — |
| `pango/1.57.1` | Dependency blocked | — |
| `pcre2/0.1.0` | Passed | Yes |
| `pixman/0.46.1` | Passed | Yes |
| `poly2tri/0.1.0` | Passed | Yes |
| `sc-im/0.1.0` | Passed | Yes |
| `sd35/0.1.0` | Failed / incomplete | — |
| `slang/2.3.4` | Failed / incomplete | — |
| `stage-compress/0.1.0` | Passed | Yes |
| `stage-documents/0.1.0` | Passed | Yes |
| `stage-graphicimage/0.1.0` | Passed | Yes |
| `stage-input/0.1.0` | Dependency blocked | — |
| `stage-soundsubsystem/0.1.0` | Passed | Yes |
| `sysfsutils/0.1.0` | Passed | Yes |
| `tesseract/0.1.0` | Dependency blocked | — |
| `tig/0.1.0` | Passed | Yes |
| `tmux/0.1.0` | Dependency blocked | — |
| `tree-sitter/0.25.0` | Passed | Yes |
| `unibilium/2.0.0` | Passed | Yes |
| `utf8proc/0.1.0` | Passed | Yes |
| `util-linux/0.1.0` | Passed | Yes |
| `wayland-protocols/1.30.00` | Dependency blocked | — |
| `wayland/0.1.0` | Failed / incomplete | — |
| `word2vec/0.1.0` | Passed | Yes |
| `xpdf/0.1.0` | Passed | Yes |
| `xxhash3/0.1.0` | Passed | Yes |
| `zlib/1.3.1` | Passed | Yes |
| `zstd/1.5.7` | Passed | Yes |
