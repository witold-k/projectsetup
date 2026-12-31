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
