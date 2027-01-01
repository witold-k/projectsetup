use crate::{
    Options, Result,
    inspect::{Metadata, System},
    native_recipe::{MakePlan, NativeRecipe, Source},
};
use std::collections::BTreeSet;
use std::path::Path;

// Common subset of Python and TOML basic string syntax.
pub(crate) fn quote(value: &str) -> String {
    let mut output = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            c if c.is_control() => output.push_str(&format!("\\u{:04x}", c as u32)),
            c => output.push(c),
        }
    }
    output.push('"');
    output
}

// BitBake's S is the pinned native source folder. The planner accepts
// only literal paths beneath S, never arbitrary BitBake substitutions.
fn native_option(value: &str) -> String {
    if value == "${S}" {
        "str(Path(self.source_folder))".into()
    } else if let Some(path) = value.strip_prefix("${S}/") {
        format!("str(Path(self.source_folder) / {})", quote(path))
    } else {
        quote(value)
    }
}

pub(crate) fn list<'a>(values: impl IntoIterator<Item = &'a String>) -> String {
    format!(
        "[{}]",
        values
            .into_iter()
            .map(|s| quote(s))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

const COMPILERS: &str = r#"        # Match the active Pixi compiler to the Conan profile (native Linux).
        if os.environ.get("PIXI_PROJECT_ROOT") or os.environ.get("PIXI_ENVIRONMENT_NAME"):
            if self.settings.os != self.settings_build.os or self.settings.arch != self.settings_build.arch:
                raise ConanInvalidConfiguration("Pixi compiler selection supports native builds only")
            compilers = {}
            for language, variable in (("c", "CC"), ("cpp", "CXX")):
                compiler = shutil.which(os.environ.get(variable, ""))
                if not compiler:
                    raise ConanInvalidConfiguration(f"Pixi must provide {variable}")
                if str(self.settings.compiler) == "gcc":
                    actual = subprocess.check_output(
                        [compiler, "-dumpfullversion", "-dumpversion"], text=True
                    ).strip()
                    expected = str(self.settings.compiler.version)
                    if actual.split(".")[:len(expected.split("."))] != expected.split("."):
                        raise ConanInvalidConfiguration(
                            f"{variable}={compiler} reports GCC {actual}, profile specifies {expected}"
                        )
                compilers[language] = compiler
            self.conf.define("tools.build:compiler_executables", compilers)
"#;

// CMake projects such as zlib use find_program(GCOV_EXECUTABLE gcov).
// Pixi GCC executables are target-prefixed, so a bare PATH lookup can pick
// a system gcov with an incompatible coverage file format.
const GCC_COVERAGE: &str = r#"        # Select gcov from the actual Pixi GCC installation, not the host PATH.
        if (os.environ.get("PIXI_PROJECT_ROOT") or os.environ.get("PIXI_ENVIRONMENT_NAME")) and str(self.settings.compiler) == "gcc" and "GCOV_EXECUTABLE" not in toolchain.variables:
            gcov = self._matching_gcov(compilers["c"])
            if gcov:
                self.output.info(f"Using GCC coverage tool: {gcov}")
                toolchain.variables["GCOV_EXECUTABLE"] = gcov
                # CMake toolchain CACHE variables do not overwrite existing
                # cache entries. Repair an older, mismatched selection too.
                cache = Path(self.build_folder) / "CMakeCache.txt"
                if cache.is_file():
                    for line in cache.read_text(encoding="utf-8", errors="replace").splitlines():
                        if line.startswith("GCOV_EXECUTABLE:") and line.partition("=")[2] != gcov:
                            toolchain.cache_variables["GCOV_EXECUTABLE"] = gcov
                            break
            else:
                self.output.warning("No gcov matching the active Pixi GCC was found; coverage tests may fail. Install the matching compiler tools in Pixi.")
"#;

const GCC_COVERAGE_HELPER: &str = r#"
    @staticmethod
    def _matching_gcov(compiler):
        import re
        version = subprocess.check_output([compiler, "-dumpfullversion", "-dumpversion"], text=True).strip()
        reported = subprocess.check_output([compiler, "-print-prog-name=gcov"], text=True).strip()
        compiler_path = Path(compiler)
        candidates = []
        if reported and Path(reported).is_absolute():
            candidates.append(Path(reported))
        for path in (compiler_path, compiler_path.resolve()):
            match = re.fullmatch(r"(.*?)(?:gcc|cc)(-\d+(?:\.\d+)*)?", path.name)
            if match:
                prefix, suffix = match.groups()
                candidates.append(path.parent / (prefix + "gcov" + (suffix or "")))
                candidates.append(path.parent / (prefix + "gcov"))
            if reported:
                candidates.append(path.parent / reported)
            candidates.append(path.parent / ("gcov-" + version.split(".")[0]))
            candidates.append(path.parent / "gcov")
        for name in (reported, "gcov-" + version.split(".")[0], "gcov"):
            found = shutil.which(name) if name else None
            if found:
                candidates.append(Path(found))
        seen = set()
        for candidate in candidates:
            if candidate in seen or not candidate.is_file() or not os.access(candidate, os.X_OK):
                continue
            seen.add(candidate)
            try:
                output = subprocess.check_output([str(candidate), "--version"], text=True, stderr=subprocess.DEVNULL)
            except (OSError, subprocess.CalledProcessError):
                continue
            versions = re.findall(r"\b\d+\.\d+(?:\.\d+)?\b", output.splitlines()[0] if output else "")
            if versions and versions[-1] == version:
                return str(candidate.absolute())
        return None
"#;

#[allow(clippy::too_many_arguments)]
pub fn generate(
    root: &Path,
    system: System,
    name: &str,
    version: &str,
    meta: &Metadata,
    options: &Options,
    local: &[String],
    bitbake_dir: &str,
    native: Option<&NativeRecipe>,
) -> Result<Vec<(&'static str, String)>> {
    let mut recipe = String::from(
        "# Generated by projectsetup. Review project-specific settings before packaging.\n",
    );
    if system != System::Bitbake {
        recipe.push_str("import os\nimport shutil\nimport subprocess\nimport shlex\nfrom pathlib import Path\nfrom conan import ConanFile\nfrom conan.errors import ConanInvalidConfiguration\nfrom conan.tools.build import can_run\nfrom conan.tools.env import Environment, VirtualBuildEnv\nfrom conan.tools.files import copy\nfrom conan.tools.gnu import PkgConfigDeps\n");
        recipe.push_str(match system {
            System::Meson => "from conan.tools.meson import Meson, MesonToolchain\n",
            System::Cmake => "from conan.tools.cmake import CMake, CMakeDeps, CMakeToolchain\n",
            System::Autotools | System::Make => "from conan.tools.gnu import AutotoolsDeps, AutotoolsToolchain\nfrom conan.tools.build import build_jobs\n",
            System::Bitbake => unreachable!(),
        });
        if native.is_some() {
            recipe.push_str("import tempfile\nfrom conan.tools.files import collect_libs, get\n");
        } else if matches!(system, System::Autotools | System::Make) {
            recipe.push_str("from conan.tools.files import collect_libs\n");
        }
    } else {
        recipe.push_str("import os\nimport subprocess\nfrom conan import ConanFile\nfrom conan.errors import ConanInvalidConfiguration\n");
    }
    recipe.push_str(&format!(
        "\n\nclass ProjectConan(ConanFile):\n    name = {}\n    version = {}\n",
        quote(name),
        quote(version)
    ));
    if let Some(license) = &meta.license {
        recipe.push_str(&format!("    license = {}\n", quote(license)));
    }
    recipe.push_str("    settings = \"os\", \"arch\", \"compiler\", \"build_type\"\n");
    if system != System::Bitbake {
        let exports: BTreeSet<_> = meta
            .source_patterns
            .iter()
            .chain(&options.exports)
            .cloned()
            .collect();
        if exports
            .iter()
            .any(|p| p.starts_with('/') || p.split(['/', '\\']).any(|s| s == ".."))
        {
            return Err("exports_sources patterns must be project-relative".into());
        }
        recipe.push_str(&format!("    exports_sources = {}\n", list(&exports)));
        if let Some(plan) = native {
            let exports: BTreeSet<_> = plan
                .make
                .patches
                .iter()
                .chain(plan.overlays.iter().map(|(from, _)| from))
                .cloned()
                .collect();
            if !exports.is_empty() {
                recipe.push_str(&format!("    exports = {}\n", list(&exports)));
            }
        }
        for tool in &meta.pixi_build_tools {
            recipe.push_str(&format!(
                "    # BitBake build tool provided by Pixi: {tool}\n"
            ));
        }
        for dep in &meta.dependencies {
            let key = dep.to_ascii_lowercase();
            if !options.requires.contains_key(&key) && !options.tool_requires.contains_key(&key) {
                recipe.push_str(&format!(
                    "    # Unmapped dependency: {} (review Conan reference or system dependency)\n",
                    dep
                ));
            }
        }
        for (method, refs) in [
            ("requirements", &options.requires),
            ("build_requirements", &options.tool_requires),
        ] {
            if refs.is_empty() {
                continue;
            }
            recipe.push_str(&format!("\n    def {method}(self):\n"));
            let call = if method == "requirements" {
                "requires"
            } else {
                "tool_requires"
            };
            for value in refs.values().collect::<BTreeSet<_>>() {
                recipe.push_str(&format!("        self.{call}({})\n", quote(value)));
            }
        }
        let folder = match system {
            System::Meson => "meson",
            System::Cmake => "cmake",
            System::Autotools => "autotools",
            System::Make => "make",
            System::Bitbake => unreachable!(),
        };
        recipe.push_str("\n    def layout(self):\n");
        if native.is_some() {
            // Local `conan build --output-folder build` and `conan create`
            // use the same relative source layout, without writing into CIDE modules.
            recipe.push_str("        self.folders.source = \"build/projectsetup-source\"\n");
        }
        recipe.push_str(&format!("        self.folders.build = \"{folder}\"\n        self.folders.generators = \"generators\"\n"));
        if let Some(plan) = native {
            native_source(&mut recipe, plan);
            if !plan.overlays.is_empty() || plan.xpdf_exception_patch {
                recipe.push_str(
                    r#"
    def _apply_overlays(self, work):
        for source, destination in "#,
                );
                recipe.push_str(&format!(
                    "[{}]:\n",
                    plan.overlays
                        .iter()
                        .map(|(from, to)| format!("({}, {})", quote(from), quote(to)))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                recipe.push_str(
                    r#"            target = work / destination
            if not target.resolve().is_relative_to(work.resolve()):
                raise ConanInvalidConfiguration(f"Overlay escapes pinned source: {target}")
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(Path(self.recipe_folder) / source, target)

    def _prepare_overlay(self):
        work = Path(self.build_folder) / "projectsetup-work"
        if work.is_symlink():
            raise ConanInvalidConfiguration("Refusing symlinked overlay work directory")
        if work.exists():
            shutil.rmtree(work)
        shutil.copytree(self.source_folder, work, symlinks=True)
        self._apply_overlays(work)
        return work
"#,
                );
            }
        }
        if native.is_some() || matches!(system, System::Autotools | System::Make) {
            recipe.push_str(
                r#"
    def _test_environment(self):
        # A legacy Conan recipe may not declare whether its libraries are
        # shared. Ensure tests load native host dependencies (also transitive
        # ones), rather than silently falling back to system libraries.
        env = Environment()
        if str(self.settings.os) == "Linux":
"#,
            );
            if native.is_some_and(|p| p.cide_module.as_deref() == Some("base/json-c")) {
                recipe.push_str(
                    "            libdirs = [self.build_folder]  # pinned JSON-C build output\n",
                );
            } else if native
                .is_some_and(|p| p.cide_module.as_deref() == Some("graphicimage/libtiff"))
            {
                recipe.push_str(
                    "            libdirs = [str(Path(self.build_folder) / \"libtiff\")]\n",
                );
            } else {
                recipe.push_str("            libdirs = []\n");
            }
            recipe.push_str(
                r#"            for dep in self.dependencies.host.values():
                for path in dep.cpp_info.aggregated_components().libdirs:
                    if os.path.isdir(path) and path not in libdirs:
                        libdirs.append(path)
            if libdirs:
                env.prepend_path("LD_LIBRARY_PATH", libdirs)
        return env.vars(self)
"#,
            );
        }
        recipe.push_str("\n    def generate(self):\n        VirtualBuildEnv(self).generate()\n        PkgConfigDeps(self).generate()\n");
        recipe.push_str(COMPILERS);
        if system == System::Meson {
            if let Some(plan) = native {
                recipe.push_str("        toolchain = MesonToolchain(self)\n");
                if plan.cide_module.as_deref() == Some("graphics/wayland") {
                    // Upstream explicitly rejects NDEBUG for its assertion-based
                    // test executables. Keep Release optimization and assertions.
                    recipe.push_str("        toolchain.b_ndebug = \"false\"\n");
                }
                if plan.cide_module.as_deref() == Some("base/glib") {
                    recipe.push_str(r#"        if os.environ.get("PIXI_PROJECT_ROOT") or os.environ.get("PIXI_ENVIRONMENT_NAME"):
            toolchain.extra_ldflags.append("-liconv")
"#);
                }
                if matches!(
                    plan.cide_module.as_deref(),
                    Some("base/glib" | "graphicimage/fontconfig" | "base/libpsl")
                ) {
                    recipe.push_str(
                        r#"        # Resolve indirect shared-library dependencies during the native
        # link, including the actual Conan lib64 paths. This is a link-time
        # search path, not a persistent RPATH into the validation cache.
        if str(self.settings.os) == "Linux":
            for dep in self.dependencies.host.values():
                for path in dep.cpp_info.aggregated_components().libdirs:
                    if os.path.isdir(path):
                        toolchain.extra_ldflags.append("-Wl,-rpath-link," + path)
"#,
                    );
                }
                if plan.cide_module.as_deref() == Some("base/libpsl") {
                    recipe.push_str(
                        r#"        # The pinned GNU libraries also link to Pixi's libiconv.
        if str(self.settings.os) == "Linux" and os.environ.get("CONDA_PREFIX"):
            pixi_lib = str(Path(os.environ["CONDA_PREFIX"]) / "lib")
            if os.path.isdir(pixi_lib):
                toolchain.extra_ldflags.append("-Wl,-rpath-link," + pixi_lib)
"#,
                    );
                }
                for (key, value) in &plan.options {
                    recipe.push_str(&format!(
                        "        toolchain.project_options[{}] = {}\n",
                        quote(key),
                        native_option(value)
                    ));
                }
                recipe.push_str("        toolchain.generate()\n\n    def build(self):\n        self._ensure_source()\n");
            } else {
                recipe
                    .push_str("        MesonToolchain(self).generate()\n\n    def build(self):\n");
            }
            recipe.push_str("        meson = Meson(self)\n");
            if native.is_some_and(|p| {
                matches!(
                    p.cide_module.as_deref(),
                    Some("base/glib" | "graphicimage/fontconfig" | "base/libpsl")
                )
            }) {
                recipe.push_str("        with self._test_environment().apply():\n            meson.configure()\n            meson.build()\n");
            } else {
                recipe.push_str("        meson.configure()\n        meson.build()\n");
            }
            if native.is_some_and(|p| p.cide_module.as_deref() == Some("base/glib")) {
                recipe.push_str(
                    r#"        # Meson's generated root-prefix .pc files expand ${prefix}/share
        # to //share, which upstream's pkg-config test correctly rejects.
        # Normalize the actual generated metadata, not the test.
        for pc in (Path(self.build_folder) / "meson-private").glob("*.pc"):
            content = pc.read_text(encoding="utf-8")
            if content.startswith("prefix=/\n"):
                pc.write_text(content.replace("=${prefix}/", "=/"), encoding="utf-8")
"#,
                );
            }
            recipe.push_str("        if can_run(self):\n");
            if native.is_some() {
                recipe.push_str("            with self._test_environment().apply():\n                meson.test()\n");
            } else {
                recipe.push_str("            meson.test()\n");
            }
            recipe.push_str("\n    def package(self):\n        Meson(self).install()\n");
            if native.is_some_and(|p| p.cide_module.as_deref() == Some("base/glib")) {
                recipe.push_str(r#"        # Relocate the installed metadata to the package root. The
        # normalized build-tree variables were absolute only for prefix=/.
        for pc in (Path(self.package_folder) / "lib" / "pkgconfig").glob("*.pc"):
            content = pc.read_text(encoding="utf-8")
            if content.startswith("prefix=/\n"):
                lines = content.splitlines(keepends=True)
                lines[0] = "prefix=${pcfiledir}/../..\n"
                for i, line in enumerate(lines[1:], 1):
                    key, sep, value = line.partition("=")
                    if sep and key in ("bindir", "datadir", "includedir", "libdir") and value.startswith("/"):
                        lines[i] = key + "=${prefix}" + value
                pc.write_text("".join(lines), encoding="utf-8")
"#);
            }
        } else if matches!(system, System::Autotools | System::Make) {
            render_make(&mut recipe, system, native);
        } else {
            if meta.cmake_dependency_names.is_empty() && meta.cmake_dependency_aliases.is_empty() {
                recipe.push_str("        CMakeDeps(self).generate()\n");
            } else {
                recipe.push_str("        deps = CMakeDeps(self)\n");
                for (dependency, name) in &meta.cmake_dependency_names {
                    recipe.push_str(&format!(
                        "        deps.set_property({}, \"cmake_file_name\", {})\n",
                        quote(dependency),
                        quote(name)
                    ));
                }
                for (dependency, aliases) in &meta.cmake_dependency_aliases {
                    recipe.push_str(&format!(
                        "        deps.set_property({}, \"cmake_target_aliases\", {})\n",
                        quote(dependency),
                        list(aliases)
                    ));
                }
                recipe.push_str("        deps.generate()\n");
            }
            recipe.push_str("        toolchain = CMakeToolchain(self, generator=\"Ninja\")\n        toolchain.user_presets_path = False\n");
            if let Some(plan) = native {
                for (key, value) in &plan.options {
                    // This policy must be present in the CMake cache before
                    // cmake_minimum_required(), not in the project toolchain.
                    let collection = if key == "CMAKE_POLICY_VERSION_MINIMUM" {
                        "cache_variables"
                    } else {
                        "variables"
                    };
                    recipe.push_str(&format!(
                        "        toolchain.{collection}[{}] = {}\n",
                        quote(key),
                        native_option(value)
                    ));
                }
                for (field, flags) in &plan.cmake_flags {
                    recipe.push_str(&format!(
                        "        toolchain.{field}.extend({})\n",
                        list(flags)
                    ));
                }
            }
            if native.is_some_and(|p| !p.options.contains_key("CMAKE_POLICY_VERSION_MINIMUM")) {
                recipe.push_str(r#"        # CMake 4 removed support for policy versions below 3.5. Keep
        # older pinned upstream projects configurable without editing them.
        cmake_version = subprocess.check_output(["cmake", "--version"], text=True).splitlines()[0].split()[-1]
        if int(cmake_version.split(".")[0]) >= 4 and "CMAKE_POLICY_VERSION_MINIMUM" not in toolchain.variables:
            toolchain.cache_variables["CMAKE_POLICY_VERSION_MINIMUM"] = "3.5"
"#);
            }
            if native.is_some_and(|p| p.cide_module.as_deref() == Some("base/pcre2")) {
                recipe.push_str("        toolchain.cache_variables[\"CMAKE_POSITION_INDEPENDENT_CODE\"] = \"ON\"\n");
            }
            if native.is_some_and(|p| p.cide_module.as_deref() == Some("base/clipper2")) {
                // Config-mode GTest does not define the CMake test discovery
                // macros normally provided by the built-in FindGTest module.
                recipe.push_str(
                    r#"        hook = Path(self.generators_folder) / "projectsetup-gtest.cmake"
        hook.write_text("include(GoogleTest)\n", encoding="utf-8")
        toolchain.variables["CMAKE_PROJECT_INCLUDE"] = str(hook)
"#,
                );
            }
            if native.is_some_and(|p| p.cide_module.as_deref() == Some("ide/tig")) {
                recipe.push_str(r#"        # Select the actual iconv implementation used by the native headers.
        hook = Path(self.generators_folder) / "projectsetup-iconv.cmake"
        hook.write_text("find_package(Iconv REQUIRED)\nlink_libraries(Iconv::Iconv)\n", encoding="utf-8")
        toolchain.variables["CMAKE_PROJECT_INCLUDE"] = str(hook)
"#);
            }
            if native.is_some_and(|p| p.cide_module.as_deref() == Some("graphicimage/libultrahdr"))
            {
                // The pinned header uses uint8_t without including cstdint.
                // GCC 16 no longer supplies the previous transitive include.
                // Supply the missing header without altering the pinned tree.
                recipe.push_str(
                    r#"        if str(self.settings.compiler) in ("gcc", "clang", "apple-clang"):
            toolchain.extra_cxxflags.extend(["-include", "cstdint"])
"#,
                );
            }
            if native.is_some_and(|p| {
                matches!(
                    p.cide_module.as_deref(),
                    Some("base/json-c" | "graphicimage/libtiff")
                )
            }) {
                recipe.push_str(
                    r#"        # Pixi's legacy DT_RPATH otherwise loads its own shared libraries
        # before the build-tree library, even when LD_LIBRARY_PATH is set.
        if str(self.settings.os) == "Linux":
            # CMake appends the environment LDFLAGS *after* initial toolchain
            # flags. Append after project() initializes the actual flags.
            hook = Path(self.generators_folder) / "projectsetup-runpath.cmake"
            hook.write_text('foreach(kind EXE SHARED MODULE)\n  string(APPEND CMAKE_${kind}_LINKER_FLAGS " -Wl,--enable-new-dtags")\nendforeach()\n', encoding="utf-8")
            toolchain.variables["CMAKE_PROJECT_INCLUDE"] = str(hook)
"#,
                );
            }
            if native.is_some_and(|p| {
                matches!(
                    p.cide_module.as_deref(),
                    Some("interpreter/luabitop" | "interpreter/lpeg")
                )
            }) {
                recipe.push_str(r#"        # CIDE explicitly builds these legacy LuaDist modules against
        # LuaJIT 5.1, not the separate modern Lua package. Supply the actual
        # native include, library and executable paths to the old macros.
        jit = self.dependencies.host["luajit"]
        root = Path(jit.package_folder)
        header = root / "include" / "luajit-2.1" / "lua.h"
        library = root / "lib" / "libluajit-5.1.so"
        exe = root / "bin" / "luajit"
        if not (header.is_file() and library.is_file() and exe.is_file()):
            raise ConanInvalidConfiguration("Pinned LuaJIT headers, library or executable not installed")
        toolchain.cache_variables["LUA_INCLUDE_DIR"] = str(header.parent)
        toolchain.cache_variables["LUA_LIBRARY"] = str(library)
        toolchain.cache_variables["LUA_LIBRARIES"] = str(library)
        toolchain.cache_variables["LUA"] = str(exe)
"#);
            }
            if native.is_some_and(|p| p.cmake_enable_testing) {
                recipe.push_str(r#"        # The pinned upstream declares add_test(), but lacks enable_testing().
        ctest_hook = Path(self.generators_folder) / "projectsetup-enable-testing.cmake"
        ctest_hook.write_text("enable_testing()\n", encoding="utf-8")
        toolchain.variables["CMAKE_PROJECT_INCLUDE"] = str(ctest_hook)
"#);
            }
            if native.is_some_and(|p| p.cide_module.as_deref() == Some("base/unibilium")) {
                recipe.push_str(r#"        terminfo = Path(self.dependencies.host["libncurses"].package_folder) / "share" / "terminfo"
        if not terminfo.is_dir():
            raise ConanInvalidConfiguration(f"ncurses package lacks terminfo data: {terminfo}")
        toolchain.variables["TERMINFO_DIR"] = str(terminfo)
"#);
            }
            if native.is_some_and(|p| p.cide_module.as_deref() == Some("base/libtermkey")) {
                recipe.push_str(r#"        # The CIDE overlay uses a legacy singular UNIBILIUM_LIBRARY
        # variable rather than linking the imported Conan target.
        unibilium = self.dependencies.host["unibilium"]
        info = unibilium.cpp_info.aggregated_components()
        library = next((Path(directory) / "libunibilium.so" for directory in info.libdirs if (Path(directory) / "libunibilium.so").is_file()), None)
        if library is None:
            library = next((Path(directory) / "libunibilium.a" for directory in info.libdirs if (Path(directory) / "libunibilium.a").is_file()), None)
        if library is None:
            raise ConanInvalidConfiguration("Pinned unibilium package did not install a library")
        toolchain.cache_variables["UNIBILIUM_LIBRARY"] = str(library)
        toolchain.cache_variables["UNIBILIUM_INCLUDE_DIRS"] = ";".join(info.includedirs)
"#);
            }
            if native.is_some_and(|p| p.cide_module.as_deref() == Some("graphicimage/libjpeg")) {
                recipe.push_str(r#"        # The pinned libjpeg GNUInstallDirs module expects CACHE entries;
        # Conan's toolchain normally sets ordinary variables.
        for key, value in (("BINDIR", "bin"), ("SBINDIR", "bin"), ("LIBEXECDIR", "libexec"), ("LIBDIR", "lib"), ("INCLUDEDIR", "include"), ("OLDINCLUDEDIR", "include")):
            toolchain.cache_variables["CMAKE_INSTALL_" + key] = value
"#);
            }
            // CMake's FindBZip2 exposes uppercase legacy variables whereas
            // CMakeDeps uses the package name's exact spelling.
            if native.is_some() && meta.cmake_dependency_names.contains_key("bzip2") {
                recipe.push_str(r#"        bzip2 = self.dependencies.host["bzip2"].cpp_info.aggregated_components()
        toolchain.variables["BZIP2_INCLUDE_DIRS"] = ";".join(bzip2.includedirs)
        toolchain.variables["BZIP2_LIBRARIES"] = "BZip2::BZip2"
"#);
            }
            recipe.push_str(GCC_COVERAGE);
            recipe.push_str("        toolchain.generate()\n");
            recipe.push_str(GCC_COVERAGE_HELPER);
            recipe.push_str("\n    def build(self):\n");
            if native.is_some() {
                recipe.push_str("        self._ensure_source()\n");
            }
            recipe.push_str("        cmake = CMake(self)\n");
            if let Some(plan) = native {
                if !plan.overlays.is_empty() || plan.xpdf_exception_patch {
                    recipe.push_str("        work = self._prepare_overlay()\n");
                    if plan.xpdf_exception_patch {
                        recipe.push_str(r#"        # Apply the exact literal replacement declared in the CIDE recipe.
        header = work / "goo" / "gmem.h"
        if not header.resolve().is_relative_to(work.resolve()):
            raise ConanInvalidConfiguration("Xpdf patch path escapes the disposable source")
        contents = header.read_text(encoding="utf-8")
        old = "GMEM_EXCEP throw(GMemException)"
        if contents.count(old) != 1:
            raise ConanInvalidConfiguration("Xpdf pinned source does not match the declared patch")
        header.write_text(contents.replace(old, "GMEM_EXCEP noexcept"), encoding="utf-8")
"#);
                    }
                    if plan.cide_module.as_deref() == Some("base/libtermkey") {
                        recipe.push_str(r#"        # CIDE's checked-in CMakeLists expects this converted template
        # in the build tree. Keep the pinned source checkout immutable.
        template = Path(self.build_folder) / "include" / "termkey.h.in"
        template.parent.mkdir(parents=True, exist_ok=True)
        template.write_text((work / "termkey.h.in").read_text(encoding="utf-8").replace("@@", "@"), encoding="utf-8")
"#);
                    }
                    recipe.push_str(&format!(
                        "        cmake.configure(build_script_folder=str(work / {}))\n",
                        quote(&plan.source_subdir)
                    ));
                } else if !plan.source_subdir.is_empty() {
                    recipe.push_str(&format!(
                        "        cmake.configure(build_script_folder={})\n",
                        quote(&plan.source_subdir)
                    ));
                } else {
                    recipe.push_str("        cmake.configure()\n");
                }
            } else {
                recipe.push_str("        cmake.configure()\n");
            }
            recipe.push_str(r#"        cmake.build()
        if can_run(self):
            # CTest registration or a custom CMake Ninja test target.
            has_tests = (Path(self.build_folder) / "CTestTestfile.cmake").is_file()
            if not has_tests:
                targets = subprocess.check_output(["ninja", "-C", self.build_folder, "-t", "targets", "all"], text=True)
                has_tests = any(line.startswith("test:") for line in targets.splitlines())
            if has_tests:
"#);
            if native.is_some() {
                recipe.push_str("                with self._test_environment().apply():\n                    cmake.test()\n");
            } else {
                recipe.push_str("                cmake.test()\n");
            }
            recipe.push_str("            else:\n                self.output.warning(\"No CTest tests registered by this configuration\")\n");
            recipe.push_str("\n    def package(self):\n        CMake(self).install()\n");
        }
        for filename in ["LICENSE", "COPYING"] {
            if native.is_some() || root.join(filename).is_file() {
                recipe.push_str(&format!("        copy(self, \"{filename}\", self.source_folder, os.path.join(self.package_folder, \"licenses\"))\n"));
            }
        }
        let libs: BTreeSet<_> = if options.libraries.is_empty() {
            meta.libraries.clone()
        } else {
            options.libraries.iter().cloned().collect()
        };
        recipe.push_str("\n    def package_info(self):\n");
        if native.is_some_and(|p| p.cide_module.as_deref() == Some("base/glib")) {
            render_glib_components(&mut recipe);
        } else if native.is_some_and(|p| p.cide_module.as_deref() == Some("base/googletest")) {
            // Model the real static archive dependency order and both native
            // CMake and pkg-config component identities.
            recipe.push_str(
                r#"        self.cpp_info.set_property("cmake_file_name", "GTest")
        self.cpp_info.set_property("cmake_target_name", "GTest::GTestPackage")
        self.cpp_info.set_property("pkg_config_name", "googletest")
        for name, requires in (("gtest", []), ("gtest_main", ["gtest"]), ("gmock", ["gtest"]), ("gmock_main", ["gmock"])):
            info = self.cpp_info.components[name]
            info.libs = [name]
            info.requires = requires
            info.set_property("cmake_target_name", "GTest::" + name)
            info.set_property("pkg_config_name", name)
        if str(self.settings.os) in ("Linux", "FreeBSD"):
            self.cpp_info.components["gtest"].system_libs = ["pthread"]
        self.cpp_info.components["gtest"].set_property("cmake_target_aliases", ["GTest::GTest"])
        self.cpp_info.components["gtest_main"].set_property("cmake_target_aliases", ["GTest::Main"])
"#,
            );
        } else if native.is_some_and(|p| p.cide_module.as_deref() == Some("crypt/openssl")) {
            // OpenSSL's installed libssl.pc depends on libcrypto.pc; its
            // library directory can be lib64 and need not match Pixi's.
            recipe.push_str(
                r#"        self.cpp_info.set_property("cmake_file_name", "OpenSSL")
        self.cpp_info.set_property("cmake_target_name", "openssl::openssl")
        self.cpp_info.set_property("pkg_config_name", "openssl")
        for component, library, requires in (("crypto", "crypto", []), ("ssl", "ssl", ["crypto"])):
            info = self.cpp_info.components[component]
            info.libs = [library]
            info.requires = requires
            info.libdirs = [d for d in ("lib", "lib64") if (Path(self.package_folder) / d).is_dir()] or ["lib"]
            info.set_property("cmake_target_name", "OpenSSL::SSL" if component == "ssl" else "OpenSSL::Crypto")
            info.set_property("pkg_config_name", "lib" + library)
            pc = next((Path(self.package_folder) / d / "pkgconfig" / ("lib" + library + ".pc") for d in info.libdirs if (Path(self.package_folder) / d / "pkgconfig" / ("lib" + library + ".pc")).is_file()), None)
            if pc:
                version = next((line.partition(":")[2].strip() for line in pc.read_text(encoding="utf-8").splitlines() if line.startswith("Version:")), None)
                if version:
                    info.set_property("component_version", version)
                    self.cpp_info.set_property("system_package_version", version)
        if str(self.settings.os) in ("Linux", "FreeBSD"):
            self.cpp_info.components["crypto"].system_libs = ["dl", "pthread"]
"#,
            );
        } else {
            recipe.push_str(&format!(
                "        self.cpp_info.set_property(\"pkg_config_name\", {})\n",
                quote(meta.pkg_config_name.as_deref().unwrap_or(name))
            ));
            if !meta.pkg_config_aliases.is_empty() {
                recipe.push_str(&format!(
                    "        self.cpp_info.set_property(\"pkg_config_aliases\", {})\n",
                    list(&meta.pkg_config_aliases)
                ));
            }
            for (property, value) in [
                ("cmake_file_name", &meta.cmake_file_name),
                ("cmake_target_name", &meta.cmake_target_name),
            ] {
                if let Some(value) = value {
                    recipe.push_str(&format!(
                        "        self.cpp_info.set_property({}, {})\n",
                        quote(property),
                        quote(value)
                    ));
                }
            }
            if !meta.package_includedirs.is_empty() {
                recipe.push_str(&format!(
                    "        self.cpp_info.includedirs = {}\n",
                    list(&meta.package_includedirs)
                ));
            }
            if matches!(system, System::Autotools | System::Make) {
                // Explicit metadata libraries can install under lib64 too
                // (notably libffi). Preserve the real installed search dirs.
                recipe.push_str("        self.cpp_info.libdirs = [d for d in (\"lib\", \"lib64\") if (Path(self.package_folder) / d).is_dir()] or [\"lib\"]\n");
            }
            if native.is_some_and(|p| p.cide_module.as_deref() == Some("graphicimage/libwebp")) {
                recipe.push_str("        self.cpp_info.libs = [\"webpmux\", \"webpdemux\", \"webpdecoder\", \"webp\", \"sharpyuv\"]\n");
            } else if native.is_some_and(|p| p.cide_module.as_deref() == Some("math/gmp"))
                && libs.contains("gmpxx")
            {
                // Static GMP C++ wrappers refer to the C library.
                recipe.push_str("        self.cpp_info.libs = [\"gmpxx\", \"gmp\"]\n");
            } else if !libs.is_empty() {
                recipe.push_str(&format!("        self.cpp_info.libs = {}\n", list(&libs)));
            } else if native.is_some() || matches!(system, System::Autotools | System::Make) {
                recipe.push_str("        self.cpp_info.libs = collect_libs(self)\n");
            } else {
                recipe.push_str("        # Set cpp_info.libs for installed libraries if needed.\n");
            }
            for (field, values) in [
                ("requires", &meta.package_requires),
                ("defines", &meta.package_defines),
                ("system_libs", &meta.package_system_libs),
            ] {
                if !values.is_empty() {
                    recipe.push_str(&format!(
                        "        self.cpp_info.{field} = {}\n",
                        list(values)
                    ));
                }
            }
            if native.is_some_and(|p| p.cide_module.as_deref() == Some("base/pcre2")) {
                recipe.push_str(r#"        pc = Path(self.package_folder) / "lib" / "pkgconfig" / "libpcre2-8.pc"
        version = next((line.partition(":")[2].strip() for line in pc.read_text(encoding="utf-8").splitlines() if line.startswith("Version:")), None)
        if not version:
            raise ConanInvalidConfiguration("Pinned PCRE2 package did not install a pkg-config version")
        self.cpp_info.set_property("system_package_version", version)
"#);
            }
            if native.is_some_and(|p| p.cide_module.as_deref() == Some("crypt/libtommath")) {
                recipe.push_str(
                    r#"        # The CIDE recipe does not declare a version. Use the actual
        # pinned installation's CMake version for find_package constraints.
        versions = list(Path(self.package_folder).rglob("libtommath-config-version.cmake"))
        if len(versions) != 1:
            raise ConanInvalidConfiguration("Expected exactly one installed libtommath version file")
        version = next((line.split('"')[1] for line in versions[0].read_text(encoding="utf-8").splitlines() if line.startswith('set(PACKAGE_VERSION "')), None)
        if not version:
            raise ConanInvalidConfiguration("Cannot read the installed libtommath version")
        self.cpp_info.set_property("system_package_version", version)
"#,
                );
            }
            recipe.push_str(&format!(r#"        # Recover literal public defines from the installed pkg-config metadata.
        pc_files = list(Path(self.package_folder).rglob({}))
        if len(pc_files) == 1:
            for line in pc_files[0].read_text(encoding="utf-8").splitlines():
                if line.startswith("Cflags:"):
                    for flag in shlex.split(line.partition(":")[2]):
                        if flag.startswith("-D") and len(flag) > 2 and "$" not in flag and flag[2:] not in self.cpp_info.defines:
                            self.cpp_info.defines.append(flag[2:])
"#, quote(&format!("{}.pc", meta.pkg_config_name.as_deref().unwrap_or(name)))));
        }
    } else {
        recipe.push_str("    # BitBake owns the dependency graph and installation; no Conan package is implied.\n");
        for dep in &meta.dependencies {
            recipe.push_str(&format!("    # BitBake build dependency: {dep}\n"));
        }
        recipe.push_str("\n    def layout(self):\n        self.folders.build = \"build/projectsetup\"\n        self.folders.generators = \"generators\"\n\n    def build(self):\n");
        let commands = bitbake_commands(options);
        recipe.push_str(&format!(
            "        build_dir = os.path.join(self.source_folder, {})\n",
            quote(bitbake_dir)
        ));
        recipe.push_str("        if not all(os.path.isfile(os.path.join(build_dir, p)) for p in (\"conf/local.conf\", \"conf/bblayers.conf\")):\n            raise ConanInvalidConfiguration(\"Initialize the BitBake build environment first\")\n");
        for command in commands {
            recipe.push_str(&format!(
                "        subprocess.run({}, cwd=build_dir, check=True)\n",
                list(&command)
            ));
        }
        recipe.push_str("\n    def package(self):\n        raise ConanInvalidConfiguration(\"BitBake owns packaging; use conan build or pixi run build, not conan create/export-pkg\")\n");
    }

    let mut pixi = format!(
        "[workspace]\nname = {}\nchannels = [\"conda-forge\"]\nplatforms = [\"linux-64\"]\n\n[dependencies]\nconan = \">=2,<3\"\n",
        quote(name)
    );
    match system {
        System::Meson | System::Cmake | System::Autotools | System::Make => {
            pixi.push_str(
                "gcc_linux-64 = \"*\"\ngxx_linux-64 = \"*\"\nninja = \"*\"\npkg-config = \"*\"\n",
            );
            if native.is_some() || matches!(system, System::Autotools | System::Make) {
                pixi.push_str("git = \"*\"\n");
            } else {
                pixi.push_str("just = \"*\"\n");
            }
            let extra_tools: BTreeSet<_> = meta
                .pixi_build_tools
                .iter()
                .map(|tool| tool.strip_suffix("-native").unwrap_or(tool))
                .collect();
            let mut tools = BTreeSet::new();
            if matches!(system, System::Autotools | System::Make) {
                tools.extend(["make", "autoconf", "automake", "libtool", "m4", "perl"]);
                if system == System::Autotools {
                    tools.insert("texinfo");
                }
            }
            for tool in extra_tools {
                if !matches!(tool, "ninja" | "pkg-config" | "pkgconf")
                    && !(tool == "cmake" && system == System::Cmake)
                    && !(tool == "meson" && system == System::Meson)
                {
                    tools.insert(tool);
                }
            }
            for tool in tools {
                pixi.push_str(&format!("{tool} = \"*\"\n"));
            }
            if system == System::Meson {
                let spec = meta
                    .meson_version
                    .as_deref()
                    .and_then(pixi_version_constraint)
                    .unwrap_or_else(|| ">=0.64".into());
                pixi.push_str(&format!("meson = {}\n", quote(&spec)));
            } else if system == System::Cmake {
                let version = meta.cmake_version.as_deref().unwrap_or("3.23");
                let spec = if version.contains("...") {
                    version.split("...").next().unwrap_or("3.23")
                } else {
                    version
                };
                pixi.push_str(&format!("cmake = {}\n", quote(&format!(">={spec}"))));
            }
            // The wrapper itself is installed separately, as in libdir.
            pixi.push_str(
                "\n[tasks]\nbuild = \"build-wrapper\"\ninstall = \"build-wrapper --install\"\n",
            );
        }
        System::Bitbake => {
            // BitBake is provided by the initialized Yocto/CIDE environment,
            // not an assumed conda-forge package. Preserve the external cross toolchain.
            pixi.push_str("python = \"*\"\ngit = \"*\"\nmake = \"*\"\njust = \"*\"\n\n[tasks]\n");
            let commands = bitbake_commands(options);
            let task = commands
                .iter()
                .map(|args| {
                    args.iter()
                        .map(|a| shell_quote(a))
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect::<Vec<_>>()
                .join(" && ");
            pixi.push_str(&format!(
                "build = {{ cmd = {}, cwd = {} }}\n",
                quote(&task),
                quote(bitbake_dir)
            ));
            pixi.push_str("# BitBake must already be on PATH (or CIDE configured).\n");
        }
    }
    let mut files = vec![("conanfile.py", recipe), ("pixi.toml", pixi)];
    if !local.is_empty() {
        files.push((
            "build-wrapper.toml",
            format!("[conan]\nlocal_recipes = {}\n", list(local)),
        ));
    }
    Ok(files)
}

/// GLib is a collection of distinct pkg-config modules. An aggregate list
/// of libraries under "glib.pc" lets consumers silently resolve system GLib,
/// and omits the generated glibconfig.h include directory.
fn render_glib_components(recipe: &mut String) {
    recipe.push_str(r#"        self.cpp_info.set_property("pkg_config_name", "glib")
        # Version and tool variables come from the installed pinned sources,
        # not potentially stale CIDE metadata.
        pcdir = Path(self.package_folder) / "lib" / "pkgconfig"
        def component(name):
            info = self.cpp_info.components[name]
            info.set_property("pkg_config_name", name)
            lines = (pcdir / (name + ".pc")).read_text(encoding="utf-8").splitlines()
            version = next((line.partition(":")[2].strip() for line in lines if line.startswith("Version:")), None)
            if not version:
                raise ConanInvalidConfiguration(f"Missing pkg-config version for {name}")
            info.set_property("component_version", version)
            variables = {"datadir": "${prefix}/share"}
            for line in lines:
                if not line:
                    continue
                if ":" in line.partition("=")[0]:
                    break
                key, sep, value = line.partition("=")
                if sep and key not in ("prefix", "bindir", "datadir", "includedir", "libdir"):
                    variables[key] = value
            info.set_property("pkg_config_custom_content", variables)
            return info
"#);
    // Components mirror the public and private dependency edges of the
    // pinned GLib .pc files. Conan exposes private deps for static consumers
    // as well; package-level requirements remain the CIDE graph.
    struct Component<'a> {
        name: &'a str,
        libs: &'a [&'a str],
        includes: &'a [&'a str],
        requires: &'a [&'a str],
        system_libs: &'a [&'a str],
        export: bool,
    }
    let components = [
        Component {
            name: "glib-2.0",
            libs: &["glib-2.0"],
            includes: &["include/glib-2.0", "lib/glib-2.0/include"],
            requires: &["pcre2::pcre2"],
            system_libs: &["atomic", "m", "pthread"],
            export: false,
        },
        Component {
            name: "gobject-2.0",
            libs: &["gobject-2.0"],
            includes: &["include"],
            requires: &["glib-2.0", "libffi::libffi"],
            system_libs: &[],
            export: false,
        },
        Component {
            name: "gmodule-no-export-2.0",
            libs: &["gmodule-2.0"],
            includes: &["include"],
            requires: &["glib-2.0"],
            system_libs: &["dl", "pthread"],
            export: false,
        },
        Component {
            name: "gmodule-2.0",
            libs: &[],
            includes: &["include"],
            requires: &["gmodule-no-export-2.0"],
            system_libs: &[],
            export: true,
        },
        Component {
            name: "gmodule-export-2.0",
            libs: &[],
            includes: &["include"],
            requires: &["gmodule-no-export-2.0"],
            system_libs: &[],
            export: true,
        },
        Component {
            name: "gio-2.0",
            libs: &["gio-2.0"],
            includes: &["include"],
            requires: &[
                "glib-2.0",
                "gobject-2.0",
                "gmodule-no-export-2.0",
                "zlib::zlib",
            ],
            system_libs: &["dl", "resolv"],
            export: false,
        },
        Component {
            name: "gio-unix-2.0",
            libs: &[],
            includes: &["include/gio-unix-2.0"],
            requires: &["gobject-2.0", "gio-2.0"],
            system_libs: &[],
            export: false,
        },
        Component {
            name: "girepository-2.0",
            libs: &["girepository-2.0"],
            includes: &["include"],
            requires: &[
                "gobject-2.0",
                "glib-2.0",
                "gmodule-no-export-2.0",
                "gio-2.0",
                "libffi::libffi",
            ],
            system_libs: &["m"],
            export: false,
        },
        Component {
            name: "gthread-2.0",
            libs: &["gthread-2.0"],
            includes: &["include"],
            requires: &["glib-2.0"],
            system_libs: &["pthread"],
            export: false,
        },
    ];
    for component in components {
        let strings =
            |values: &[&str]| list(&values.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        recipe.push_str(&format!("        info = component({})\n        info.libs = {}\n        info.includedirs = {}\n        info.requires = {}\n        info.system_libs = {}\n",
            quote(component.name), strings(component.libs), strings(component.includes),
            strings(component.requires), strings(component.system_libs)));
        if component.export {
            recipe.push_str("        info.exelinkflags = [\"-Wl,--export-dynamic\"]\n        info.sharedlinkflags = [\"-Wl,--export-dynamic\"]\n");
        }
    }
}

fn render_make(recipe: &mut String, system: System, native: Option<&NativeRecipe>) {
    let default = MakePlan {
        configure_script: "configure".into(),
        configure_dir: ".".into(),
        build_dir: ".".into(),
        ..Default::default()
    };
    let plan = native.map(|p| &p.make).unwrap_or(&default);
    recipe.push_str("        AutotoolsDeps(self).generate()\n        toolchain = AutotoolsToolchain(self)\n        toolchain_env = toolchain.environment()\n");
    if native.is_some() {
        // Pixi's legacy ELF DT_RPATH takes precedence over the local
        // libtool test wrapper's LD_LIBRARY_PATH. Preserve the Pixi fallback
        // as RUNPATH instead of loading a different installed library.
        recipe.push_str(r#"        if str(self.settings.os) == "Linux" and "-Wl,--disable-new-dtags" in os.environ.get("LDFLAGS", ""):
            toolchain_env.append("LDFLAGS", ["-Wl,--enable-new-dtags"])
"#);
    }
    for (name, flags) in &plan.flags {
        recipe.push_str(&format!(
            "        toolchain_env.append({}, {})\n",
            quote(name),
            list(flags)
        ));
    }
    recipe.push_str("        toolchain.generate(env=toolchain_env)\n");
    recipe.push_str(
        r##"
    def _work(self):
"##,
    );
    if native.is_some_and(|p| p.cide_module.as_deref() == Some("crypt/openssl")) {
        recipe.push_str(
            r#"        # Conan create/install already copies the source into a disposable
        # package build directory. Do not copy multi-GB submodules a third
        # time; retain the immutable checkout for direct local conan build.
        source = Path(self.source_folder).resolve()
        if (self.package_folder is not None and not self.no_copy_source
                and source.is_relative_to(Path(self.build_folder).parent.resolve())
                and not source.is_relative_to(Path(self.recipe_folder).resolve())):
            return source
"#,
        );
    }
    recipe.push_str(r##"        return Path(self.build_folder) / "work"

    def _prepare_work(self):
        source = Path(self.source_folder).resolve()
        work = self._work()
        if work == source:
            return source
        if work.is_symlink():
            raise ConanInvalidConfiguration("Refusing symlinked work directory")
        if work.is_relative_to(source):
            excluded = work.relative_to(source).parts[0]
        else:
            excluded = None
        if work.exists():
            shutil.rmtree(work)
        work.parent.mkdir(parents=True, exist_ok=True)
        def ignore(directory, names):
            if Path(directory).resolve() == source and excluded is not None:
                return set(names).intersection({"build", "target", ".pixi", ".products", ".build-wrapper-cache", excluded})
            return set()
        shutil.copytree(source, work, symlinks=True, ignore=ignore)
        return work

    @staticmethod
    def _has_target(directory, target):
        for name in ("GNUmakefile", "makefile", "Makefile"):
            path = directory / name
            if not path.is_file():
                continue
            for line in path.read_text(encoding="utf-8", errors="replace").splitlines():
                if line.startswith("\t"):
                    continue
                lhs, sep, _ = line.split("#", 1)[0].partition(":")
                if sep and "=" not in lhs and target in lhs.split():
                    return True
            return False
        return False

    def _make(self, directory, target=None, install=False):
        args = ["make", f"-j{build_jobs(self)}"]
"##);
    if system == System::Make {
        recipe.push_str(
            r#"        # Only unconfigured Makefiles need explicit compiler overrides.
        # Autotools configure may wrap CC in libtool --mode=compile; replacing
        # it would create raw ELF objects with .lo suffixes.
        for var in ("CC", "CXX", "AR", "RANLIB"):
            if os.environ.get(var):
                args.append(f"{var}={os.environ[var]}")
"#,
        );
    }
    if native.is_some_and(|p| p.cide_module.as_deref() == Some("base/gengen")) {
        recipe.push_str("        if target in (\"check\", \"test\"):\n            args[1] = \"-j1\"  # tests share an ordered verbose.out log\n");
    }
    if system == System::Make {
        recipe.push_str(r#"        # Some Makefiles (e.g. http-parser) expose separate debug/fast
        # test flag hooks. Pixi/Conan release flags otherwise disable assert()
        # and conflict with the upstream -O0 debug test and -Werror.
        for filename in ("GNUmakefile", "makefile", "Makefile"):
            path = directory / filename
            if path.is_file():
                makefile = path.read_text(encoding="utf-8", errors="replace")
                for variable, flags in (("CPPFLAGS_DEBUG_EXTRA", "-UNDEBUG -U_FORTIFY_SOURCE"), ("CPPFLAGS_FAST_EXTRA", "-UNDEBUG")):
                    if f"$({variable})" in makefile:
                        args.append(f"{variable}={os.environ.get(variable, '')} {flags}")
                break
"#);
    }
    recipe.push_str(&format!("        args += {}\n", list(&plan.make_args)));
    if plan.ncurses_compat {
        recipe.push_str("        if str(self.settings.compiler) == \"gcc\":\n            args.append(\"CXXLIBS=-lstdc++\")\n");
    }
    if system == System::Make {
        recipe.push_str("        args += [\"PREFIX=/\", \"prefix=/\"]\n");
    }
    recipe.push_str(
        r#"        if install:
            args.append(f"DESTDIR={self.package_folder}")
        if target:
            args.append(target)
        self.run(shlex.join(args), cwd=str(directory))
"#,
    );
    if let Some(Source::Git {
        url,
        revision,
        local_mirror,
        ..
    }) = &plan.gnulib
    {
        recipe.push_str(&format!(
            r#"
    def _pinned_gnulib(self):
        target = Path(self.build_folder) / "projectsetup-gnulib"
        revision = {}
        url = {}
        fetch_from = url
"#,
            quote(revision),
            quote(url)
        ));
        if let Some(mirror) = local_mirror {
            recipe.push_str(&format!(r#"        mirrors = [(Path(self.recipe_folder) / {}).resolve()]
        for key in ("PROJECTSETUP_CIDE_ROOT", "PIXI_PROJECT_ROOT"):
            if os.environ.get(key):
                mirrors.append(Path(os.environ[key]) / "modules/base/gnulib")
        for mirror in mirrors:
            if (mirror / ".git").exists() and subprocess.run(["git", "-C", str(mirror), "cat-file", "-e", revision + "^{{commit}}"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0:
                fetch_from = str(mirror)
                break
"#, quote(mirror)));
        }
        recipe.push_str(r#"        if not target.exists():
            target.parent.mkdir(parents=True, exist_ok=True)
            with tempfile.TemporaryDirectory(prefix="gnulib-", dir=target.parent) as temp:
                checkout = Path(temp) / "source"
                subprocess.run(["git", "init", "--quiet", str(checkout)], check=True)
                subprocess.run(["git", "-C", str(checkout), "fetch", "--depth", "1", fetch_from, revision], check=True)
                subprocess.run(["git", "-C", str(checkout), "checkout", "--quiet", "--detach", revision], check=True)
                checkout.rename(target)
        actual = subprocess.check_output(["git", "-C", str(target), "rev-parse", "HEAD"], text=True).strip()
        if actual != revision or not (target / "gnulib-tool").is_file() or subprocess.run(["git", "-C", str(target), "diff", "--quiet", "HEAD", "--"]).returncode != 0:
            raise ConanInvalidConfiguration("Gnulib checkout is missing, modified, or not at the declared pin")
        return target
"#);
    }
    recipe.push_str("\n    def build(self):\n");
    if native.is_some() {
        recipe.push_str("        self._ensure_source()\n");
    }
    recipe.push_str("        work = self._prepare_work()\n");
    if native.is_some_and(|p| !p.overlays.is_empty()) {
        recipe.push_str("        self._apply_overlays(work)\n");
    }
    for patch in &plan.patches {
        if plan.fzy_patch_compat && patch.ends_with("/fzy.diff") {
            recipe.push_str(&format!(
                "        patch = Path(self.recipe_folder) / {}\n",
                quote(patch)
            ));
            recipe.push_str(r#"        args = ["git", "apply"]
        if subprocess.run(args + ["--check", str(patch)], cwd=work).returncode != 0:
            # The pinned 2025 upstream copyright changed an outer context
            # line in the CIDE patch. Require two unchanged context lines,
            # and never allow rejected or partially applied hunks.
            args.append("-C2")
            self.output.warning("CIDE fzy patch: checking two-line context against the pinned source")
            subprocess.run(args + ["--check", str(patch)], cwd=work, check=True)
        subprocess.run(args + [str(patch)], cwd=work, check=True)
"#);
        } else {
            recipe.push_str(&format!("        patch = Path(self.recipe_folder) / {}\n        subprocess.run([\"git\", \"apply\", \"--check\", str(patch)], cwd=work, check=True)\n        subprocess.run([\"git\", \"apply\", str(patch)], cwd=work, check=True)\n", quote(patch)));
        }
    }
    if system == System::Autotools {
        recipe.push_str(&format!(
            "        configure_dir = work / {}\n        script = configure_dir / {}\n",
            quote(&plan.configure_dir),
            quote(&plan.configure_script)
        ));
        if native.is_some_and(|p| p.cide_module.as_deref() == Some("ide/abook")) {
            recipe.push_str("        # Regenerate old Automake helper versions in the disposable source.\n        self.run(\"autoreconf -fi\", cwd=str(configure_dir))\n");
        }
        if let Some(bootstrap) = &plan.bootstrap {
            if bootstrap.starts_with("gnulib-") {
                let script = if bootstrap == "gnulib-autogen" {
                    "autogen.sh"
                } else {
                    "bootstrap"
                };
                let mut args = vec!["sh".to_owned(), script.to_owned()];
                if script == "bootstrap"
                    && native.is_some_and(|p| {
                        matches!(
                            p.cide_module.as_deref(),
                            Some("base/libidn2" | "base/libtasn1")
                        )
                    })
                {
                    // These pinned bootstraps otherwise try to switch the
                    // already verified CIDE gnulib checkout to another pin.
                    args.extend(["--no-git".into(), "--skip-po".into()]);
                }
                recipe.push_str(&format!("        if not script.is_file():\n            env = Environment()\n            env.define(\"GNULIB_SRCDIR\", str(self._pinned_gnulib()))\n            with env.vars(self).apply():\n                self.run(shlex.join({}), cwd=str(configure_dir))\n", list(&args)));
            } else {
                let args = if bootstrap == "autoconf" {
                    vec!["autoconf".to_owned()]
                } else {
                    vec!["autoreconf".to_owned(), "-fi".to_owned()]
                };
                recipe.push_str(&format!(
                "        if not script.is_file():\n            self.run(shlex.join({}), cwd=str(configure_dir))\n",
                list(&args)
            ));
            }
        } else {
            recipe.push_str("        if not script.is_file():\n            self.run(\"autoreconf -fi\", cwd=str(configure_dir))\n");
        }
        // Some configure scripts only work in-source; the source is a verified
        // disposable copy. No changes are made to the original Git checkout.
        recipe.push_str(&format!("        configure_args = {}\n        # Respect upstream configure's interpreter (BLIS uses Bash).\n        command = ([str(script)] if os.access(script, os.X_OK) else [\"sh\", str(script)]) + [\"--prefix=/\"] + configure_args\n", list(&plan.configure_args)));
        if plan.configure_dir != plan.build_dir {
            recipe.push_str(&format!("        directory = work / {}\n        directory.mkdir(parents=True, exist_ok=True)\n        self.run(shlex.join(command), cwd=str(directory))\n", quote(&plan.build_dir)));
        } else {
            recipe.push_str("        self.run(shlex.join(command), cwd=str(configure_dir))\n");
        }
    }
    recipe.push_str(&format!(
        "        directory = work / {}\n",
        quote(&plan.build_dir)
    ));
    recipe.push_str(
        r#"        self._make(directory)
        if can_run(self):
            for target in ("check", "test"):
                if self._has_target(directory, target):
                    with self._test_environment().apply():
                        self._make(directory, target)
                    break

    def package(self):
"#,
    );
    recipe.push_str(&format!(
        "        directory = self._work() / {}\n",
        quote(&plan.build_dir)
    ));
    let executable_paths: &[(&str, &str)] = match native.and_then(|p| p.cide_module.as_deref()) {
        Some("nlp/glove") => &[
            ("glove", "build/glove"),
            ("vocab_count", "build/vocab_count"),
            ("cooccur", "build/cooccur"),
            ("shuffle", "build/shuffle"),
        ],
        Some("nlp/word2vec") => &[
            ("word2vec", "word2vec"),
            ("word2phrase", "word2phrase"),
            ("distance", "distance"),
            ("word-analogy", "word-analogy"),
            ("compute-accuracy", "compute-accuracy"),
        ],
        _ => &[],
    };
    if !executable_paths.is_empty() {
        // These upstream Makefiles have no install target, and CIDE's install
        // hooks are unimplemented. Require each declared built executable.
        let files = executable_paths
            .iter()
            .map(|(name, path)| format!("({}, {})", quote(name), quote(path)))
            .collect::<Vec<_>>()
            .join(", ");
        recipe.push_str(&format!(
            r#"        bindir = Path(self.package_folder) / "bin"
        bindir.mkdir(parents=True, exist_ok=True)
        for name, path in [{}]:
            binary = directory / path
            if not binary.is_file() or not os.access(binary, os.X_OK):
                raise ConanInvalidConfiguration(f"Missing built executable: {{binary}}")
            shutil.copy2(binary, bindir / name)
"#,
            files
        ));
    } else {
        recipe.push_str("        self._make(directory, \"install\", install=True)\n");
    }
    if native.is_some_and(|p| p.cide_module.as_deref() == Some("math/gmp")) {
        recipe.push_str(
            r#"        # Libtool archives embed the staging prefix //lib and cannot
        # be relocated to Conan's package folder. Keep the actual .a/.so
        # libraries; downstream libtool must not follow the stale paths.
        for libdir in ("lib", "lib64"):
            for name in ("libgmp.la", "libgmpxx.la"):
                (Path(self.package_folder) / libdir / name).unlink(missing_ok=True)
"#,
        );
    }
    for (from, to) in &plan.install_links {
        recipe.push_str(&format!("        for libdir in (\"lib\", \"lib64\"):\n            base = Path(self.package_folder) / libdir\n            source = base / {}\n            target = base / {}\n            if source.is_file() and not target.exists() and not target.is_symlink():\n                target.symlink_to(source.name)\n", quote(from), quote(to)));
    }
}

fn pixi_version_constraint(s: &str) -> Option<String> {
    // Meson accepts `>= 1.3.0` while Pixi interprets that space as
    // part of a MatchSpec. Normalize each conjunct without joining
    // whitespace inside a numeric version or changing its bounds.
    let clauses = s
        .split(',')
        .map(|clause| {
            let clause = clause.trim();
            let (operator, version) = [">=", "<=", "!=", "==", ">", "<", "="]
                .into_iter()
                .find_map(|op| clause.strip_prefix(op).map(|version| (op, version)))
                .unwrap_or(("", clause));
            let version = version.trim();
            if !version
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            {
                return None;
            }
            Some(format!("{operator}{version}"))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(clauses.join(","))
}

fn bitbake_commands(options: &Options) -> Vec<Vec<String>> {
    vec![
        std::iter::once("bitbake".into())
            .chain(options.targets.iter().cloned())
            .collect(),
    ]
}

fn shell_quote(s: &str) -> String {
    // All generated target names are validated; quote even so.
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

/// The same pinned acquisition is used by `conan create` (source()) and
/// `conan build` (which does not call source()). Fetch into a temporary sibling
/// so interrupted acquisition never looks like a complete source tree.
fn native_source(recipe: &mut String, plan: &NativeRecipe) {
    let explicit_submodules = matches!(
        &plan.source,
        Source::Git {
            submodules: true,
            ..
        }
    );
    let detect_submodules = matches!(
        &plan.source,
        Source::Git {
            local_mirror: Some(_),
            submodules: false,
            ..
        }
    );
    let marker = match &plan.source {
        Source::Git { revision, .. } => revision,
        Source::Archive { sha256, .. } => sha256,
    };
    let mut build_files: Vec<String> = match plan.system {
        System::Cmake => vec![if plan.source_subdir.is_empty() {
            "CMakeLists.txt".into()
        } else {
            format!("{}/CMakeLists.txt", plan.source_subdir)
        }],
        System::Meson => vec!["meson.build".into()],
        System::Make => ["GNUmakefile", "makefile", "Makefile"]
            .iter()
            .map(|name| format!("{}/{}", plan.make.build_dir, name))
            .collect(),
        System::Autotools => [
            plan.make.configure_script.as_str(),
            "configure.ac",
            "configure.in",
        ]
        .iter()
        .map(|name| format!("{}/{}", plan.make.configure_dir, name))
        .collect(),
        System::Bitbake => unreachable!(),
    };
    if plan.overlays.iter().any(|(_, to)| {
        build_files
            .iter()
            .any(|file| file.trim_start_matches("./") == to)
    }) {
        // This build file is provided by the recipe overlay, not upstream.
        build_files.clear();
    }
    recipe.push_str("\n    def source(self):\n        self._ensure_source()\n\n    def _ensure_source(self):\n        target = Path(self.source_folder)\n        marker = target / \".projectsetup-source-id\"\n");
    recipe.push_str(&format!(
        "        source_id = {}\n        build_files = {}\n",
        quote(marker),
        list(&build_files)
    ));
    recipe.push_str("        if marker.is_file() and marker.read_text(encoding=\"utf-8\").strip() == source_id and (not build_files or any((target / f).is_file() for f in build_files)):\n");
    if matches!(&plan.source, Source::Git { .. }) {
        recipe.push_str(r#"            if not (target / ".git").exists():
                raise ConanInvalidConfiguration(f"Pinned Git source is missing its repository metadata in {target}; clean the build and retry")
            else:
                actual = subprocess.check_output(["git", "-C", str(target), "rev-parse", "HEAD"], text=True).strip()
                if actual != source_id:
                    raise ConanInvalidConfiguration(f"Source commit changed: {actual} != {source_id}; clean the build and retry")
                clean = subprocess.run(["git", "-C", str(target), "diff", "--quiet", "--no-ext-diff", "--ignore-submodules=none", "HEAD", "--"])
                if clean.returncode != 0:
                    raise ConanInvalidConfiguration(f"Pinned source has tracked changes in {target}; clean the build and retry")
"#);
        if plan.cide_module.as_deref() == Some("base/libdb") {
            // Berkeley DB stores CRLF blobs even though its attributes ask
            // Git to normalize them. git diff flags those pristine files.
            // Compare raw blob IDs and modes; never ignore actual edits.
            let old = "                if clean.returncode != 0:\n";
            let new = "                if clean.returncode != 0 and not self._exact_tracked_blobs(target):\n";
            if let Some(pos) = recipe.rfind(old) {
                recipe.replace_range(pos..pos + old.len(), new);
            }
        }
        if explicit_submodules {
            recipe.push_str("                self._verify_submodules(target)\n");
        } else if detect_submodules {
            recipe.push_str("                if (target / \".gitmodules\").is_file():\n                    self._verify_submodules(target)\n");
        }
    }
    recipe.push_str(r#"            return
        if target.exists() and any(target.iterdir()):
            raise ConanInvalidConfiguration(f"Unexpected or incomplete source directory {target}; clean the build and retry")
        target.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix="projectsetup-", dir=target.parent) as temp:
            checkout = Path(temp) / "source"
            checkout.mkdir()
"#);
    match &plan.source {
        Source::Git {
            url,
            revision,
            submodules,
            local_mirror,
        } => {
            recipe.push_str(&format!(
                "            url = {}\n            revision = {}\n            fetch_from = url\n",
                quote(url),
                quote(revision)
            ));
            if let Some(mirror) = local_mirror {
                recipe.push_str(&format!(
                    "            mirrors = [(Path(self.recipe_folder) / {}).resolve()]\n",
                    quote(mirror)
                ));
                if let Some(module) = &plan.cide_module {
                    let module = module.split('/').take(2).collect::<Vec<_>>().join("/");
                    recipe.push_str(&format!(
                        "            for key in (\"PROJECTSETUP_CIDE_ROOT\", \"PIXI_PROJECT_ROOT\"):\n                if os.environ.get(key):\n                    mirrors.append(Path(os.environ[key]) / {})\n",
                        quote(&format!("modules/{module}"))
                    ));
                }
                recipe.push_str(r#"            for mirror in mirrors:
                if mirror.is_dir() and (mirror / ".git").exists():
                    available = subprocess.run(["git", "-C", str(mirror), "cat-file", "-e", revision + "^{commit}"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                    if available.returncode == 0:
                        fetch_from = str(mirror)
                        break
"#);
            }
            recipe.push_str(
                r#"            subprocess.run(["git", "init", "--quiet", str(checkout)], check=True)
            subprocess.run(["git", "-C", str(checkout), "remote", "add", "origin", url], check=True)
"#,
            );
            if plan.git_describe {
                // Opus' mandatory version script uses git describe HEAD.
                // Fetch history and tags for the exact revision, not branch HEAD.
                recipe.push_str(r#"            subprocess.run(["git", "-C", str(checkout), "fetch", "--depth", "128", "--tags", fetch_from, revision], check=True)
"#);
            } else if let Some(alternate) = match url.as_str() {
                "https://anongit.freedesktop.org/git/cairo.git" => {
                    Some("https://gitlab.freedesktop.org/cairo/cairo.git")
                }
                "https://anongit.freedesktop.org/git/pixman.git" => {
                    Some("https://gitlab.freedesktop.org/pixman/pixman.git")
                }
                _ => None,
            } {
                // Both projects moved to the official freedesktop GitLab.
                // Never fall back to another revision or an unverified mirror.
                recipe.push_str(&format!(
                    "            command = [\"git\", \"-C\", str(checkout), \"fetch\", \"--depth\", \"1\"]\n            if fetch_from == url and subprocess.run(command + [url, revision]).returncode != 0:\n                subprocess.run(command + [{}, revision], check=True)\n            elif fetch_from != url:\n                subprocess.run(command + [fetch_from, revision], check=True)\n",
                    quote(alternate)
                ));
            } else {
                recipe.push_str(r#"            subprocess.run(["git", "-C", str(checkout), "fetch", "--depth", "1", fetch_from, revision], check=True)
"#);
            }
            recipe.push_str(r#"            subprocess.run(["git", "-C", str(checkout), "checkout", "--quiet", "--detach", revision], check=True)
            actual = subprocess.check_output(["git", "-C", str(checkout), "rev-parse", "HEAD"], text=True).strip()
            if actual != revision:
                raise ConanInvalidConfiguration(f"Source commit mismatch: {actual} != {revision}")
"#);
            if plan.git_describe {
                recipe.push_str(r#"            for depth in ("512", "2048"):
                if subprocess.run(["git", "-C", str(checkout), "describe", "HEAD"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0:
                    break
                subprocess.run(["git", "-C", str(checkout), "fetch", "--deepen", depth, "--tags", fetch_from, revision], check=True)
            subprocess.run(["git", "-C", str(checkout), "describe", "HEAD"], check=True)
"#);
            }
            if plan.git_describe {
                // Opus' pinned autogen.sh declares the SHA256 of its model
                // archive. Fetch that exact archive without running autoreconf
                // or an unverified download from a moving model URL.
                recipe.push_str(r#"            import re
            autogen = (checkout / "autogen.sh").read_text(encoding="utf-8")
            model = re.search(r'dnn/download_model\.sh\s+"([0-9a-f]{64})"', autogen)
            if model:
                checksum = model.group(1)
                get(self, f"https://media.xiph.org/opus/models/opus_data-{checksum}.tar.gz", sha256=checksum, destination=str(checkout), strip_root=False)
"#);
            }
            if *submodules {
                recipe.push_str("            subprocess.run([\"git\", \"-C\", str(checkout), \"submodule\", \"update\", \"--init\", \"--recursive\", \"--checkout\", \"--depth\", \"1\"], check=True)\n            self._verify_submodules(checkout)\n");
            } else if detect_submodules {
                recipe.push_str("            if (checkout / \".gitmodules\").is_file():\n                subprocess.run([\"git\", \"-C\", str(checkout), \"submodule\", \"update\", \"--init\", \"--recursive\", \"--checkout\", \"--depth\", \"1\"], check=True)\n                self._verify_submodules(checkout)\n");
            }
        }
        Source::Archive { url, sha256 } => {
            recipe.push_str(&format!("            get(self, {}, sha256={}, destination=str(checkout), strip_root=True)\n", quote(url), quote(sha256)));
        }
    }
    recipe.push_str(r#"            if build_files and not any((checkout / f).is_file() for f in build_files):
                raise ConanInvalidConfiguration(f"Pinned source has none of {build_files}; review recipe source layout")
            (checkout / ".projectsetup-source-id").write_text(source_id + "\n", encoding="utf-8")
            if target.exists():
                target.rmdir()
            checkout.rename(target)
"#);
    if plan.cide_module.as_deref() == Some("base/libdb") {
        recipe.push_str(r#"
    @staticmethod
    def _exact_tracked_blobs(root):
        import stat
        git = ["git", "-C", str(root), "--literal-pathspecs"]
        changed = subprocess.check_output(git + ["diff", "--name-only", "-z", "--ignore-submodules=none", "HEAD", "--"])
        if not changed:
            return False
        for raw in changed.split(b"\0"):
            if not raw:
                continue
            name = os.fsdecode(raw)
            path = root / name
            if path.is_symlink() or not path.is_file() or not path.resolve().is_relative_to(root.resolve()):
                return False
            entry = subprocess.check_output(git + ["ls-tree", "-z", "HEAD", "--", name]).rstrip(b"\0")
            fields = entry.partition(b"\t")[0].split()
            if len(fields) != 3 or fields[1] != b"blob":
                return False
            mode = b"100755" if path.stat().st_mode & stat.S_IXUSR else b"100644"
            if fields[0] != mode:
                return False
            actual = subprocess.check_output(git + ["hash-object", "--no-filters", "--", name]).strip()
            if actual != fields[2]:
                return False
        return True
"#);
    }
    if explicit_submodules || detect_submodules {
        recipe.push_str(r#"
    @staticmethod
    def _verify_submodules(checkout):
        # The superproject's gitlinks, not submodule branch heads, select
        # the recursive source revisions. Reject changed or missing pins.
        status = subprocess.check_output(
            ["git", "-C", str(checkout), "submodule", "status", "--recursive"], text=True
        )
        if any(not line.startswith(" ") for line in status.splitlines()):
            raise ConanInvalidConfiguration(
                f"Uninitialized, conflicting or changed Git submodule in {checkout}; clean the build and retry"
            )
"#);
    }
}
