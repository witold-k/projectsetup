# Native CIDE validation checkpoint

For the later Rust-based validation and latest cumulative results, see [the continuation](cide-validation-continuation.md).

CIDE checkout: `1b05a0f5acf0ae1d7c60ed351a2c5cfb0988f490`.
build-wrapper: `112450d2dee0134a6e0cbf820e33f557a74b3131` (merged Autotools/Make support).
Tool environment: Pixi, GCC 16.2.0, Conan 2, native Linux x86_64.

The inventory has 146 recipes: 113 dependency-ready and 33 excluded by the partial graph. Each ready recipe was scheduled in dependency order using a real build-wrapper Conan consumer, not BitBake, Docker or the CIDE Justfile. A failed prerequisite prevents a dependent from being built. Results below combine successful validation runs across multiple generator revisions, so this is not a clean, all-green build of the final revision. Tests not registered or disabled by the original recipe are not claimed as executed.

| Outcome | Recipes |
|---|---:|
| Built and packaged successfully | 54 |
| Build/test/source attempt failed; may need a corrected-recipe retry | 21 |
| Blocked by an unsuccessful dependency | 38 |
| Repeated build-wrapper calls verified skipped | 54/54 |

## Remaining blockers

- OpenSSL: initial runs exhausted workspace disk space during checkout/build of pinned recursive submodules; redundant third source copy avoided, but complete revalidation is pending.
- Opus: pinned Git checkout and version history resolved; its pinned SHA-256 model archive download still returns HTTP 503. Vorbis was fetched from an exact-commit mirror and passes its configured test.
- Oggz initially failed to fetch but passed on retry; slang’s upstream Git endpoint remains inaccessible in this environment.
- e2fsprogs: 390 tests succeeded; the d_rdump_safe test failed on a chown restriction. libuv and kakoune: socket-related tests failed in the sandbox.
- ICU: long suite did not complete successfully; a Vancouver timezone data assertion also failed.
- libunistring: 535 passed, 37 skipped, 102 failed; a failing case was proven to load Pixi’s installed shared library instead of the pinned native build. RUNPATH fix added; full suite needs rerun.
- GLib: linking revealed missing lib64 metadata and incorrect PCRE2 pkg-config metadata. Fixes are implemented; end-to-end retry pending.
- libjpeg: configure, compilation and packaging succeeded; all 664 CTest tests passed and the repeated build skipped.
- Other failures below include source layout, missing native build tools, package install rules, and unverified corrected retries. Do not treat all as environmental issues or as already fixed.

## Recipe-by-recipe status

