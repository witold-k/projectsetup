use crate::{
    Options, Result,
    inspect::{Metadata, System},
    native_recipe::{NativeRecipe, Source},
};
use std::collections::BTreeSet;
use std::path::Path;

// Common subset of Python and TOML basic string syntax.
fn quote(value: &str) -> String {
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

fn list<'a>(values: impl IntoIterator<Item = &'a String>) -> String {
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
        recipe.push_str(if system == System::Meson {
            "from conan.tools.meson import Meson, MesonToolchain\n"
        } else {
            "from conan.tools.cmake import CMake, CMakeDeps, CMakeToolchain\n"
        });
        if native.is_some() {
            recipe.push_str("import tempfile\nfrom conan.tools.files import collect_libs, get\n");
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
        let folder = if system == System::Meson {
            "meson"
        } else {
            "cmake"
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
            recipe.push_str(
                r#"
    def _test_environment(self):
        # A legacy Conan recipe may not declare whether its libraries are
        # shared. Ensure tests load native host dependencies (also transitive
        # ones), rather than silently falling back to system libraries.
        env = Environment()
        if str(self.settings.os) == "Linux":
            libdirs = []
            for dep in self.dependencies.host.values():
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
            recipe.push_str("        meson = Meson(self)\n        meson.configure()\n        meson.build()\n        if can_run(self):\n");
            if native.is_some() {
                recipe.push_str("            with self._test_environment().apply():\n                meson.test()\n");
            } else {
                recipe.push_str("            meson.test()\n");
            }
            recipe.push_str("\n    def package(self):\n        Meson(self).install()\n");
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
                    recipe.push_str(&format!(
                        "        toolchain.variables[{}] = {}\n",
                        quote(key),
                        native_option(value)
                    ));
                }
            }
            recipe.push_str(GCC_COVERAGE);
            recipe.push_str("        toolchain.generate()\n");
            recipe.push_str(GCC_COVERAGE_HELPER);
            recipe.push_str("\n    def build(self):\n");
            if native.is_some() {
                recipe.push_str("        self._ensure_source()\n");
            }
            recipe.push_str("        cmake = CMake(self)\n        cmake.configure()\n        cmake.build()\n        if can_run(self):\n");
            if native.is_some() {
                recipe.push_str("            with self._test_environment().apply():\n                cmake.test()\n");
            } else {
                recipe.push_str("            cmake.test()\n");
            }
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
        recipe.push_str(&format!(
            "        self.cpp_info.set_property(\"pkg_config_name\", {})\n",
            quote(meta.pkg_config_name.as_deref().unwrap_or(name))
        ));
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
        if !libs.is_empty() {
            recipe.push_str(&format!("        self.cpp_info.libs = {}\n", list(&libs)));
        } else if native.is_some() {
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
        recipe.push_str(&format!(r#"        # Recover literal public defines from the installed pkg-config metadata.
        pc_files = list(Path(self.package_folder).rglob({}))
        if len(pc_files) == 1:
            for line in pc_files[0].read_text(encoding="utf-8").splitlines():
                if line.startswith("Cflags:"):
                    for flag in shlex.split(line.partition(":")[2]):
                        if flag.startswith("-D") and len(flag) > 2 and "$" not in flag and flag[2:] not in self.cpp_info.defines:
                            self.cpp_info.defines.append(flag[2:])
"#, quote(&format!("{}.pc", meta.pkg_config_name.as_deref().unwrap_or(name)))));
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
        System::Meson | System::Cmake => {
            pixi.push_str(
                "gcc_linux-64 = \"*\"\ngxx_linux-64 = \"*\"\nninja = \"*\"\npkg-config = \"*\"\n",
            );
            if native.is_some() {
                pixi.push_str("git = \"*\"\n");
            } else {
                pixi.push_str("just = \"*\"\n");
            }
            let extra_tools: BTreeSet<_> = meta
                .pixi_build_tools
                .iter()
                .map(|tool| tool.strip_suffix("-native").unwrap_or(tool))
                .collect();
            for tool in extra_tools {
                if tool == "cmake" && system != System::Cmake
                    || tool == "meson" && system != System::Meson
                {
                    pixi.push_str(&format!("{tool} = \"*\"\n"));
                }
            }
            if system == System::Meson {
                let spec = meta
                    .meson_version
                    .as_deref()
                    .filter(|v| valid_constraint(v))
                    .unwrap_or(">=0.64");
                pixi.push_str(&format!("meson = {}\n", quote(spec)));
            } else {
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

fn valid_constraint(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_digit() || matches!(b, b'.' | b'<' | b'>' | b'=' | b',' | b' ' | b'!')
        })
        && s.bytes().any(|b| b.is_ascii_digit())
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
    let (marker, build_file) = (
        match &plan.source {
            Source::Git { revision, .. } => revision,
            Source::Archive { sha256, .. } => sha256,
        },
        if plan.system == System::Cmake {
            "CMakeLists.txt"
        } else {
            "meson.build"
        },
    );
    recipe.push_str("\n    def source(self):\n        self._ensure_source()\n\n    def _ensure_source(self):\n        target = Path(self.source_folder)\n        marker = target / \".projectsetup-source-id\"\n");
    recipe.push_str(&format!(
        "        source_id = {}\n        build_file = {}\n",
        quote(marker),
        quote(build_file)
    ));
    recipe.push_str("        if marker.is_file() and marker.read_text(encoding=\"utf-8\").strip() == source_id and (target / build_file).is_file():\n");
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
        if matches!(
            &plan.source,
            Source::Git {
                submodules: true,
                ..
            }
        ) {
            recipe.push_str(
                r#"                self._verify_submodules(target)
"#,
            );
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
                    "            mirror = (Path(self.recipe_folder) / {}).resolve()\n",
                    quote(mirror)
                ));
                recipe.push_str(r#"            if mirror.is_dir() and (mirror / ".git").exists():
                available = subprocess.run(["git", "-C", str(mirror), "cat-file", "-e", revision + "^{commit}"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                if available.returncode == 0:
                    fetch_from = str(mirror)
"#);
            }
            recipe.push_str(r#"            subprocess.run(["git", "init", "--quiet", str(checkout)], check=True)
            subprocess.run(["git", "-C", str(checkout), "remote", "add", "origin", url], check=True)
            subprocess.run(["git", "-C", str(checkout), "fetch", "--depth", "1", fetch_from, revision], check=True)
            subprocess.run(["git", "-C", str(checkout), "checkout", "--quiet", "--detach", revision], check=True)
            actual = subprocess.check_output(["git", "-C", str(checkout), "rev-parse", "HEAD"], text=True).strip()
            if actual != revision:
                raise ConanInvalidConfiguration(f"Source commit mismatch: {actual} != {revision}")
"#);
            if *submodules {
                recipe.push_str("            subprocess.run([\"git\", \"-C\", str(checkout), \"submodule\", \"update\", \"--init\", \"--recursive\", \"--checkout\"], check=True)\n            self._verify_submodules(checkout)\n");
            }
        }
        Source::Archive { url, sha256 } => {
            recipe.push_str(&format!("            get(self, {}, sha256={}, destination=str(checkout), strip_root=True)\n", quote(url), quote(sha256)));
        }
    }
    recipe.push_str(r#"            if not (checkout / build_file).is_file():
                raise ConanInvalidConfiguration(f"Pinned source has no {build_file} at its root; review recipe source layout")
            (checkout / ".projectsetup-source-id").write_text(source_id + "\n", encoding="utf-8")
            if target.exists():
                target.rmdir()
            checkout.rename(target)
"#);
    if matches!(
        &plan.source,
        Source::Git {
            submodules: true,
            ..
        }
    ) {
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
