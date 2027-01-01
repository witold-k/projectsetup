use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "projectsetup-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn put(&self, path: &str, data: &str) {
        let file = self.0.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data).unwrap();
    }
    fn get(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap()
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_projectsetup"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .unwrap()
    }
    fn success(&self, args: &[&str]) -> Output {
        let result = self.run(args);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        result
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn meson_libdir_style_local_recipe_and_nested_library() {
    let f = Fixture::new();
    f.put("meson.build", "project('libdir', 'c', version: '1.0.0', license: 'Apache-2.0', meson_version: '>=0.64')\n# dependency('fake')\nalloc_dep = dependency('liballoc', method: 'pkg-config')\nsubdir('src/libdir')\n");
    f.put(
        "src/libdir/meson.build",
        "static_library('dir-static', 'Dir.c', install: true)\n",
    );
    f.put(
        "conan-recipes/liballoc/conanfile.py",
        "class LiballocConan:\n    name = 'liballoc'\n    version = '1.0.0'\n",
    );
    f.success(&["--local-recipe", "conan-recipes/liballoc"]);
    let recipe = f.get("conanfile.py");
    assert!(recipe.contains("self.requires(\"liballoc/1.0.0\")"));
    assert!(recipe.contains("self.cpp_info.libs = [\"dir-static\"]"));
    assert!(recipe.contains("MesonToolchain(self).generate()"));
    assert!(recipe.contains("self.folders.build = \"meson\""));
    assert!(!recipe.contains("fake"));
    assert!(f.get("pixi.toml").contains("meson = \">=0.64\""));
    assert_eq!(
        f.get("build-wrapper.toml"),
        "[conan]\nlocal_recipes = [\"conan-recipes/liballoc\"]\n"
    );
}

#[test]
fn meson_version_constraints_are_valid_pixi_specs() {
    let f = Fixture::new();
    f.put(
        "meson.build",
        "project('demo', 'c', version: '1.0.0', meson_version: ' >= 1.3.0, < 2.0 ')\n",
    );
    f.success(&[]);
    let manifest: toml::Table = toml::from_str(&f.get("pixi.toml")).unwrap();
    assert_eq!(
        manifest["dependencies"]["meson"].as_str(),
        Some(">=1.3.0,<2.0")
    );
}

#[test]
fn cmake_find_package_and_pkg_config_with_aliases() {
    let f = Fixture::new();
    f.put(
        "CMakeLists.txt",
        r#"
cmake_minimum_required(VERSION 3.20)
project(example VERSION 2.3.4 LANGUAGES C CXX)
#[=[ find_package(Fake REQUIRED) ]=]
find_package(OpenSSL REQUIRED)
pkg_check_modules(FOO REQUIRED libcurl>=7.0)
add_subdirectory(src)
"#,
    );
    f.put(
        "src/CMakeLists.txt",
        "add_library(example STATIC main.c)\ninstall(TARGETS example DESTINATION lib)\n",
    );
    f.success(&[
        "--require",
        "OpenSSL=openssl/3.2.1",
        "--require",
        "libcurl=libcurl/8.9.0",
    ]);
    let recipe = f.get("conanfile.py");
    assert!(recipe.contains("version = \"2.3.4\""));
    assert!(recipe.contains("CMakeDeps(self).generate()"));
    assert!(recipe.contains("self.cpp_info.libs = [\"example\"]"));
    assert!(recipe.contains("self.requires(\"openssl/3.2.1\")"));
    assert!(recipe.contains("self.requires(\"libcurl/8.9.0\")"));
    assert!(!recipe.contains("Fake"));
    assert!(!f.0.join("build-wrapper.toml").exists());
    assert!(f.get("pixi.toml").contains("cmake = \">=3.20\""));
}

#[test]
fn legacy_cmake_find_package_resolves_neighbor_component_and_config_alias() {
    let f = Fixture::new();
    f.put(
        "libenv/CMakeLists.txt",
        "cmake_minimum_required(VERSION 3.20)\nproject(libdir)\nadd_subdirectory(src)\ninstall(TARGETS env DESTINATION lib)\ninstall(TARGETS env-static DESTINATION lib)\n",
    );
    f.put("libenv/src/CMakeLists.txt", "find_package(Alloc REQUIRED)\nadd_library(env SHARED Env.c)\nadd_library(env-static STATIC Env.c)\ntarget_link_libraries(env PRIVATE Alloc::alloc-static alloc-static)\n");
    f.put("liballoc/conanfile.py", r#"class LiballocConan:
    name = "liballoc"
    version = "1.0.0"
    def package_info(self):
        self.cpp_info.set_property("cmake_file_name", "liballoc")
        self.cpp_info.set_property("cmake_target_name", "liballoc::liballoc")
        self.cpp_info.components["alloc"].libs = ["alloc-static"]
        self.cpp_info.components["alloc"].set_property("cmake_target_name", "liballoc::alloc")
        self.cpp_info.components["container"].libs = ["container-static"]
        self.cpp_info.components["container"].set_property("cmake_target_name", "liballoc::container")
"#);
    // A lib prefix without matching component metadata is not evidence.
    f.put(
        "libother/conanfile.py",
        "class Other:\n    name = 'libother'\n    version = '2.0'\n",
    );
    let output = f.success(&["libenv"]);
    let recipe = f.get("libenv/conanfile.py");
    assert!(recipe.contains("name = \"libdir\""));
    assert!(recipe.contains("self.requires(\"liballoc/1.0.0\")"));
    assert!(recipe.contains("deps.set_property(\"liballoc\", \"cmake_file_name\", \"Alloc\")"));
    assert!(recipe.contains("deps.set_property(\"liballoc::alloc\", \"cmake_target_aliases\", [\"Alloc::alloc-static\", \"alloc-static\"])"));
    assert!(!recipe.contains("Unmapped dependency: Alloc"));
    assert!(recipe.contains("self.cpp_info.libs = [\"env\", \"env-static\"]"));
    assert!(!f.0.join("libenv/build-wrapper.toml").exists());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("CMake declares project(libdir) but the directory is libenv"));
    assert!(stderr.contains("build/export dependency separately"));
    assert!(stderr.contains("both env and env-static are installed"));
    // Explicit overrides don't modify the user's CMakeLists.txt.
    f.success(&[
        "libenv",
        "--force",
        "--name",
        "libenv",
        "--version",
        "1.0.0",
    ]);
    assert!(f.get("libenv/conanfile.py").contains("name = \"libenv\""));
    assert!(f.get("libenv/CMakeLists.txt").contains("project(libdir)"));
    assert!(
        f.get("libenv/conanfile.py")
            .contains("\"pkg_config_name\", \"libenv\"")
    );
}

#[test]
fn cmake_file_name_alias_discovered_from_unrelated_checkout_name() {
    let f = Fixture::new();
    f.put("widget/CMakeLists.txt", "project(widget VERSION 1.0)\nfind_package(External REQUIRED)\nfind_package(other REQUIRED)\n");
    f.put(
        "odd-checkout/conanfile.py",
        r#"class Dep:
    name = "dependency"
    version = "2.5"
    def package_info(self):
        self.cpp_info.set_property("cmake_file_name", "External")
"#,
    );
    f.put(
        "libother/conanfile.py",
        "class Other:\n    name = 'libother'\n    version = '2.0'\n",
    );
    f.success(&["widget"]);
    let recipe = f.get("widget/conanfile.py");
    assert!(recipe.contains("self.requires(\"dependency/2.5\")"));
    assert!(recipe.contains("Unmapped dependency: other"));
}

#[test]
fn yocto_depends_assignments_and_cide_python() {
    let f = Fixture::new();
    f.put(
        "widget_2.1.bb",
        r#"
SUMMARY = "example"
LICENSE = "MIT"
DEPENDS:append = " libffi"
DEPENDS = "zlib obsolete"
DEPENDS += "openssl \
  libxml2"
DEPENDS:remove = "obsolete"
DEPENDS:append:machine = "machine-only"
DEPENDS += "${VARIABLE}"
inherit simplemeson encapsulate
SRC_URI = "git://example.org/widget.git;protocol=https"
SRCREV = "0123456789abcdef0123456789abcdef01234567"
python () {
    from bbdepend import BBDepend as BD
    BD.depends(d, "meson pcre2")
}
# DEPENDS += "commented"
"#,
    );
    f.success(&["--system", "bitbake", "--recipe", "widget_2.1.bb"]);
    let recipe = f.get("conanfile.py");
    for name in ["zlib", "libffi", "openssl", "libxml2", "pcre2"] {
        assert!(
            recipe.contains(&format!("Unmapped dependency: {name} "))
                || recipe.contains(&format!("self.requires(\"{name}/")),
            "{name} missing:\n{recipe}"
        );
    }
    for name in ["obsolete", "machine-only", "VARIABLE", "commented"] {
        assert!(!recipe.contains(&format!("Unmapped dependency: {name} ")));
    }
    assert!(recipe.contains("name = \"widget\""));
    assert!(recipe.contains("version = \"2.1\""));
    assert!(recipe.contains("MesonToolchain(self)"));
    assert!(recipe.contains("https://example.org/widget.git"));
    assert!(recipe.contains("BitBake build tool provided by Pixi: meson"));
    assert!(f.get("pixi.toml").contains("build = \"build-wrapper\""));
    assert!(!recipe.contains("subprocess.run([\"bitbake\""));
}

#[test]
fn bitbake_metadata_can_supply_native_conan_requirements() {
    let f = Fixture::new();
    f.put("meson.build", "project('widget', 'c')\n");
    f.put("widget_1.2.bb", "DEPENDS = \"zlib cmake-native\"\n");
    f.success(&[
        "--recipe",
        "widget_1.2.bb",
        "--require",
        "zlib/1.3.1",
        "--tool-require",
        "cmake-native=cmake/3.30.0",
    ]);
    let recipe = f.get("conanfile.py");
    assert!(recipe.contains("version = \"1.2\""));
    assert!(recipe.contains("self.requires(\"zlib/1.3.1\")"));
    assert!(recipe.contains("self.tool_requires(\"cmake/3.30.0\")"));
    assert!(recipe.contains("MesonToolchain"));
}

#[test]
fn cide_root_requires_one_recipe_and_never_uses_justfile() {
    let f = Fixture::new();
    f.put("Justfile", "build:\n    exit 1\n");
    f.put("modules/base.modules", r#"[{"dir":"glib","url":"https://example.org/glib.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567","sm":false}]"#);
    f.put(
        "meta-layer/meta-cide/recipes-base/glib/glib.bb",
        "MODULE = \"base/glib\"\ninherit simplemeson\n",
    );
    assert!(!f.run(&[]).status.success());
    assert!(!f.0.join("conanfile.py").exists());
    f.success(&["--bitbake-target", "glib"]);
    let recipe = f.get("conanfile.py");
    assert!(recipe.contains("MesonToolchain(self)"));
    assert!(!recipe.contains("subprocess.run([\"just\""));
    assert!(f.get("pixi.toml").contains("build = \"build-wrapper\""));
}

#[test]
fn ambiguity_dry_run_and_existing_files() {
    let f = Fixture::new();
    f.put("meson.build", "project('example', 'c')\n");
    f.put("CMakeLists.txt", "project(example)\n");
    assert!(!f.run(&[]).status.success());
    f.success(&["--system", "meson", "--dry-run"]);
    assert!(!f.0.join("conanfile.py").exists());
    f.put("pixi.toml", "# user config");
    assert!(!f.run(&["--system", "meson"]).status.success());
    assert!(!f.0.join("conanfile.py").exists());
    assert_eq!(f.get("pixi.toml"), "# user config");
    f.success(&["--system", "meson", "--force"]);
    assert_ne!(f.get("pixi.toml"), "# user config");
}

#[test]
fn literal_depend_singular_and_missing_local_recipe() {
    let f = Fixture::new();
    f.put("widget.bb", "DEPEND = \"zlib\"\n");
    f.success(&["--system", "bitbake", "--recipe", "widget.bb"]);
    assert!(
        f.get("conanfile.py")
            .contains("BitBake build dependency: zlib")
    );
    let f = Fixture::new();
    f.put("meson.build", "project('example', 'c')\n");
    assert!(!f.run(&["--local-recipe", "missing"]).status.success());
    assert!(!f.0.join("conanfile.py").exists());
}

#[test]
fn existing_conan_requirements_choose_native_backend_and_preserve_components() {
    let f = Fixture::new();
    f.put(
        "meson.build",
        "project('widget', 'c')\ndependency('liballoc')\n",
    );
    f.put("CMakeLists.txt", "project(widget)\n");
    f.put(
        "conanfile.py",
        r#"
from conan import ConanFile
from conan.tools.meson import MesonToolchain
class Widget(ConanFile):
    name = "widget"
    version = "2.7.1"
    def requirements(self):
        self.requires("liballoc/1.0.0")
        if self.options.feature:
            self.requires("conditional-dep/1.2")
    def package_info(self):
        self.cpp_info.set_property("pkg_config_name", "widget-api")
        self.cpp_info.requires = ["liballoc::alloc"]
        self.cpp_info.defines = ["WIDGET_STATIC=1"]
"#,
    );
    f.success(&["--force"]);
    let recipe = f.get("conanfile.py");
    assert!(recipe.contains("version = \"2.7.1\""));
    assert!(recipe.contains("self.requires(\"liballoc/1.0.0\")"));
    assert!(recipe.contains("self.cpp_info.requires = [\"liballoc::alloc\"]"));
    assert!(recipe.contains("self.cpp_info.defines = [\"WIDGET_STATIC=1\"]"));
    assert!(recipe.contains("pkg_config_name\", \"widget-api\""));
    assert!(!recipe.contains("conditional-dep"));
}

#[test]
fn auto_local_recipes_export_only_needed_dependencies_in_order() {
    let f = Fixture::new();
    f.put(
        "meson.build",
        "project('widget', 'c')\ndependency('dep-a')\n",
    );
    f.put(
        "conan-recipes/a/conanfile.py",
        "class A:\n    name = 'dep-a'\n    version = '2.0'\n    requires = 'dep-b/1.0'\n",
    );
    f.put(
        "conan-recipes/b/conanfile.py",
        "class B:\n    name = 'dep-b'\n    version = '1.0'\n",
    );
    f.put(
        "conan-recipes/unrelated/conanfile.py",
        "class C:\n    name = 'unrelated'\n    version = '3.0'\n",
    );
    f.success(&[]);
    assert!(
        f.get("conanfile.py")
            .contains("self.requires(\"dep-a/2.0\")")
    );
    assert_eq!(
        f.get("build-wrapper.toml"),
        "[conan]\nlocal_recipes = [\"conan-recipes/b\", \"conan-recipes/a\"]\n"
    );
}

#[test]
fn ambiguous_local_versions_are_not_guessed() {
    let f = Fixture::new();
    f.put(
        "meson.build",
        "project('widget', 'c')\ndependency('ambiguous-dependency')\n",
    );
    f.put(
        "conan-recipes/one/conanfile.py",
        "class A:\n    name = 'ambiguous-dependency'\n    version = '1.0'\n",
    );
    f.put(
        "conan-recipes/two/conanfile.py",
        "class B:\n    name = 'ambiguous-dependency'\n    version = '2.0'\n",
    );
    let output = f.success(&[]);
    assert!(String::from_utf8_lossy(&output.stderr).contains("ambiguous local Conan references"));
    assert!(
        f.get("conanfile.py")
            .contains("Unmapped dependency: ambiguous-dependency")
    );
    assert!(!f.0.join("build-wrapper.toml").exists());
    f.success(&["--force", "--require", "ambiguous-dependency/2.0"]);
    assert!(f.get("build-wrapper.toml").contains("conan-recipes/two"));
}

#[test]
fn adjacent_recipe_provides_version_without_outside_export() {
    let f = Fixture::new();
    f.put(
        "widget/meson.build",
        "project('widget', 'c')\ndependency('dep-neighbor')\n",
    );
    f.put(
        "dep-neighbor/conanfile.py",
        "class Dep:\n    name = 'dep-neighbor'\n    version = '1.5'\n",
    );
    f.success(&["widget"]);
    assert!(
        f.get("widget/conanfile.py")
            .contains("self.requires(\"dep-neighbor/1.5\")")
    );
    assert!(!f.0.join("widget/build-wrapper.toml").exists());
}

#[test]
fn conan_text_and_matching_bitbake_recipe_automatically_read() {
    let f = Fixture::new();
    f.put("meson.build", "project('widget', 'c')\n");
    f.put("recipes/widget_2.1.bb", "DEPENDS = \"zlib cmake-native\"\n");
    f.put(
        "conanfile.txt",
        "[requires]\nzlib/1.3.1\n[tool_requires]\ncmake/3.30.0\n",
    );
    f.success(&[]);
    let recipe = f.get("conanfile.py");
    assert!(recipe.contains("version = \"2.1\""));
    assert!(recipe.contains("self.requires(\"zlib/1.3.1\")"));
    assert!(recipe.contains("self.tool_requires(\"cmake/3.30.0\")"));
}

#[test]
fn cide_recipe_path_detects_module_source_and_native_dependencies() {
    let f = Fixture::new();
    f.put("modules/base.modules", r#"[{"dir":"glib","url":"https://example.org/glib.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567","sm":true}]"#);
    let dir = "meta-layer/meta-cide/recipes-base/glib";
    f.put(&format!("{dir}/glib.bb"), "MODULE = \"base/glib\"\ninherit simplemeson\npython () {\n    BD.depends(d, \"meson pcre2 zlib libffi\")\n}\npython do_patch() {\n    pass\n}\nMESON_OPTIONS = \"-Dcustom_option=true\"\n");
    // Existing generated CIDE recipe for a dependency in another category.
    f.put(
        "meta-layer/meta-cide/recipes-compress/zlib/zlib.bb",
        "inherit simplecmake\n",
    );
    f.put(
        "meta-layer/meta-cide/recipes-compress/zlib/conanfile.py",
        "class Dep:\n    name = 'zlib'\n    version = '1.3.2'\n",
    );
    let output = f.success(&[
        &format!("{dir}/glib.bb"),
        "--require",
        "pcre2/10.46",
        "--require",
        "libffi/3.5.2",
    ]);
    let recipe = f.get(&format!("{dir}/conanfile.py"));
    assert!(recipe.contains("MesonToolchain(self)"));
    assert!(recipe.contains("self.requires(\"pcre2/10.46\")"));
    assert!(recipe.contains("self.requires(\"libffi/3.5.2\")"));
    assert!(recipe.contains("self.requires(\"zlib/1.3.2\")"));
    assert!(recipe.contains("BitBake build tool provided by Pixi: meson"));
    assert!(recipe.contains("https://example.org/glib.git"));
    assert!(recipe.contains("\"submodule\", \"update\", \"--init\", \"--recursive\""));
    assert!(recipe.contains("\"--checkout\""));
    assert!(recipe.contains("self._verify_submodules(checkout)"));
    assert!(recipe.contains("self._verify_submodules(target)"));
    assert!(recipe.contains("\"submodule\", \"status\", \"--recursive\""));

    assert!(!recipe.contains("custom_option"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("custom BitBake do_* tasks"));
    assert!(!f.0.join("conanfile.py").exists());
    assert!(!f.0.join(dir).join("build-wrapper.toml").exists());
}

#[cfg(unix)]
#[test]
fn local_conan_cache_is_used_only_for_unique_versions() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    f.put(
        "meson.build",
        "project('widget', 'c')\ndependency('cached-only')\ndependency('multi-cache')\n",
    );
    f.put("bin/conan", "#!/bin/sh\n[ \"$1\" = list ] || exit 1\nprintf '%s\\n' '{\"Local Cache\":{\"cached-only/1.5\":{},\"multi-cache/1.0\":{},\"multi-cache/2.0\":{}}}'\n");
    fs::set_permissions(f.0.join("bin/conan"), fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_projectsetup"))
        .current_dir(&f.0)
        .env("PATH", f.0.join("bin"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let recipe = f.get("conanfile.py");
    assert!(recipe.contains("self.requires(\"cached-only/1.5\")"));
    assert!(recipe.contains("Unmapped dependency: multi-cache"));
}

#[test]
fn existing_wrapper_recipe_directory_is_reused() {
    let f = Fixture::new();
    f.put(
        "meson.build",
        "project('widget', 'c')\ndependency('custom-dep')\n",
    );
    f.put(
        "vendor/external/conanfile.py",
        "class Dep:\n    name = 'custom-dep'\n    version = '2.0'\n",
    );
    f.put(
        "build-wrapper.toml",
        "[conan]\nlocal_recipes = ['vendor/external']\n",
    );
    f.success(&["--force"]);
    assert!(
        f.get("conanfile.py")
            .contains("self.requires(\"custom-dep/2.0\")")
    );
    assert!(f.get("build-wrapper.toml").contains("vendor/external"));
}

#[test]
fn initialized_bitbake_build_directory_is_detected_from_recipe() {
    let f = Fixture::new();
    f.put("build/conf/local.conf", "");
    f.put("build/conf/bblayers.conf", "");
    f.put("layer/recipes/example_1.2.bb", "DEPENDS = \"zlib\"\n");
    f.success(&["layer/recipes/example_1.2.bb"]);
    assert!(
        f.get("conanfile.py")
            .contains("os.path.join(self.source_folder, \"build\")")
    );
    assert!(f.get("pixi.toml").contains("cwd = \"build\""));
}

#[test]
fn bitbake_static_variables_expand_without_executing_python() {
    let f = Fixture::new();
    f.put(
        "sample_1.0.bb",
        r#"
DEPENDS = "${COMMON} libffi ${UNKNOWN}"
COMMON = "zlib ${MORE}"
MORE = "openssl"
DEPENDS:append = " pcre2"
"#,
    );
    f.success(&[]);
    let recipe = f.get("conanfile.py");
    for dep in ["zlib", "libffi", "openssl", "pcre2"] {
        assert!(recipe.contains(&format!("BitBake build dependency: {dep}\n")));
    }
    assert!(!recipe.contains("BitBake build dependency: UNKNOWN"));
}

#[test]
fn bitbake_weak_defaults_and_singular_dependencies_do_not_override_strong_values() {
    let f = Fixture::new();
    f.put("example.bb", "DEPENDS ??= \"weak\"\nDEPENDS ?= \"strong\"\nDEPENDS += \"extra\"\nDEPEND = \"singular\"\n");
    f.success(&[]);
    let recipe = f.get("conanfile.py");
    for name in ["strong", "extra", "singular"] {
        assert!(recipe.contains(&format!("BitBake build dependency: {name}\n")));
    }
    assert!(!recipe.contains("BitBake build dependency: weak"));
}

#[cfg(unix)]
#[test]
fn cached_cmake_recipe_provides_legacy_package_alias() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    f.put("libenv/CMakeLists.txt", "project(libenv VERSION 1.0)\nfind_package(Alloc REQUIRED)\nadd_library(env STATIC Env.c)\ntarget_link_libraries(env PRIVATE alloc-static)\n");
    f.put(
        "cache/export/conanfile.py",
        r#"class Alloc:
    name = "liballoc"
    version = "1.0.0"
    def package_info(self):
        self.cpp_info.set_property("cmake_file_name", "liballoc")
        self.cpp_info.components["alloc"].libs = ["alloc-static"]
        self.cpp_info.components["alloc"].set_property("cmake_target_name", "liballoc::alloc")
"#,
    );
    f.put("bin/conan", &format!("#!/bin/sh\nif [ \"$1\" = list ]; then\n printf '%s\\n' '{{\"Local Cache\":{{\"liballoc/1.0.0\":{{}}}}}}'\nelif [ \"$1\" = cache ] && [ \"$2\" = path ] && [ \"$3\" = liballoc/1.0.0 ]; then\n printf '%s\\n' '{}'\nelse exit 1; fi\n", f.0.join("cache/export").display()));
    fs::set_permissions(f.0.join("bin/conan"), fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_projectsetup"))
        .current_dir(f.0.join("libenv"))
        .env("PATH", f.0.join("bin"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let recipe = f.get("libenv/conanfile.py");
    assert!(recipe.contains("self.requires(\"liballoc/1.0.0\")"));
    assert!(recipe.contains("deps.set_property(\"liballoc\", \"cmake_file_name\", \"Alloc\")"));
    assert!(recipe.contains(
        "deps.set_property(\"liballoc::alloc\", \"cmake_target_aliases\", [\"alloc-static\"])"
    ));
}

#[test]
fn cide_nested_directory_generates_direct_conan_cmake_without_overwriting_root() {
    let f = Fixture::new();
    f.put("Justfile", "target name:\n    echo {{name}}\n");
    f.put("conanfile.py", "# existing root setup\n");
    f.put("pixi.toml", "# existing root manifest\n");
    let dir = "meta-layer/meta-cide/recipes-compress/zlib";
    f.put("modules/compress.modules", r#"[{"dir":"zlib","url":"https://github.com/madler/zlib.git","tool":"git","commit":"da607da739fa6047df13e66a2af6b8bec7c2a498","sm":false}]"#);
    f.put(
        &format!("{dir}/zlib.pc.json"),
        r#"{"meta":{"Version":"1.3.1"},"build":{"Libs":"-L${libdir} -lz"}}"#,
    );
    f.put(&format!("{dir}/zlib.bb"), "SUMMARY = \"zlib\"\nLICENSE = \"CLOSED\"\nMODULE = \"compress/zlib\"\nSRCPV = \"1\"\ninherit simplecmake encapsulate\n");
    // Another recipe in the same checkout must not turn a single-recipe build into world.
    f.put(
        "meta-layer/meta-cide/recipes-base/glib/glib.bb",
        "DEPENDS = \"libffi\"\n",
    );
    let output = Command::new(env!("CARGO_BIN_EXE_projectsetup"))
        .current_dir(f.0.join(dir))
        .arg(".")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let recipe = f.get(&format!("{dir}/conanfile.py"));
    assert!(recipe.contains("name = \"zlib\""));
    assert!(recipe.contains("version = \"1.3.1\""));
    assert!(recipe.contains("self.cpp_info.libs = [\"z\"]"));
    assert!(recipe.contains("self.folders.source = \"build/projectsetup-source\""));
    assert!(recipe.contains("CMakeToolchain(self, generator=\"Ninja\")"));
    assert!(recipe.contains("revision = \"da607da739fa6047df13e66a2af6b8bec7c2a498\""));
    assert!(recipe.contains("../../../../modules/compress/zlib"));
    assert!(!recipe.contains("subprocess.run([\"just\""));
    assert!(!recipe.contains("rundocker"));
    assert!(!recipe.contains("Initialize the BitBake build environment first"));
    assert!(!recipe.contains("Unmapped dependency: libffi"));
    let manifest = f
        .get(&format!("{dir}/pixi.toml"))
        .parse::<toml::Table>()
        .unwrap();
    assert_eq!(manifest["tasks"]["build"].as_str(), Some("build-wrapper"));
    assert_eq!(
        manifest["tasks"]["install"].as_str(),
        Some("build-wrapper --install")
    );
    assert!(manifest["dependencies"].get("cmake").is_some());
    assert!(manifest["dependencies"].get("git").is_some());
    assert_eq!(f.get("conanfile.py"), "# existing root setup\n");
    assert_eq!(f.get("pixi.toml"), "# existing root manifest\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("native Cmake Conan/Pixi build"));
    assert!(!stderr.contains("BitBake build directory is not initialized"));
    f.success(&[dir, "--force"]);
    assert_eq!(recipe, f.get(&format!("{dir}/conanfile.py")));
}

#[test]
fn yocto_nested_recipe_directory_finds_enclosing_initialized_build() {
    let f = Fixture::new();
    f.put("build/conf/local.conf", "");
    f.put("build/conf/bblayers.conf", "");
    let dir = "meta-example/recipes/example";
    f.put(
        &format!("{dir}/example_1.2.bb"),
        "PN = \"real-example\"\nDEPEND = \"zlib\"\nDEPENDS += \"libffi\"\n",
    );
    f.success(&[dir, "--name", "custom-package"]);
    let recipe = f.get(&format!("{dir}/conanfile.py"));
    assert!(recipe.contains("name = \"custom-package\""));
    assert!(recipe.contains("os.path.join(self.source_folder, \"../../../build\")"));
    assert!(recipe.contains("[\"bitbake\", \"real-example\"]"));
    for dep in ["zlib", "libffi"] {
        assert!(recipe.contains(&format!("BitBake build dependency: {dep}")));
    }
    let manifest = f
        .get(&format!("{dir}/pixi.toml"))
        .parse::<toml::Table>()
        .unwrap();
    let task = &manifest["tasks"]["build"];
    assert_eq!(task["cmd"].as_str(), Some("'bitbake' 'real-example'"));
    assert_eq!(
        f.0.join(dir)
            .join(task["cwd"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        f.0.join("build").canonicalize().unwrap()
    );
    assert!(!f.0.join("conanfile.py").exists());
}

#[test]
fn nested_bitbake_ambiguity_can_be_resolved_explicitly() {
    let f = Fixture::new();
    for dir in ["build", "meta-layer/build"] {
        f.put(&format!("{dir}/conf/local.conf"), "");
        f.put(&format!("{dir}/conf/bblayers.conf"), "");
    }
    f.put("layer/recipe/demo.bb", "PV = \"2.0\"\n");
    let output = f.run(&["layer/recipe"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("multiple initialized BitBake build directories")
    );
    assert!(!f.0.join("layer/recipe/conanfile.py").exists());
    f.success(&[
        "layer/recipe",
        "--bitbake-build-dir",
        "../../meta-layer/build",
    ]);
    assert!(
        f.get("layer/recipe/conanfile.py")
            .contains("os.path.join(self.source_folder, \"../../meta-layer/build\")")
    );
}

#[test]
fn nested_cide_requires_recipe_selection_when_multiple_recipes_exist() {
    let f = Fixture::new();
    f.put("modules/group.modules", r#"[{"dir":"a","url":"https://example.org/a.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"b","url":"https://example.org/b.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    f.put(
        "meta-layer/meta-cide/recipes/a/a.bb",
        "PV = \"1.0\"\nMODULE = \"group/a\"\ninherit simplecmake\n",
    );
    f.put(
        "meta-layer/meta-cide/recipes/b/b.bb",
        "PV = \"2.0\"\nMODULE = \"group/b\"\ninherit simplecmake\n",
    );
    let output = f.run(&["meta-layer/meta-cide/recipes"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("multiple BitBake recipes"));
    f.success(&["meta-layer/meta-cide/recipes", "--bitbake-target", "b"]);
    let recipe = f.get("meta-layer/meta-cide/recipes/conanfile.py");
    assert!(recipe.contains("https://example.org/b.git"));
    assert!(!recipe.contains("https://example.org/a.git"));
    assert!(recipe.contains("version = \"2.0\""));
}

#[test]
fn yocto_archive_recipe_uses_checksum_and_native_cmake() {
    let f = Fixture::new();
    f.put("demo_1.2.bb", "inherit cmake\nSRC_URI = \"https://example.org/demo-${PV}.tar.gz\"\nSRC_URI[sha256sum] = \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\"\nEXTRA_OECMAKE = \"-DBUILD_TESTING=ON\"\nDEPEND = \"zlib\"\n");
    f.success(&["--require", "zlib/1.3.2"]);
    let recipe = f.get("conanfile.py");
    assert!(recipe.contains("get(self, \"https://example.org/demo-1.2.tar.gz\", sha256="));
    assert!(recipe.contains("toolchain.variables[\"BUILD_TESTING\"] = \"ON\""));
    assert!(recipe.contains("self.requires(\"zlib/1.3.2\")"));
    assert!(recipe.contains("self.cpp_info.libs = collect_libs(self)"));
    assert!(!recipe.contains("subprocess.run([\"bitbake\""));
}

#[test]
fn cide_unknown_build_class_fails_without_legacy_delegation() {
    let f = Fixture::new();
    f.put(
        "meta-layer/meta-cide/recipes/foo/foo.bb",
        "MODULE = \"group/foo\"\ninherit simpleautoconfigure\n",
    );
    let result = f.run(&["meta-layer/meta-cide/recipes/foo"]);
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("unsupported CIDE recipe build class")
    );
    assert!(
        !f.0.join("meta-layer/meta-cide/recipes/foo/conanfile.py")
            .exists()
    );
}

#[test]
fn cide_clean_pinned_checkout_version_takes_precedence_over_stale_pc_metadata() {
    let f = Fixture::new();
    let checkout = "modules/compress/zlib";
    f.put(
        &format!("{checkout}/CMakeLists.txt"),
        "cmake_minimum_required(VERSION 3.20)\nproject(zlib VERSION 1.3.2 LANGUAGES C)\n",
    );
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(f.0.join(checkout))
            .args(args)
            .output()
            .unwrap()
    };
    assert!(git(&["init", "-q"]).status.success());
    assert!(git(&["add", "CMakeLists.txt"]).status.success());
    assert!(
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "fixture"
        ])
        .status
        .success()
    );
    let revision = String::from_utf8(git(&["rev-parse", "HEAD"]).stdout).unwrap();
    f.put("modules/compress.modules", &format!(r#"[{{"dir":"zlib","url":"https://github.com/madler/zlib.git","tool":"git","commit":"{}"}}]"#, revision.trim()));
    let dir = "meta-layer/meta-cide/recipes-compress/zlib";
    f.put(&format!("{dir}/zlib.bb"), "MODULE = \"compress/zlib\"\ninherit simplecmake\nCMAKE_OPTIONS = \"-DBUILD_TESTING:BOOL=ON\"\n");
    f.put(
        &format!("{dir}/zlib.pc.json"),
        r#"{"meta":{"Version":"1.3.1"},"build":{"Libs":"-lz"}}"#,
    );
    let result = f.success(&[dir]);
    let recipe = f.get(&format!("{dir}/conanfile.py"));
    assert!(recipe.contains("version = \"1.3.2\""));
    assert!(recipe.contains("toolchain.variables[\"BUILD_TESTING\"] = \"ON\""));
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("differ from discovered recipe/source version 1.3.2")
    );
    assert!(!f.0.join(dir).join("build").exists());

    // A previous native build fetched the pinned source even though the
    // CIDE module is no longer checked out.
    let build = f.0.join(dir).join("build");
    fs::create_dir(&build).unwrap();
    fs::rename(f.0.join(checkout), build.join("projectsetup-source")).unwrap();
    let result = f.success(&[dir, "--force"]);
    let recipe = f.get(&format!("{dir}/conanfile.py"));
    assert!(recipe.contains("version = \"1.3.2\""));
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("differ from discovered recipe/source version 1.3.2")
    );

    // A modified fetched source must not silently override declared metadata.
    f.put(
        &format!("{dir}/build/projectsetup-source/CMakeLists.txt"),
        "project(zlib VERSION 9.9.9 LANGUAGES C)\n",
    );
    f.success(&[dir, "--force"]);
    assert!(
        f.get(&format!("{dir}/conanfile.py"))
            .contains("version = \"1.3.1\"")
    );
}

#[cfg(unix)]
#[test]
fn cmake_pixi_coverage_tool_matches_the_compiler_version() {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new();
    f.put(
        "CMakeLists.txt",
        "project(demo VERSION 1.0.0 LANGUAGES C)\n",
    );
    f.success(&["."]);
    let recipe = f.get("conanfile.py");
    assert!(recipe.contains("toolchain.variables[\"GCOV_EXECUTABLE\"] = gcov"));
    assert!(recipe.contains("toolchain.cache_variables[\"GCOV_EXECUTABLE\"] = gcov"));
    assert!(recipe.contains("\"GCOV_EXECUTABLE\" not in toolchain.variables"));
    assert!(recipe.contains("cmake.test()"));

    // Execute the actual generated Python helper in isolation, without
    // requiring Conan or a real GCC 16 installation for Rust tests.
    for (name, script) in [
        (
            "x86_64-conda-linux-gnu-cc",
            "#!/bin/sh\ncase \"$1\" in\n-dumpfullversion) echo 16.2.0;;\n-print-prog-name=gcov) echo gcov;;\nesac\n",
        ),
        (
            "x86_64-conda-linux-gnu-gcov",
            "#!/bin/sh\necho 'gcov (conda-forge gcc) 16.2.0'\n",
        ),
        ("gcov", "#!/bin/sh\necho 'gcov (host gcc) 15.2.0'\n"),
    ] {
        let path = format!("bin/{name}");
        f.put(&path, script);
        fs::set_permissions(f.0.join(path), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let script = r#"
import ast
import os
import shutil
import subprocess
from pathlib import Path

tree = ast.parse(Path("conanfile.py").read_text())
helper = next(node for cls in tree.body if isinstance(cls, ast.ClassDef)
              for node in cls.body if isinstance(node, ast.FunctionDef)
              and node.name == "_matching_gcov")
helper.decorator_list = []
exec(compile(ast.Module(body=[helper], type_ignores=[]), "<recipe>", "exec"))
bin_dir = Path("bin").absolute()
os.environ["PATH"] = str(bin_dir)
cc = str(bin_dir / "x86_64-conda-linux-gnu-cc")
matching = bin_dir / "x86_64-conda-linux-gnu-gcov"
assert _matching_gcov(cc) == str(matching)
matching.unlink()
assert _matching_gcov(cc) is None
"#;
    let result = Command::new("python3")
        .current_dir(&f.0)
        .args(["-c", script])
        .output()
        .expect("generated Python regression tests require python3");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn cide_cmake_dependency_alias_and_static_version_variables_are_resolved() {
    let f = Fixture::new();
    let checkout = "modules/graphicimage/libpng";
    f.put(
        &format!("{checkout}/CMakeLists.txt"),
        r#"
cmake_minimum_required(VERSION 3.14)
set(PNGLIB_MAJOR 1)
set(PNGLIB_MINOR 6)
set(PNGLIB_REVISION 60)
set(PNGLIB_VERSION ${PNGLIB_MAJOR}.${PNGLIB_MINOR}.${PNGLIB_REVISION})
project(libpng VERSION ${PNGLIB_VERSION} LANGUAGES C)
find_package(ZLIB REQUIRED)
set(PNG_LINK_LIBRARIES ZLIB::ZLIB)
add_library(png STATIC png.c)
target_link_libraries(png PRIVATE ${PNG_LINK_LIBRARIES})
"#,
    );
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(f.0.join(checkout))
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        output
    };
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-qm",
        "fixture",
    ]);
    let revision = String::from_utf8(git(&["rev-parse", "HEAD"]).stdout).unwrap();
    f.put("modules/graphicimage.modules", &format!(r#"[{{"dir":"libpng","url":"https://example.invalid/libpng.git","tool":"git","commit":"{}"}}]"#, revision.trim()));
    let dir = "meta-layer/meta-cide/recipes-graphicimage/libpng";
    f.put(
        &format!("{dir}/libpng.bb"),
        "MODULE = \"graphicimage/libpng\"\ninherit simplecmake\nDEPENDS = \"zlib\"\nCMAKE_OPTIONS = \"-DPNG_LIBCONF_HEADER=${S}/scripts/pnglibconf.h.prebuilt -DUNSAFE=${S}/../out\"\n",
    );
    f.put(&format!("{dir}/libpng.pc.json"), r#"{"meta":{"Version":"1.6.45"},"vars":{"includedir":"${prefix}/include"},"build":{"Libs":"-lpng16","Cflags":"-I${includedir}"}}"#);
    f.put(
        "meta-layer/meta-cide/recipes-compress/zlib/zlib.bb",
        "MODULE = \"compress/zlib\"\ninherit simplecmake\n",
    );
    f.put(
        "meta-layer/meta-cide/recipes-compress/zlib/conanfile.py",
        "class ZlibConan:\n    name = 'zlib'\n    version = '1.3.2'\n",
    );
    f.success(&[dir]);
    let recipe = f.get(&format!("{dir}/conanfile.py"));
    assert!(recipe.contains("version = \"1.6.60\""));
    assert!(recipe.contains("self.requires(\"zlib/1.3.2\")"));
    assert!(
        recipe.contains("deps.set_property(\"zlib\", \"cmake_target_aliases\", [\"ZLIB::ZLIB\"])")
    );
    assert!(recipe.contains("self.cpp_info.includedirs = [\"include\"]"));
    assert!(recipe.contains("toolchain.variables[\"PNG_LIBCONF_HEADER\"] = str(Path(self.source_folder) / \"scripts/pnglibconf.h.prebuilt\")"));
    assert!(!recipe.contains("toolchain.variables[\"UNSAFE\"]"));
}

#[test]
fn cide_meson_plain_pkg_config_metadata_preserves_consumer_name_and_include_dir() {
    let f = Fixture::new();
    let dir = "meta-layer/meta-cide/recipes-graphics/pixman";
    f.put("modules/graphics.modules", r#"[{"dir":"pixman","url":"https://example.invalid/pixman.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    f.put(&format!("{dir}/pixman.bb"), "MODULE = \"graphics/pixman\"\ninherit simplemeson encapsulate\nDEPEND = \"libpng zlib meson\"\n");
    f.put(&format!("{dir}/pixman-1.pc"), "prefix=${PREFIX}\nincludedir=${prefix}/include\nName: Pixman\nVersion: 0.46.1\nLibs: -L${libdir} -lpixman-1\nCflags: -I${includedir}/pixman-1 -I/host/irrelevant -I${includedir}/../escape\n");
    f.success(&[dir, "--require", "libpng/1.6.60", "--require", "zlib/1.3.2"]);
    let recipe = f.get(&format!("{dir}/conanfile.py"));
    assert!(recipe.contains("version = \"0.46.1\""));
    assert!(recipe.contains("MesonToolchain(self)"));
    assert!(
        recipe.contains("with self._test_environment().apply():\n                meson.test()")
    );
    assert!(recipe.contains("env.prepend_path(\"LD_LIBRARY_PATH\", libdirs)"));
    assert!(recipe.contains("self.requires(\"libpng/1.6.60\")"));
    assert!(recipe.contains("self.requires(\"zlib/1.3.2\")"));
    assert!(recipe.contains("self.cpp_info.set_property(\"pkg_config_name\", \"pixman-1\")"));
    assert!(recipe.contains("self.cpp_info.includedirs = [\"include/pixman-1\"]"));
    assert!(recipe.contains("self.cpp_info.libs = [\"pixman-1\"]"));
    assert!(!recipe.contains("/host/irrelevant"));
}

fn pinned_bb(class: &str, extra: &str) -> String {
    format!(
        "PV = \"1.2.3\"\nSRC_URI = \"git://github.com/example/upstream.git;protocol=https\"\nSRCREV = \"0123456789012345678901234567890123456789\"\ninherit {class}\n{extra}\n"
    )
}

#[test]
fn recursive_native_catalog_orders_host_and_tool_dependencies() {
    let f = Fixture::new();
    f.put(
        "recipes/a/a.bb",
        &pinned_bb("meson", "DEPEND = \"z tool-native\""),
    );
    f.put(
        "recipes/z/z.bb",
        &pinned_bb("autotools", "EXTRA_OECONF = \"--enable-shared\""),
    );
    f.put(
        "recipes/tool/tool.bb",
        &pinned_bb("make", "EXTRA_OEMAKE = \"FEATURE=1\""),
    );
    f.put("recipes/z/conanfile.py", "name = 'z'\nversion = '9.9'\n");
    f.success(&["--recursive", "--dry-run"]);
    assert!(!f.0.join("projectsetup-graph.json").exists());
    assert!(!f.run(&["--recursive"]).status.success());
    assert!(!f.0.join("recipes/a/conanfile.py").exists());
    f.success(&["--recursive", "--force"]);
    let graph: serde_json::Value = serde_json::from_str(&f.get("projectsetup-graph.json")).unwrap();
    assert_eq!(graph["ready"], 3);
    assert_eq!(graph["blocked"], 0);
    assert_eq!(
        graph["build_order"],
        serde_json::json!(["tool/1.2.3", "z/1.2.3", "a/1.2.3"])
    );
    let recipe = f.get("recipes/a/conanfile.py");
    assert!(recipe.contains("self.requires(\"z/1.2.3\")"));
    assert!(recipe.contains("self.tool_requires(\"tool/1.2.3\")"));
    assert!(f.get("recipes/z/conanfile.py").contains("--enable-shared"));
    assert!(f.get("recipes/tool/conanfile.py").contains("FEATURE=1"));
    assert!(f.get("recipes/tool/conanfile.py").contains("DESTDIR"));
    assert!(f.get("pixi.toml").contains("meson = "));
    assert!(f.get("pixi.toml").contains("autoconf = "));
    assert_eq!(
        f.get("build-wrapper.toml"),
        "[conan]\nlocal_recipes = [\"recipes/tool\", \"recipes/z\", \"recipes/a\"]\n"
    );
    assert!(f.get("conanfile.py").contains("self.requires(\"a/1.2.3\")"));
}

#[test]
fn recursive_pixi_merges_normalized_meson_bounds_from_pinned_sources() {
    let f = Fixture::new();
    let checkout = "modules/base/modern";
    f.put(
        &format!("{checkout}/meson.build"),
        "project('modern', 'c', version: '1.0.0', meson_version: '>= 1.3.0')\n",
    );
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(f.0.join(checkout))
            .args(args)
            .output()
            .unwrap()
    };
    assert!(git(&["init", "-q"]).status.success());
    assert!(git(&["add", "meson.build"]).status.success());
    assert!(
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "fixture"
        ])
        .status
        .success()
    );
    let revision = String::from_utf8(git(&["rev-parse", "HEAD"]).stdout).unwrap();
    f.put("modules/base.modules", &format!(r#"[{{"dir":"default","url":"https://example.org/default.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}},{{"dir":"modern","url":"https://example.org/modern.git","tool":"git","commit":"{}"}}]"#, revision.trim()));
    for package in ["default", "modern"] {
        f.put(
            &format!("meta-layer/meta-cide/recipes/{package}/{package}.bb"),
            &format!("MODULE = \"base/{package}\"\ninherit simplemeson\n"),
        );
    }
    f.success(&["--recursive"]);
    let leaf: toml::Table =
        toml::from_str(&f.get("meta-layer/meta-cide/recipes/modern/pixi.toml")).unwrap();
    let root: toml::Table = toml::from_str(&f.get("pixi.toml")).unwrap();
    assert_eq!(leaf["dependencies"]["meson"].as_str(), Some(">=1.3.0"));
    assert_eq!(
        root["dependencies"]["meson"].as_str(),
        Some(">=0.64,>=1.3.0")
    );
}

#[test]
fn validation_stops_before_workers_if_shared_environment_fails() {
    let f = Fixture::new();
    f.put("a/a.bb", &pinned_bb("cmake", ""));
    f.put("b/b.bb", &pinned_bb("cmake", "DEPENDS = \"a\""));
    f.success(&["--recursive"]);
    let out = Command::new(env!("CARGO_BIN_EXE_projectsetup"))
        .current_dir(&f.0)
        .env("PIXI_BIN", "/bin/false")
        .args([
            "--validate",
            "--retry",
            "--wrapper",
            "/bin/true",
            "--jobs",
            "2",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("shared Pixi/Conan environment check failed (exit 1)"),
        "{stderr}"
    );
    assert!(!stdout.contains("START "), "{stdout}");
    assert!(!f.0.join(".projectsetup-validation/state.json").exists());
    assert!(!f.0.join(".projectsetup-validation/consumers").exists());
    assert!(
        f.0.join(".projectsetup-validation/logs/preflight.log")
            .is_file()
    );

    // The usual user installation works even when it is not on PATH,
    // and a preflight failure leaves previously persisted results intact.
    let home = f.0.join("home");
    fs::create_dir_all(home.join(".pixi/bin")).unwrap();
    std::os::unix::fs::symlink("/bin/false", home.join(".pixi/bin/pixi")).unwrap();
    f.put(".projectsetup-validation/state.json", "previous results");
    let out = Command::new(env!("CARGO_BIN_EXE_projectsetup"))
        .current_dir(&f.0)
        .env_remove("PIXI_BIN")
        .env("HOME", home)
        .args(["--validate", "--retry", "--wrapper", "/bin/true"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("shared Pixi/Conan environment check failed (exit 1)")
    );
    assert_eq!(
        f.get(".projectsetup-validation/state.json"),
        "previous results"
    );
}

#[test]
fn recursive_reports_cycles_and_missing_dependencies_and_strict_aggregate() {
    let f = Fixture::new();
    f.put("a/a.bb", &pinned_bb("cmake", "DEPENDS = \"b\""));
    f.put("b/b.bb", &pinned_bb("meson", "DEPENDS = \"a\""));
    f.put("c/c.bb", &pinned_bb("make", "DEPEND = \"external\""));
    f.put("d/d.bb", &pinned_bb("cmake", ""));
    f.put("e/e.bb", &pinned_bb("cmake", "DEPENDS = \"c\""));
    f.success(&["--recursive"]);
    let graph: serde_json::Value = serde_json::from_str(&f.get("projectsetup-graph.json")).unwrap();
    assert_eq!(graph["ready"], 1);
    assert_eq!(graph["blocked"], 4);
    assert!(
        f.get("conanfile.py")
            .contains("raise ConanInvalidConfiguration")
    );
    assert!(
        f.get("c/conanfile.py")
            .contains("unresolved dependency external")
    );
    assert!(f.get("a/conanfile.py").contains("blocked or cyclic"));
    f.success(&[
        "--recursive",
        "--force",
        "--allow-partial",
        "--require",
        "external=outside/2.0",
    ]);
    let graph: serde_json::Value = serde_json::from_str(&f.get("projectsetup-graph.json")).unwrap();
    assert_eq!(graph["ready"], 3);
    assert_eq!(graph["blocked"], 2);
    assert!(
        f.get("c/conanfile.py")
            .contains("self.requires(\"outside/2.0\")")
    );
    assert!(f.get("conanfile.py").contains("self.requires(\"e/1.2.3\")"));
    assert!(!f.get("conanfile.py").contains("self.requires(\"a/1.2.3\")"));
}

#[test]
fn recursive_cide_stage_variable_and_pinned_make_patch() {
    let f = Fixture::new();
    let base = "meta-layer/meta-cide/recipes";
    f.put("modules/base.modules", r#"[{"dir":"tool","tool":"git","url":"https://github.com/example/tool","commit":"0123456789012345678901234567890123456789","sm":true}]"#);
    f.put(&format!("{base}/tool/tool.bb"), "MODULE = \"base/tool\"\ninherit simplemake encapsulate\npython do_patch() {\n    g.applyIfNot('x', fd + '/files/tool.diff')\n}\n");
    f.put(&format!("{base}/tool/files/tool.diff"), "patch content");
    f.put(&format!("{base}/stage/stage.bb"), "inherit stage\nDEPEND_LIST = \"tool\"\npython () {\n    BD.depends(d, d.get(\"DEPEND_LIST\"))\n}\n");
    f.success(&["--recursive"]);
    let graph: serde_json::Value = serde_json::from_str(&f.get("projectsetup-graph.json")).unwrap();
    assert_eq!(graph["ready"], 2);
    assert_eq!(
        graph["build_order"],
        serde_json::json!(["tool/0.1.0", "stage/0.1.0"])
    );
    let tool = f.get(&format!("{base}/tool/conanfile.py"));
    assert!(tool.contains("exports = [\"files/tool.diff\"]"));
    assert!(tool.contains("submodule\", \"update\", \"--init\", \"--recursive"));
    assert!(
        f.get(&format!("{base}/stage/conanfile.py"))
            .contains("self.requires(\"tool/0.1.0\")")
    );
}

#[test]
fn recursive_rejects_multiple_recipes_in_one_directory_without_writes() {
    let f = Fixture::new();
    f.put("same/a.bb", &pinned_bb("make", ""));
    f.put("same/b.bb", &pinned_bb("cmake", ""));
    assert!(!f.run(&["--recursive"]).status.success());
    assert!(!f.0.join("conanfile.py").exists());
    assert!(!f.0.join("same/conanfile.py").exists());
}

#[test]
fn recursive_native_cide_self_bootstrap_and_nested_module() {
    let f = Fixture::new();
    let base = "meta-layer/meta-cide/recipes";
    f.put("modules/base.modules", r#"[{"dir":"icu","tool":"git","url":"https://github.com/example/icu","commit":"0123456789012345678901234567890123456789","sm":false},{"dir":"tool","tool":"git","url":"https://github.com/example/tool","commit":"0123456789012345678901234567890123456789","sm":false}]"#);
    f.put(&format!("{base}/icu/icu.bb"), "MODULE = \"base/icu/icu4c/source\"\ninherit simpleconfigure encapsulate\npython () {\n    BD.native_depends(d, \"icu tool\")\n}\n");
    f.put(
        &format!("{base}/tool/tool.bb"),
        "MODULE = \"base/tool\"\ninherit simplemake\n",
    );
    f.success(&["--recursive"]);
    let graph: serde_json::Value = serde_json::from_str(&f.get("projectsetup-graph.json")).unwrap();
    assert_eq!(graph["ready"], 2);
    let recipe = f.get(&format!("{base}/icu/conanfile.py"));
    assert!(recipe.contains("self.tool_requires(\"tool/0.1.0\")"));
    assert!(!recipe.contains("self.tool_requires(\"icu/0.1.0\")"));
    assert!(recipe.contains("icu4c/source/./configure"));
}

#[test]
fn detects_standalone_make_and_autotools() {
    let f = Fixture::new();
    f.put(
        "make/Makefile",
        "VERSION = 1.2.3\nall:\n\t@true\ninstall:\n\t@true\n",
    );
    f.put(
        "auto/configure.ac",
        "AC_INIT([widget], [2.4.0])\nAC_OUTPUT\n",
    );
    f.success(&["make"]);
    f.success(&["auto"]);
    assert!(
        f.get("make/conanfile.py")
            .contains("self.folders.build = \"make\"")
    );
    assert!(f.get("make/conanfile.py").contains("version = \"1.2.3\""));
    assert!(
        f.get("auto/conanfile.py")
            .contains("self.folders.build = \"autotools\"")
    );
    assert!(f.get("auto/conanfile.py").contains("version = \"2.4.0\""));
}

#[test]
fn recursive_cide_cmake_zlib_alias_and_pkg_config_dependency_libraries() {
    let f = Fixture::new();
    let base = "meta-layer/meta-cide/recipes";
    f.put("modules/test.modules", r#"[{"dir":"zlib","tool":"git","url":"https://github.com/example/zlib","commit":"0123456789012345678901234567890123456789","sm":false},{"dir":"png","tool":"git","url":"https://github.com/example/png","commit":"0123456789012345678901234567890123456789","sm":false}]"#);
    f.put(
        &format!("{base}/zlib/zlib.bb"),
        "MODULE = \"test/zlib\"\ninherit simplecmake\n",
    );
    f.put(
        &format!("{base}/zlib/zlib.pc.json"),
        r#"{"meta":{"Version":"1.3.1"},"build":{"Libs":"-lz"}}"#,
    );
    f.put(
        &format!("{base}/png/png.bb"),
        "MODULE = \"test/png\"\ninherit simplecmake\nDEPEND = \"zlib\"\n",
    );
    f.put(
        &format!("{base}/png/libpng.pc.json"),
        r#"{"meta":{"Version":"1.6.45"},"build":{"Libs":"-lpng -lz -lm"}}"#,
    );
    f.put(&format!("{base}/png/unused.txt"), "not metadata");
    f.put(
        &format!("{base}/png/png.pc.json"),
        r#"{"meta":{"Version":"1.6.45"},"build":{"Libs":"-lpng -lz -lm"}}"#,
    );
    f.put(
        &format!("{base}/png/png16.pc.json"),
        r#"{"meta":{"Version":"1.6.45"},"build":{"Libs":"-lpng -lz -lm"}}"#,
    );
    f.success(&["--recursive"]);
    let recipe = f.get(&format!("{base}/png/conanfile.py"));
    assert!(recipe.contains("self.cpp_info.set_property(\"pkg_config_aliases\", [\"png16\"])"));
    assert!(
        recipe.contains("deps.set_property(\"zlib\", \"cmake_target_aliases\", [\"ZLIB::ZLIB\"])")
    );
    assert!(recipe.contains("self.cpp_info.libs = [\"png\"]"));
    assert!(recipe.contains("self.cpp_info.system_libs = [\"m\"]"));
    assert!(recipe.contains("if (checkout / \".gitmodules\").is_file():"));
    assert!(recipe.contains("if (target / \".gitmodules\").is_file():"));
}

#[test]
fn recursive_partial_never_succeeds_when_every_recipe_is_blocked() {
    let f = Fixture::new();
    f.put("a/a.bb", &pinned_bb("cmake", "DEPENDS = \"missing\""));
    f.success(&["--recursive", "--allow-partial"]);
    assert!(
        f.get("conanfile.py")
            .contains("No dependency-ready recipes")
    );
}

#[test]
fn recursive_pdfio_declares_png_dependency_for_upstream_tests() {
    let f = Fixture::new();
    let base = "meta-layer/meta-cide/recipes";
    f.put("modules/documents.modules", r#"[{"dir":"pdfio","tool":"git","url":"https://github.com/example/pdfio","commit":"0123456789012345678901234567890123456789","sm":false}]"#);
    f.put("modules/graphics.modules", r#"[{"dir":"libpng","tool":"git","url":"https://github.com/example/png","commit":"0123456789012345678901234567890123456789","sm":false}]"#);
    f.put(
        &format!("{base}/libpdfio/libpdfio.bb"),
        "MODULE = \"documents/pdfio\"\ninherit simpleconfigure\n",
    );
    f.put(
        &format!("{base}/libpng/libpng.bb"),
        "MODULE = \"graphics/libpng\"\ninherit simplecmake\n",
    );
    f.success(&["--recursive"]);
    let graph: serde_json::Value = serde_json::from_str(&f.get("projectsetup-graph.json")).unwrap();
    assert_eq!(
        graph["build_order"],
        serde_json::json!(["libpng/0.1.0", "libpdfio/0.1.0"])
    );
    let recipe = f.get(&format!("{base}/libpdfio/conanfile.py"));
    assert!(recipe.contains("self.requires(\"libpng/0.1.0\")"));
    assert!(recipe.contains("--enable-libpng"));
    assert!(recipe.contains("self.cpp_info.libs = [\"pdfio\", \"ttf\"]"));
}

#[test]
fn recursive_fzy_patch_checks_exact_then_two_line_context() {
    let f = Fixture::new();
    let base = "meta-layer/meta-cide/recipes/fzy";
    f.put("modules/ide.modules", r#"[{"dir":"fzy","tool":"git","url":"https://github.com/example/fzy","commit":"0123456789012345678901234567890123456789","sm":false}]"#);
    f.put(&format!("{base}/fzy.bb"), "MODULE = \"ide/fzy\"\ninherit simplemake\npython do_patch() {\n    g.applyIfNot(s + '/src/options.c', '-x, --exec', fd + '/files/fzy.diff')\n}\n");
    f.put(&format!("{base}/files/fzy.diff"), "patch content");
    f.success(&["--recursive"]);
    let recipe = f.get(&format!("{base}/conanfile.py"));
    assert!(recipe.contains("args.append(\"-C2\")"));
    assert!(
        recipe.contains("subprocess.run(args + [\"--check\", str(patch)], cwd=work, check=True)")
    );
    assert!(recipe.contains("subprocess.run(args + [str(patch)], cwd=work, check=True)"));
}

#[test]
fn cide_literal_source_subdir_and_overlay_preserve_pinned_checkout() {
    let f = Fixture::new();
    let dir = "meta-layer/meta-cide/recipes/demo";
    f.put("modules/base.modules", r#"[{"dir":"demo","url":"https://example.org/demo.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    f.put(
        &format!("{dir}/demo.bb"),
        r#"MODULE = "base/demo"
inherit simplecmake
S = "${SOURCE_DIR}/CPP"
python do_patch() {
    s = d.getVar('S')
    fd = d.getVar('FILE_DIRNAME') + '/files/'
    fileutils.copy_file(fd + 'CMakeLists.txt', s + '/CMakeLists.txt')
}
"#,
    );
    f.put(
        &format!("{dir}/files/CMakeLists.txt"),
        "project(demo LANGUAGES C)\n",
    );
    f.success(&["--recursive"]);
    let recipe = f.get(&format!("{dir}/conanfile.py"));
    assert!(recipe.contains("exports = [\"files/CMakeLists.txt\"]"));
    assert!(recipe.contains("(\"files/CMakeLists.txt\", \"CPP/CMakeLists.txt\")"));
    assert!(recipe.contains("build_files = []"));
    assert!(recipe.contains("cmake.configure(build_script_folder=str(work / \"CPP\"))"));
    assert!(recipe.contains("shutil.copytree(self.source_folder, work, symlinks=True)"));
    assert!(recipe.contains("PROJECTSETUP_CIDE_ROOT"));
    assert!(recipe.contains("modules/base/demo"));
    assert!(recipe.contains("CTestTestfile.cmake"));
    assert!(recipe.contains("cmake.test()"));
    assert!(recipe.contains("No CTest tests registered"));
}

#[test]
fn cide_ogg_and_opus_keep_native_test_and_version_semantics() {
    let f = Fixture::new();
    f.put("modules/audioformat.modules", r#"[{"dir":"ogg","url":"https://example.org/ogg.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"opus","url":"https://example.org/opus.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    let ogg = "meta-layer/meta-cide/recipes/ogg";
    let opus = "meta-layer/meta-cide/recipes/opus";
    f.put(
        &format!("{ogg}/ogg.bb"),
        "MODULE = \"audioformat/ogg\"\ninherit simplecmake\n",
    );
    f.put(
        &format!("{opus}/opus.bb"),
        "MODULE = \"audioformat/opus\"\ninherit simplemeson\n",
    );
    f.success(&["--recursive"]);
    let ogg = f.get(&format!("{ogg}/conanfile.py"));
    assert!(ogg.contains("toolchain.variables[\"BUILD_TESTING\"] = \"ON\""));
    assert!(ogg.contains("ctest_hook.write_text(\"enable_testing()\\n\""));
    let opus = f.get(&format!("{opus}/conanfile.py"));
    assert!(opus.contains("\"fetch\", \"--depth\", \"128\", \"--tags\", fetch_from, revision"));
    assert!(opus.contains("actual != revision"));
    assert!(!opus.contains("\"fetch\", \"--depth\", \"1\""));
    assert!(opus.contains("opus_data-{checksum}.tar.gz"));
    assert!(opus.contains("sha256=checksum"));
}

#[test]
fn recursive_cmake_vorbis_resolves_ogg_alias() {
    let f = Fixture::new();
    f.put("modules/audioformat.modules", r#"[{"dir":"ogg","url":"https://example.org/ogg.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"vorbis","url":"https://example.org/vorbis.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    f.put(
        "meta-layer/meta-cide/recipes/ogg/ogg.bb",
        "MODULE = \"audioformat/ogg\"\ninherit simplecmake\n",
    );
    f.put(
        "meta-layer/meta-cide/recipes/libvorbis/libvorbis.bb",
        "MODULE = \"audioformat/vorbis\"\ninherit simplecmake\nDEPEND = \"ogg\"\n",
    );
    f.success(&["--recursive"]);
    let recipe = f.get("meta-layer/meta-cide/recipes/libvorbis/conanfile.py");
    assert!(recipe.contains("deps.set_property(\"ogg\", \"cmake_file_name\", \"Ogg\")"));
    assert!(
        recipe.contains("deps.set_property(\"ogg\", \"cmake_target_aliases\", [\"Ogg::ogg\"])")
    );
}

#[test]
fn cide_autotools_preserves_configured_compiler_and_lib64() {
    let f = Fixture::new();
    f.put("modules/base.modules", r#"[{"dir":"libdb","url":"https://example.org/db.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"libffi","url":"https://example.org/ffi.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    f.put(
        "meta-layer/meta-cide/recipes/libdb/libdb.bb",
        "MODULE = \"base/libdb\"\ninherit simpleconfigure\n",
    );
    f.put(
        "meta-layer/meta-cide/recipes/libffi/libffi.bb",
        "MODULE = \"base/libffi\"\ninherit simpleconfigure\n",
    );
    f.put(
        "meta-layer/meta-cide/recipes/libffi/libffi.pc.json",
        r#"{"meta":{"Version":"3.4.6"},"build":{"Libs":"-lffi"}}"#,
    );
    f.success(&["--recursive"]);
    let db = f.get("meta-layer/meta-cide/recipes/libdb/conanfile.py");
    assert!(!db.contains("for var in (\"CC\", \"CXX\", \"AR\", \"RANLIB\")"));
    assert!(db.contains("_exact_tracked_blobs"));
    assert!(db.contains("toolchain_env.append(\"LDFLAGS\", [\"-Wl,--enable-new-dtags\"])"));
    let ffi = f.get("meta-layer/meta-cide/recipes/libffi/conanfile.py");
    assert!(ffi.contains("self.cpp_info.libdirs = [d for d in (\"lib\", \"lib64\")"));
    assert!(ffi.contains("self.cpp_info.libs = [\"ffi\"]"));
}

#[test]
fn cide_glib_uses_real_pcre2_and_libffi() {
    let f = Fixture::new();
    f.put("modules/base.modules", r#"[{"dir":"pcre2","url":"https://example.org/pcre2.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"glib","url":"https://example.org/glib.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    f.put(
        "meta-layer/meta-cide/recipes/pcre2/pcre2.bb",
        "MODULE = \"base/pcre2\"\ninherit simplecmake\n",
    );
    f.put(
        "meta-layer/meta-cide/recipes/glib/glib.bb",
        "MODULE = \"base/glib\"\ninherit simplemeson\nDEPEND = \"pcre2\"\n",
    );
    f.success(&["--recursive"]);
    let pcre = f.get("meta-layer/meta-cide/recipes/pcre2/conanfile.py");
    assert!(pcre.contains("self.cpp_info.set_property(\"pkg_config_name\", \"libpcre2-8\")"));
    assert!(pcre.contains("self.cpp_info.set_property(\"system_package_version\", version)"));
    assert!(pcre.contains("self.cpp_info.libs = [\"pcre2-8\", \"pcre2-posix\"]"));
    assert!(pcre.contains("CMAKE_POSITION_INDEPENDENT_CODE"));
    let glib = f.get("meta-layer/meta-cide/recipes/glib/conanfile.py");
    assert!(glib.contains("toolchain.extra_ldflags.append(\"-Wl,-rpath-link,\" + path)"));
    assert!(glib.contains("toolchain.extra_ldflags.append(\"-liconv\")"));
    assert!(glib.contains("content.replace(\"=${prefix}/\", \"=/\")"));
    assert!(glib.contains("prefix=${pcfiledir}/../.."));
    assert!(glib.contains("info = component(\"glib-2.0\")"));
    assert!(glib.contains("info = component(\"gio-2.0\")"));
    assert!(glib.contains("info = component(\"gobject-2.0\")"));
    assert!(glib.contains("\"lib/glib-2.0/include\""));
    assert!(glib.contains("info.set_property(\"component_version\", version)"));
    assert!(!glib.contains("self.cpp_info.libs ="));
}

#[test]
fn cide_make_executable_only_packages_require_all_pinned_outputs() {
    let f = Fixture::new();
    f.put("modules/nlp.modules", r#"[{"dir":"word2vec","url":"https://example.org/word2vec.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"glove","url":"https://example.org/glove.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    f.put(
        "meta-layer/meta-cide/recipes/word2vec/word2vec.bb",
        "MODULE = \"nlp/word2vec\"\nS = \"${SOURCE_DIR}/src\"\ninherit simplemake\n",
    );
    f.put(
        "meta-layer/meta-cide/recipes/glove/glove.bb",
        "MODULE = \"nlp/glove\"\ninherit simplemake\n",
    );
    f.success(&["--recursive"]);
    let word = f.get("meta-layer/meta-cide/recipes/word2vec/conanfile.py");
    assert!(word.contains("directory = self._work() / \"src/.\""));
    assert!(word.contains("BIN_DIR=."));
    assert!(word.contains("(\"compute-accuracy\", \"compute-accuracy\")"));
    let glove = f.get("meta-layer/meta-cide/recipes/glove/conanfile.py");
    assert!(glove.contains("(\"vocab_count\", \"build/vocab_count\")"));
    for recipe in [word, glove] {
        assert!(recipe.contains("Missing built executable"));
        assert!(!recipe.contains("self._make(directory, \"install\", install=True)"));
    }
}

#[test]
fn cide_native_gmp_jsonc_and_luajit_resolve_actual_build_outputs() {
    let f = Fixture::new();
    f.put("modules/math.modules", r#"[{"dir":"gmp","url":"https://example.org/gmp.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    f.put("modules/base.modules", r#"[{"dir":"json-c","url":"https://example.org/json-c.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    f.put("modules/interpreter.modules", r#"[{"dir":"lua","url":"https://example.org/lua.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"luajit","url":"https://example.org/luajit.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"luabitop","url":"https://example.org/luabitop.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    for (name, module, build, depends) in [
        ("gmp", "math/gmp", "simpleconfigure", ""),
        ("jsonc", "base/json-c", "simplecmake", ""),
        ("lua", "interpreter/lua", "simplecmake", ""),
        ("luajit", "interpreter/luajit", "simplemake", "lua"),
        (
            "luabitop",
            "interpreter/luabitop",
            "simplecmake",
            "lua luajit",
        ),
    ] {
        f.put(
            &format!("meta-layer/meta-cide/recipes/{name}/{name}.bb"),
            &format!("MODULE = \"{module}\"\ninherit {build}\nDEPEND = \"{depends}\"\n"),
        );
    }
    f.put(
        "meta-layer/meta-cide/recipes/gmp/gmp.pc.json",
        r#"{"meta":{"Version":"6.2.1"},"build":{"Libs":"-lgmp -lgmpxx"}}"#,
    );
    f.success(&["--recursive"]);
    let gmp = f.get("meta-layer/meta-cide/recipes/gmp/conanfile.py");
    assert!(gmp.contains("--enable-cxx"));
    assert!(gmp.contains("self.cpp_info.libs = [\"gmpxx\", \"gmp\"]"));
    let jsonc = f.get("meta-layer/meta-cide/recipes/jsonc/conanfile.py");
    assert!(jsonc.contains("libdirs = [self.build_folder]"));
    assert!(
        jsonc.contains("string(APPEND CMAKE_${kind}_LINKER_FLAGS \" -Wl,--enable-new-dtags\")")
    );
    assert!(jsonc.contains("toolchain.variables[\"CMAKE_PROJECT_INCLUDE\"] = str(hook)"));
    let luajit = f.get("meta-layer/meta-cide/recipes/luajit/conanfile.py");
    assert!(luajit.contains("include/luajit-2.1"));
    let bitop = f.get("meta-layer/meta-cide/recipes/luabitop/conanfile.py");
    assert!(bitop.contains("toolchain.cache_variables[\"LUA_INCLUDE_DIR\"]"));
    assert!(bitop.contains("toolchain.cache_variables[\"LUA\"] = str(exe)"));
}

#[test]
fn cide_native_gnu_bootstrap_and_meson_indirect_dependencies() {
    let f = Fixture::new();
    f.put("modules/base.modules", r#"[{"dir":"libidn2","url":"https://example.org/libidn2.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"libtasn1","url":"https://example.org/libtasn1.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"libpsl","url":"https://example.org/libpsl.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    for (name, build, depends) in [
        ("libidn2", "simpleconfigure", ""),
        ("libtasn1", "simpleconfigure", ""),
        ("libpsl", "simplemeson", "libidn2"),
    ] {
        f.put(
            &format!("meta-layer/meta-cide/recipes/{name}/{name}.bb"),
            &format!("MODULE = \"base/{name}\"\ninherit {build}\nDEPEND = \"{depends}\"\n"),
        );
    }
    f.success(&["--recursive"]);
    let idn_pixi = f.get("meta-layer/meta-cide/recipes/libidn2/pixi.toml");
    assert!(idn_pixi.contains("gengetopt"));
    let tasn1 = f.get("meta-layer/meta-cide/recipes/libtasn1/conanfile.py");
    assert!(tasn1.contains("--disable-doc"));
    assert!(tasn1.contains("for target in (\"check\", \"test\"):"));
    assert!(tasn1.contains("self._make(directory, target)"));
    let psl = f.get("meta-layer/meta-cide/recipes/libpsl/conanfile.py");
    assert!(psl.contains("-Wl,-rpath-link,"));
    assert!(psl.contains("os.environ[\"CONDA_PREFIX\"]"));
    assert!(psl.contains("with self._test_environment().apply():"));
    assert!(psl.contains("meson.test()"));
}

#[test]
fn cide_wayland_assertions_and_freedesktop_exact_pin_fallback() {
    let f = Fixture::new();
    f.put("modules/graphics.modules", r#"[{"dir":"wayland","url":"https://example.org/wayland.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"cairo","url":"https://anongit.freedesktop.org/git/cairo.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    for name in ["wayland", "cairo"] {
        f.put(
            &format!("meta-layer/meta-cide/recipes/{name}/{name}.bb"),
            &format!("MODULE = \"graphics/{name}\"\ninherit simplemeson\n"),
        );
    }
    f.success(&["--recursive"]);
    let wayland = f.get("meta-layer/meta-cide/recipes/wayland/conanfile.py");
    assert!(wayland.contains("toolchain.b_ndebug = \"false\""));
    assert!(wayland.contains("meson.test()"));
    let cairo = f.get("meta-layer/meta-cide/recipes/cairo/conanfile.py");
    assert!(cairo.contains("https://anongit.freedesktop.org/git/cairo.git"));
    assert!(cairo.contains("https://gitlab.freedesktop.org/cairo/cairo.git"));
    assert!(
        cairo.contains("command + [\"https://gitlab.freedesktop.org/cairo/cairo.git\", revision]")
    );
    assert!(cairo.contains("if actual != revision:"));

    f.put("modules/graphicimage.modules", r#"[{"dir":"libultrahdr","url":"https://example.org/libultrahdr.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    f.put(
        "meta-layer/meta-cide/recipes/libultrahdr/libultrahdr.bb",
        "MODULE = \"graphicimage/libultrahdr\"\ninherit simplecmake\n",
    );
    f.success(&["--recursive", "--force"]);
    let ultra = f.get("meta-layer/meta-cide/recipes/libultrahdr/conanfile.py");
    assert!(ultra.contains("toolchain.extra_cxxflags.extend([\"-include\", \"cstdint\"])"));
}

#[test]
fn cide_googletest_exposes_real_static_components_and_clipper_tests() {
    let f = Fixture::new();
    f.put("modules/base.modules", r#"[{"dir":"googletest","url":"https://example.org/gtest.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"clipper2","url":"https://example.org/clipper2.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    for (name, depends) in [("googletest", ""), ("clipper2", "googletest")] {
        f.put(
            &format!("meta-layer/meta-cide/recipes/{name}/{name}.bb"),
            &format!("MODULE = \"base/{name}\"\ninherit simplecmake\nDEPEND = \"{depends}\"\n"),
        );
    }
    f.success(&["--recursive"]);
    let gtest = f.get("meta-layer/meta-cide/recipes/googletest/conanfile.py");
    assert!(gtest.contains("(\"gtest_main\", [\"gtest\"])"));
    assert!(gtest.contains("(\"gmock_main\", [\"gmock\"])"));
    assert!(gtest.contains("info.set_property(\"cmake_target_name\", \"GTest::\" + name)"));
    let clipper = f.get("meta-layer/meta-cide/recipes/clipper2/conanfile.py");
    assert!(clipper.contains("include(GoogleTest)"));
    assert!(!clipper.contains("cmake_target_aliases\", [\"GTest::gtest\"]"));
    assert!(clipper.contains("cmake.test()"));
}

#[test]
fn conan_version_normalization_is_consistent_in_recursive_graph() {
    let f = Fixture::new();
    f.put(
        "CMakeLists.txt",
        "cmake_minimum_required(VERSION 3.20)\nproject(example VERSION 1.2.3)\n",
    );
    f.success(&["--version", "1.2.3-DEV"]);
    assert!(f.get("conanfile.py").contains("version = \"1.2.3-dev\""));
    let bitbake = Fixture::new();
    bitbake.put("curl/curl_8.12.0-DEV.bb", "SRC_URI = \"git://example.org/curl.git;protocol=https\"\nSRCREV = \"0123456789abcdef0123456789abcdef01234567\"\ninherit cmake\n");
    bitbake.put("consumer/consumer_1.0.bb", "SRC_URI = \"git://example.org/consumer.git;protocol=https\"\nSRCREV = \"0123456789abcdef0123456789abcdef01234567\"\nDEPENDS = \"curl\"\ninherit cmake\n");
    bitbake.success(&["--recursive"]);
    let graph = bitbake.get("projectsetup-graph.json");
    assert!(graph.contains("curl/8.12.0-dev"));
    assert!(!graph.contains("\"curl/8.12.0-DEV\""));
    assert!(
        bitbake
            .get("consumer/conanfile.py")
            .contains("curl/8.12.0-dev")
    );
}

#[test]
fn cide_crypto_consumers_get_native_cmake_components_and_versions() {
    let f = Fixture::new();
    f.put("modules/crypt.modules", r#"[{"dir":"openssl","url":"https://example.org/openssl.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"libtommath","url":"https://example.org/libtommath.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"libtomcrypt","url":"https://example.org/libtomcrypt.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    for (name, build, depends) in [
        ("openssl", "simpleconfigure", ""),
        ("libtommath", "simplecmake", ""),
        ("libtomcrypt", "simplecmake", "libtommath openssl"),
    ] {
        f.put(
            &format!("meta-layer/meta-cide/recipes/{name}/{name}.bb"),
            &format!("MODULE = \"crypt/{name}\"\ninherit {build}\nDEPEND = \"{depends}\"\n"),
        );
    }
    f.success(&["--recursive"]);
    let ssl = f.get("meta-layer/meta-cide/recipes/openssl/conanfile.py");
    assert!(ssl.contains("(\"ssl\", \"ssl\", [\"crypto\"])"));
    assert!(ssl.contains("\"OpenSSL::SSL\" if component == \"ssl\" else \"OpenSSL::Crypto\""));
    assert!(ssl.contains("(\"lib\", \"lib64\")"));
    let math = f.get("meta-layer/meta-cide/recipes/libtommath/conanfile.py");
    let info = math.split("def package_info(self):").nth(1).unwrap();
    assert!(info.contains("libtommath-config-version.cmake"));
    assert!(info.contains("system_package_version"));
    assert!(info.contains("set_property(\"cmake_target_name\", \"libtommath\")"));
    assert!(info.contains("include/libtommath"));
}

#[test]
fn cide_legacy_tools_use_native_compiler_and_cmake_cache_options() {
    let f = Fixture::new();
    f.put("modules/ide.modules", r#"[{"dir":"abook","url":"https://example.org/abook.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"xpdf-4.00","url":"https://example.org/xpdf.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"tig","url":"https://example.org/tig.git","tool":"git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    f.put(
        "meta-layer/meta-cide/recipes/abook/abook.bb",
        "MODULE = \"ide/abook\"\ninherit simpleconfigure\n",
    );
    f.put("meta-layer/meta-cide/recipes/xpdf/xpdf.bb", "MODULE = \"ide/xpdf-4.00\"\ninherit simplecmake\nCMAKE_OPTIONS = \"-DCMAKE_POLICY_VERSION_MINIMUM=3.5\"\nNOWARN_CXX = \"-Wno-terminate\"\nCMAKE_CXX_FLAGS = \"${NOWARN_CXX}\"\npython do_patch() {\n    p = patcher.Patcher(s + '/goo/gmem.h', None)\n    p.replace('GMEM_EXCEP throw(GMemException)', 'GMEM_EXCEP noexcept')\n    p.write()\n}\n");
    f.put("meta-layer/meta-cide/recipes/tig/tig.bb", "MODULE = \"ide/tig\"\ninherit simplecmake\nCMAKE_C_FLAGS = \"-Wno-int-conversion -Wno-format-truncation\"\n");
    f.success(&["--recursive"]);
    assert!(
        f.get("meta-layer/meta-cide/recipes/abook/conanfile.py")
            .contains("-std=gnu17")
    );
    let xpdf = f.get("meta-layer/meta-cide/recipes/xpdf/conanfile.py");
    assert!(xpdf.contains("toolchain.cache_variables[\"CMAKE_POLICY_VERSION_MINIMUM\"] = \"3.5\""));
    assert!(!xpdf.contains("toolchain.variables[\"CMAKE_POLICY_VERSION_MINIMUM\"]"));
    assert!(xpdf.contains("toolchain.extra_cxxflags.extend([\"-Wno-terminate\"])"));
    assert!(xpdf.contains("work = self._prepare_overlay()"));
    assert!(xpdf.contains("contents.count(old) != 1"));
    assert!(xpdf.contains("contents.replace(old, \"GMEM_EXCEP noexcept\")"));
    assert!(f.get("meta-layer/meta-cide/recipes/tig/conanfile.py").contains("toolchain.extra_cflags.extend([\"-Wno-int-conversion\", \"-Wno-format-truncation\"])"));
    assert!(
        f.get("meta-layer/meta-cide/recipes/tig/conanfile.py")
            .contains("link_libraries(Iconv::Iconv)")
    );
    assert!(
        f.get("meta-layer/meta-cide/recipes/tig/pixi.toml")
            .contains("libiconv =")
    );
}

#[test]
fn split_cide_selects_transitive_host_and_tool_dependencies_and_is_relocatable() {
    let f = Fixture::new();
    let base = "cide/meta-layer/meta-cide/recipes";
    let pin = "0123456789abcdef0123456789abcdef01234567";
    let records = serde_json::json!([
        {"dir":"libpng","tool":"git","url":"https://example.org/png.git","commit":pin},
        {"dir":"wayland","tool":"git","url":"https://example.org/wayland.git","commit":pin,"sm":true,"freeze":true},
        {"dir":"xml","tool":"git","url":"https://example.org/xml.git","commit":pin},
        {"dir":"zlib","tool":"git","url":"https://example.org/zlib.git","commit":pin},
        {"dir":"scanner","tool":"git","url":"https://example.org/scanner.git","commit":pin},
        {"dir":"unrelated","tool":"git","url":"https://example.org/unrelated.git","commit":pin},
    ]);
    f.put("cide/modules/base.modules", &records.to_string());
    f.put("cide/modules/other.modules", "[]");
    for (name, class, deps) in [
        ("libpng", "simplecmake", "zlib"),
        ("wayland", "simplemeson", "xml scanner-native"),
        ("xml", "simplecmake", "zlib"),
        ("zlib", "simplecmake", ""),
        ("scanner", "simplemake", ""),
    ] {
        f.put(
            &format!("{base}/{name}/{name}.bb"),
            &format!(
                "MODULE = \"base/{name}\"\nPV = \"1.0\"\ninherit {class}\nDEPENDS = \"{deps}\"\n"
            ),
        );
    }
    // An unselected, ready nested recipe and its tools must not follow its parent.
    f.put(
        &format!("{base}/libpng/unrelated/unrelated.bb"),
        "MODULE = \"base/unrelated\"\ninherit simpleconfigure\nDEPENDS = \"bison\"\n",
    );
    f.put(&format!("{base}/libpng/files/data.patch"), "local patch\n");
    f.put(
        &format!("{base}/libpng/libpng.pc.json"),
        r#"{"meta":{"Version":"1.0"},"build":{"Libs":"-lpng"}}"#,
    );
    f.put(
        &format!("{base}/libpng/conanfile.py"),
        "stale source recipe",
    );
    f.put(&format!("{base}/libpng/pixi.lock"), "stale lock");
    f.put(&format!("{base}/libpng/build/cache"), "old build");
    f.put(
        &format!("{base}/libpng/.build-wrapper-cache/cache"),
        "old wrapper cache",
    );
    f.put("cide/modules/base/libpng/untracked", "old checkout");
    f.put("cide/LICENSE", "original license");
    f.put("cide/Justfile", "do-not-copy");
    f.put("cide/pixi.toml", "old root manifest");
    let args = [
        "cide",
        "--split",
        "subset",
        "--component",
        "libpng",
        "--component",
        "wayland/1.0",
        "--component",
        "libpng/1.0",
    ];
    let mut preview = args.to_vec();
    preview.push("--dry-run");
    let output = f.success(&preview);
    assert!(String::from_utf8_lossy(&output.stdout).contains("5 recipes (3 dependencies)"));
    assert!(!f.0.join("subset").exists());
    f.success(&args);
    assert_eq!(f.get("cide/pixi.toml"), "old root manifest");
    assert_eq!(
        f.get(&format!("{base}/libpng/conanfile.py")),
        "stale source recipe"
    );
    assert!(!f.0.join("cide/projectsetup-graph.json").exists());
    let graph: serde_json::Value =
        serde_json::from_str(&f.get("subset/projectsetup-graph.json")).unwrap();
    assert_eq!(graph["total"], 5);
    assert_eq!(graph["ready"], 5);
    assert_eq!(graph["blocked"], 0);
    assert_eq!(graph["source_catalog_size"], 6);
    assert_eq!(
        graph["selected_components"],
        serde_json::json!(["libpng/1.0", "wayland/1.0"])
    );
    let order: Vec<String> = serde_json::from_value(graph["build_order"].clone()).unwrap();
    let pos = |name: &str| order.iter().position(|r| r == name).unwrap();
    assert!(pos("zlib/1.0") < pos("libpng/1.0"));
    assert!(pos("zlib/1.0") < pos("xml/1.0"));
    assert!(pos("xml/1.0") < pos("wayland/1.0"));
    assert!(pos("scanner/1.0") < pos("wayland/1.0"));
    let root_conan = f.get("subset/conanfile.py");
    assert!(root_conan.contains("self.requires(\"libpng/1.0\")"));
    assert!(root_conan.contains("self.requires(\"wayland/1.0\")"));
    assert_eq!(root_conan.matches("self.requires(").count(), 2);
    let local = f.get("subset/build-wrapper.toml");
    assert_eq!(local.matches("meta-layer/meta-cide/recipes/").count(), 5);
    let root_pixi = f.get("subset/pixi.toml");
    assert!(
        root_pixi.contains("cmake = ")
            && root_pixi.contains("meson = ")
            && root_pixi.contains("make = ")
    );
    assert!(!root_pixi.contains("bison = "));
    let subbase = "subset/meta-layer/meta-cide/recipes";
    let wayland = f.get(&format!("{subbase}/wayland/conanfile.py"));
    assert!(wayland.contains("self.tool_requires(\"scanner/1.0\")"));
    assert!(wayland.contains("submodule\", \"update\", \"--init\", \"--recursive\""));
    assert!(!wayland.contains(f.0.join("cide").to_str().unwrap()));
    assert_eq!(
        f.get(&format!("{subbase}/libpng/files/data.patch")),
        "local patch\n"
    );
    for path in [
        "libpng/unrelated",
        "libpng/pixi.lock",
        "libpng/build",
        "libpng/.build-wrapper-cache",
    ] {
        assert!(!f.0.join(subbase).join(path).exists(), "{path}");
    }
    assert_eq!(f.get("subset/LICENSE"), "original license");
    assert!(!f.0.join("subset/Justfile").exists());
    assert!(!f.0.join("subset/modules/base").exists());
    assert!(!f.0.join("subset/modules/other.modules").exists());
    let modules: serde_json::Value =
        serde_json::from_str(&f.get("subset/modules/base.modules")).unwrap();
    assert_eq!(modules.as_array().unwrap().len(), 5);
    assert_eq!(modules[1], records[1]);
    let provenance: serde_json::Value =
        serde_json::from_str(&f.get("subset/projectsetup-split.json")).unwrap();
    assert_eq!(provenance["modules"]["base/wayland"], pin);
    assert_eq!(
        provenance["selected_components"],
        graph["selected_components"]
    );
    // The parent checkout can disappear; the subset can itself be discovered
    // and split by the same generator, with the original pins and metadata.
    fs::rename(f.0.join("cide"), f.0.join("moved-source")).unwrap();
    f.success(&["subset", "--recursive", "--dry-run"]);
    f.success(&["subset", "--split", "smaller", "--component", "libpng"]);
    let smaller: serde_json::Value =
        serde_json::from_str(&f.get("smaller/projectsetup-graph.json")).unwrap();
    assert_eq!(
        smaller["build_order"],
        serde_json::json!(["zlib/1.0", "libpng/1.0"])
    );
}

#[test]
fn split_cide_rejects_blocked_unknown_ambiguous_and_unsafe_destinations() {
    let f = Fixture::new();
    let base = "cide/meta-layer/meta-cide/recipes";
    f.put("cide/modules/base.modules", r#"[{"dir":"a","tool":"git","url":"https://example.org/a.git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"b","tool":"git","url":"https://example.org/b.git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    f.put(
        &format!("{base}/a/a.bb"),
        "MODULE = \"base/a\"\ninherit simplecmake\nDEPENDS = \"b\"\n",
    );
    f.put(
        &format!("{base}/b/b.bb"),
        "MODULE = \"base/b\"\ninherit simplemeson\nDEPENDS = \"missing\"\n",
    );
    let out = f.run(&["cide", "--split", "subset", "--component", "a"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("incomplete dependency closure")
            && stderr.contains("unresolved dependency missing")
    );
    assert!(!f.0.join("subset").exists());
    assert!(!f.0.join("cide/conanfile.py").exists());
    let out = f.run(&["cide", "--split", "subset", "--component", "unknown"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown CIDE component"));
    assert!(!f.0.join("subset").exists());
    let out = f.run(&[
        "cide",
        "--split",
        "subset",
        "--component",
        "a",
        "--allow-partial",
    ]);
    assert!(!out.status.success());
    assert!(!f.0.join("subset").exists());
    // Explicit overrides may resolve an external Conan dependency; they do
    // not introduce a fictitious local recipe or module.
    f.put("existing/marker", "keep me");
    let args = ["--component", "a", "--require", "missing=external/2.0"];
    for target in ["existing", "cide/inside"] {
        let mut command = vec!["cide", "--split", target];
        command.extend(args);
        assert!(!f.run(&command).status.success());
    }
    assert_eq!(f.get("existing/marker"), "keep me");
    assert!(!f.0.join("cide/inside").exists());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            f.0.join("existing/marker"),
            f.0.join(format!("{base}/a/escape")),
        )
        .unwrap();
        let mut command = vec!["cide", "--split", "subset"];
        command.extend(args);
        let out = f.run(&command);
        assert!(String::from_utf8_lossy(&out.stderr).contains("refusing symlink"));
        assert!(!f.0.join("subset").exists());
        fs::remove_file(f.0.join(format!("{base}/a/escape"))).unwrap();
    }
    let mut command = vec!["cide", "--split", "subset"];
    command.extend(args);
    f.success(&command);
    assert!(
        f.get("subset/meta-layer/meta-cide/recipes/b/conanfile.py")
            .contains("self.requires(\"external/2.0\")")
    );
    let provenance: serde_json::Value =
        serde_json::from_str(&f.get("subset/projectsetup-split.json")).unwrap();
    assert_eq!(provenance["require_overrides"]["missing"], "external/2.0");
    f.put(
        &format!("{base}/other/a.bb"),
        "MODULE = \"base/a\"\ninherit simplecmake\n",
    );
    let out = f.run(&["cide", "--split", "ambiguous", "--component", "a"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("ambiguous CIDE component"));
    assert!(!f.0.join("ambiguous").exists());
}

#[test]
fn split_cide_copies_auxiliary_gnulib_source_pin_without_adding_a_package() {
    let f = Fixture::new();
    f.put("cide/modules/base.modules", r#"[{"dir":"libidn2","tool":"git","url":"https://example.org/idn2.git","commit":"0123456789abcdef0123456789abcdef01234567"},{"dir":"gnulib","tool":"git","url":"https://example.org/gnulib.git","commit":"abcdef0123456789abcdef0123456789abcdef01"},{"dir":"unused","tool":"git","url":"https://example.org/unused.git","commit":"0123456789abcdef0123456789abcdef01234567"}]"#);
    f.put("cide/meta-layer/meta-cide/recipes/libidn2/libidn2.bb", "MODULE = \"base/libidn2\"\ninherit simpleconfigure\npython do_patch() {\n    os.environ['GNULIB_SRCDIR'] = md + '/base/gnulib'\n    bb.build.exec_func('do_autotools_autogen', d)\n}\n");
    f.success(&["cide", "--split", "subset", "--component", "libidn2"]);
    let graph: serde_json::Value =
        serde_json::from_str(&f.get("subset/projectsetup-graph.json")).unwrap();
    assert_eq!(graph["total"], 1);
    let modules: serde_json::Value =
        serde_json::from_str(&f.get("subset/modules/base.modules")).unwrap();
    assert_eq!(modules.as_array().unwrap().len(), 2);
    assert_eq!(modules[1]["dir"], "gnulib");
    assert!(
        f.get("subset/meta-layer/meta-cide/recipes/libidn2/conanfile.py")
            .contains("abcdef0123456789abcdef0123456789abcdef01")
    );
}

#[test]
fn validation_creates_missing_default_profile_once_before_parallel_workers() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    f.put("a/a.bb", &pinned_bb("cmake", ""));
    f.put("b/b.bb", &pinned_bb("cmake", ""));
    f.success(&["--recursive"]);
    // Fake executables only in this test: make a profile-detection race
    // deterministic by refusing a second attempt, and require every worker
    // to see the profile before it starts.
    f.put("fake-pixi", "#!/bin/sh\ncase \"$*\" in\n  *'profile list'*) printf '[]\\n';;\n  *'profile detect'*) test ! -e \"$CONAN_HOME/profiles/default\" || exit 9; mkdir -p \"$CONAN_HOME/profiles\"; printf 'default-profile\\n' > \"$CONAN_HOME/profiles/default\"; printf 'detected\\n' >> \"$CONAN_HOME/detections\";;\n  *) exit 10;;\nesac\n");
    f.put("fake-wrapper", "#!/bin/sh\ntest -f \"$CONAN_HOME/profiles/default\" || exit 11\nprintf '[BLT] Nothing to do.\\n'\n");
    for file in ["fake-pixi", "fake-wrapper"] {
        fs::set_permissions(f.0.join(file), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_projectsetup"))
            .current_dir(&f.0)
            .env("PIXI_BIN", f.0.join("fake-pixi"))
            .args(["--validate", "--jobs", "2", "--wrapper"])
            .arg(f.0.join("fake-wrapper"))
            .output()
            .unwrap()
    };
    let result = run();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        f.get(".projectsetup-validation/conan-home/detections"),
        "detected\n"
    );
    assert!(run().status.success());
    assert_eq!(
        f.get(".projectsetup-validation/conan-home/detections"),
        "detected\n"
    );
    let state: serde_json::Value =
        serde_json::from_str(&f.get(".projectsetup-validation/state.json")).unwrap();
    assert_eq!(state["recipes"]["a/1.2.3"]["repeat_skipped"], true);
    assert_eq!(state["recipes"]["b/1.2.3"]["repeat_skipped"], true);
}