| Conan reference | Status | Repeat skipped |
|---|---|---|
| `libao/0.1.0` | Passed | Yes |
| `libopus/1.4-9-gc8549975` | Failed / retry pending | — |
| `libspeex/1.2.1` | Passed | Yes |
| `ogg/1.3.6` | Passed | Yes |
| `flac/1.4.3` | Passed | Yes |
| `libvorbis/1.3.7` | Passed | Yes |
| `oggz/1.1.1` | Passed | Yes |
| `cmph/2.0.2` | Passed | Yes |
| `e2fsprogs/0.1.0` | Failed / retry pending | — |
| `gengen/0.1.0` | Passed | Yes |
| `googletest/1.15.2` | Passed | Yes |
| `clipper2/1.4.0` | Passed | Yes |
| `http-parser/0.1.0` | Passed | Yes |
| `icu/79.0.1` | Failed / retry pending | — |
| `jsonc/0.18.99` | Passed | Yes |
| `libcpptest/2.0.0` | Passed | Yes |
| `libdb/0.1.0` | Passed | Yes |
| `libev4/1.0.0` | Passed | Yes |
| `libexpat/2.6.4` | Passed | Yes |
| `libffi/3.4.6` | Passed | Yes |
| `libncurses/0.1.0` | Passed | Yes |
| `libreadline/8.2` | Passed | Yes |
| `libunistring/1.0.0` | Failed / retry pending | — |
| `liburiparser/1.0.2` | Passed | Yes |
| `libusb/0.1.0` | Passed | Yes |
| `libuv/1.44.3` | Failed / retry pending | — |
| `libvterm/0.3.3` | Passed | Yes |
| `poly2tri/0.1.0` | Passed | Yes |
| `sysfsutils/0.1.0` | Passed | Yes |
| `libmetal/0.1.0` | Passed | Yes |
| `tree-sitter/0.25.0` | Passed | Yes |
| `unibilium/2.0.0` | Failed / retry pending | — |
| `libtermkey/0.1.0` | Dependency blocked | — |
| `utf8proc/0.1.0` | Passed | Yes |
| `util-linux/0.1.0` | Passed | Yes |
| `xxhash3/0.1.0` | Passed | Yes |
| `ninja/0.1.0` | Passed | Yes |
| `brotli/1.1.0` | Passed | Yes |
| `bzip2/1.1.0` | Passed | Yes |
| `liblzma/5.6.3` | Passed | Yes |
| `zlib/1.3.1` | Passed | Yes |
| `libxml2/2.16` | Passed | Yes |
| `msgpack-c/6.1.0` | Passed | Yes |
| `pcre2/0.1.0` | Passed | Yes |
| `glib/2.90.2` | Failed / retry pending | — |
| `libidn2/2.3.7.3-61ee-dirty` | Dependency blocked | — |
| `libpsl/0.21.5` | Dependency blocked | — |
| `libtasn1/4.19.0.65-0d539-dirty` | Dependency blocked | — |
| `p11-kit/0.25.5` | Dependency blocked | — |
| `zstd/1.5.7` | Passed | Yes |
| `stage-compress/0.1.0` | Passed | Yes |
| `libtommath/0.1.0` | Passed | Yes |
| `libtomcrypt/0.1.0` | Passed | Yes |
| `libxcrypt/0.1.0` | Passed | Yes |
| `openssl/3.6.0-dev` | Failed / retry pending | — |
| `libevent/2.2.1` | Dependency blocked | — |
| `sd35/0.1.0` | Dependency blocked | — |
| `fribidi/1.0.16` | Passed | Yes |
| `libjpeg/3.0.3` | Passed | Yes |
| `libpng/1.6.45` | Passed | Yes |
| `libsixel/1.8.6` | Dependency blocked | — |
| `slang/2.3.4` | Failed / retry pending | — |
| `libharu/1.6.45` | Passed | Yes |
| `libpdfio/1.6.0` | Passed | Yes |
| `stage-documents/0.1.0` | Passed | Yes |
| `freetype/26.4.20` | Dependency blocked | — |
| `fontconfig/2.17.1` | Dependency blocked | — |
| `libwebp/1.6.0` | Dependency blocked | — |
| `libtiff/4.7.1` | Dependency blocked | — |
| `leptonica/1.88.0` | Dependency blocked | — |
| `libultrahdr/1.4.0` | Dependency blocked | — |
| `stage-graphicimage/0.1.0` | Dependency blocked | — |
| `opencl-headers/3.0` | Passed | Yes |
| `opencl-icd-loader/3.0` | Failed / retry pending | — |
| `libglvnd/1.7.0` | Passed | Yes |
| `pixman/0.46.1` | Passed | Yes |
| `cairo/0.1.0` | Dependency blocked | — |
| `harfbuzz/12.3.0` | Dependency blocked | — |
| `libvips/8.19.0` | Dependency blocked | — |
| `pango/1.57.1` | Dependency blocked | — |
| `wayland/0.1.0` | Dependency blocked | — |
| `wayland-protocols/1.30.00` | Dependency blocked | — |
| `abook/0.1.0` | Failed / retry pending | — |
| `fzy/0.1.0` | Passed | Yes |
| `kakoune/0.1.0` | Failed / retry pending | — |
| `mc/0.1.0` | Dependency blocked | — |
| `tig/0.1.0` | Failed / retry pending | — |
| `tmux/0.1.0` | Dependency blocked | — |
| `xpdf/0.1.0` | Failed / retry pending | — |
| `libxkbcommon/1.8.0` | Dependency blocked | — |
| `glfw/3.5.0` | Dependency blocked | — |
| `stage-input/0.1.0` | Dependency blocked | — |
| `lua/0.1.0` | Failed / retry pending | — |
| `libubox/0.1.0` | Dependency blocked | — |
| `libubus/0.1.0` | Dependency blocked | — |
| `sc-im/0.1.0` | Dependency blocked | — |
| `luajit/0.1.0` | Dependency blocked | — |
| `lpeg/1.0.0` | Dependency blocked | — |
| `luabitop/0.1.0` | Dependency blocked | — |
| `luv/1.0.0` | Dependency blocked | — |
| `llamacpp/1.1.0` | Dependency blocked | — |
| `blis/0.1.0` | Failed / retry pending | — |
| `gmp/6.2.1` | Failed / retry pending | — |
| `libnettle/3.10.1` | Dependency blocked | — |
| `lapack/0.1.0` | Failed / retry pending | — |
| `mpfr/6.2.1` | Dependency blocked | — |
| `curl/8.12.0-DEV` | Dependency blocked | — |
| `glove/0.1.0` | Failed / retry pending | — |
| `word2vec/0.1.0` | Failed / retry pending | — |
| `tesseract/0.1.0` | Dependency blocked | — |
| `librtlsdr/2.0.1` | Failed / retry pending | — |
| `alsa-lib/1.2.14` | Passed | Yes |
| `stage-soundsubsystem/0.1.0` | Passed | Yes |

## Reproduce

```sh
projectsetup /path/to/cide --recursive --allow-partial --force
projectsetup /path/to/cide --validate --jobs 3 --timeout 7200
projectsetup /path/to/cide --validate --jobs 3 --retry --timeout 7200
```

The validator writes per-package logs and resumable state to `.projectsetup-validation/`. Use an isolated cache (the default) and a checkout with the declared module pins available. Use `--recheck` for a new complete validation pass.
