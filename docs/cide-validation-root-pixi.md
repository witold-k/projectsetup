# CIDE validation using the generated top-level Pixi manifest

Run completed on 2027-01-01. Tested projectsetup `1aa61d2af7e9e49dd25f7378ea94007cb49456d6`, CIDE `1b05a0f5acf0ae1d7c60ed351a2c5cfb0988f490`, and build-wrapper `112450d2dee0134a6e0cbf820e33f557a74b3131`.

## Result

| Outcome | Recipes |
|---|---:|
| Strict build/package succeeded, repeat skipped | 86 |
| Strict attempt failed | 9 |
| Cairo compiled, tests failed before interruption | 1 |
| Blocked by an unsuccessful dependency | 17 |
| Total dependency-ready inventory | 113 |

All 86 successes logged a native Conan source build and an ordinary second build-wrapper call reporting `Nothing to do.` No success was carried forward from the previous validation campaign. 33 additional recipes were excluded by the partial dependency graph (146 discovered in total). A failed prerequisite prevents downstream builds, so the 17 blocked recipes were not individually compiled. A successful build/package means the configured tests, if any, completed; it does not imply an upstream suite was registered or that no upstream tests were skipped.

## Environment and procedure

Generated with `projectsetup . --recursive --allow-partial --force`. No hand edits, separate Pixi manifest, BitBake, CIDE Justfile or Docker were used. The shared generated `pixi.toml` resolved with Pixi 0.87.0, GCC 16.2.0, Conan 2.36.0, CMake 4.5.1 and Meson 1.13.1. The root manifest and lock remained unchanged throughout, including the targeted retries:

- `pixi.toml` SHA-256: `1c1285179634436a90829bee7d1299be350cd7f7e18cd5b72845f115b158475f`
- `pixi.lock` SHA-256: `2efec90eceba754a3d2cf687599fcc51eaed03eb5e03d5d903b3ca108b97486e`

Reproduce from the CIDE root using the tested projectsetup and build-wrapper binaries:

```sh
projectsetup . --recursive --allow-partial --force
projectsetup . --validate --recheck --rebuild-packages --jobs 3 --prune-builds --timeout 7200
```

This validation started with all 113 selected and an explicit scratch Conan home. The Cairo image suite was interrupted to preserve disk space (more than 2 GiB of test output and 119 lines reporting FAIL); it is not counted as successful. The remaining selection resumed using the same generated manifest, lock, and preserved results from this run. Cairo and its three already-GLib-blocked descendants were omitted from the resumed selection. The original and continued logs together account for all 113. The LuaJIT shallow-fetch endpoint failed; its exact declared commit `2a8e017ef1ece6a95b983ffca073d30609dce7c4` was retrieved from the official GitHub mirror and validated through the generator's pinned-local-checkout path. LuaJIT, LPeg and LuaBitOp then passed. Opus's checksum-pinned model archive initially returned HTTP 503; retrying the same URL after the server recovered yielded a complete source build, 15/15 tests and a repeat skip. Neither source revisions nor the generated root manifest were changed. The inventory reference versions can differ from another checkout with populated local submodules; e.g. this generated graph selected `zlib/1.3.1`.

## Selected verification evidence

- zlib: 18/18 CTest tests; libjpeg: 664/664; TIFF: 157/157; OpenSSL: 407 test files, 3,706 tests; FLAC: 10/10; MPFR: 204/204; Opus: 15/15. All passed and skipped the repeat invocation.
- Libunistring: 637 passed, 37 upstream skips; Pixman: 35 passed; Fontconfig: 29 passed, 1 upstream skip. ICU completed its configured test suite. LAPACK completed all 10,782 build steps, with no registered CTest tests in its configuration. All passed and skipped the repeat invocation.
- GLib: 364 passed, 8 failed, 7 skipped, 31 timed out; Wayland: 17 passed, 9 failed. Libevent: 68 passed, 16 failed out of 84, elapsed CTest time 1,556.52 seconds. Logs record restricted socket/IPC, ptrace, D-Bus or interface-enumeration operations. Libuv's two CTest groups failed (including ownership and interface/IPC assertions); Kakoune could not bind its test server socket. e2fsprogs: 390 passed, 1 failed in its main suite (rdump ownership error), and 19 further tests passed. These are strict failures, not successful builds.
- SD35 and llama.cpp: declared CUDA configuration, CUDA Toolkit not found. Slang: declared Git endpoint unavailable. Cairo: compiled from the pinned revision and passed three lint tests, but its rendering suite reported failures before disk-safety interruption. No failing tests were disabled and no CPU-only substitution was used.

## Per-recipe outcome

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
| `e2fsprogs/0.1.0` | Failed | — |
| `flac/1.4.3` | Passed | Yes |
| `fontconfig/2.17.1` | Passed | Yes |
| `freetype/26.4.20` | Passed | Yes |
| `fribidi/1.0.16` | Passed | Yes |
| `fzy/0.1.0` | Passed | Yes |
| `gengen/0.1.0` | Passed | Yes |
| `glfw/3.5.0` | Dependency blocked | — |
| `glib/2.90.2` | Failed | — |
| `glove/0.1.0` | Passed | Yes |
| `gmp/6.2.1` | Passed | Yes |
| `googletest/1.15.2` | Passed | Yes |
| `harfbuzz/12.3.0` | Dependency blocked | — |
| `http-parser/0.1.0` | Passed | Yes |
| `icu/79.0.1` | Passed | Yes |
| `jsonc/0.18.99` | Passed | Yes |
| `kakoune/0.1.0` | Failed | — |
| `lapack/0.1.0` | Passed | Yes |
| `leptonica/1.88.0` | Passed | Yes |
| `libao/0.1.0` | Passed | Yes |
| `libcpptest/2.0.0` | Passed | Yes |
| `libdb/0.1.0` | Passed | Yes |
| `libev4/1.0.0` | Passed | Yes |
| `libevent/2.2.1` | Failed | — |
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
| `libuv/1.44.3` | Failed | — |
| `libvips/8.19.0` | Dependency blocked | — |
| `libvorbis/1.3.7` | Passed | Yes |
| `libvterm/0.3.3` | Passed | Yes |
| `libwebp/1.6.0` | Passed | Yes |
| `libxcrypt/0.1.0` | Passed | Yes |
| `libxkbcommon/1.8.0` | Dependency blocked | — |
| `libxml2/2.16` | Passed | Yes |
| `llamacpp/1.1.0` | Failed | — |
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
| `sd35/0.1.0` | Failed | — |
| `slang/2.3.4` | Failed | — |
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
| `wayland/0.1.0` | Failed | — |
| `word2vec/0.1.0` | Passed | Yes |
| `xpdf/0.1.0` | Passed | Yes |
| `xxhash3/0.1.0` | Passed | Yes |
| `zlib/1.3.1` | Passed | Yes |
| `zstd/1.5.7` | Passed | Yes |
