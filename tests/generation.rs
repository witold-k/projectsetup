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
python () {
    from bbdepend import BBDepend as BD
    BD.depends(d, "meson pcre2")
}
# DEPENDS += "commented"
"#,
    );
    f.success(&["--system", "bitbake", "--recipe", "widget_2.1.bb"]);
    let recipe = f.get("conanfile.py");
    for name in ["zlib", "libffi", "openssl", "libxml2", "meson", "pcre2"] {
        assert!(
            recipe.contains(&format!("BitBake build dependency: {name}\n")),
            "{name} missing:\n{recipe}"
        );
    }
    for name in ["obsolete", "machine-only", "VARIABLE", "commented"] {
        assert!(!recipe.contains(&format!("BitBake build dependency: {name}\n")));
    }
    assert!(recipe.contains("name = \"widget\""));
    assert!(recipe.contains("version = \"2.1\""));
    assert!(recipe.contains("[\"bitbake\", \"widget\"]"));
    assert!(f.get("pixi.toml").contains("'bitbake' 'widget'"));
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
fn cide_root_delegates_to_existing_just_workflow() {
    let f = Fixture::new();
    f.put("Justfile", "build:\n    echo build\n");
    f.put(
        "meta-layer/meta-cide/recipes-base/glib/glib.bb",
        "inherit simplemeson\n",
    );
    f.success(&[]);
    assert!(f.get("conanfile.py").contains("[\"just\", \"build\"]"));
    assert!(f.get("pixi.toml").contains("'just' 'build'"));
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
fn cide_recipe_path_detects_owning_root_and_target() {
    let f = Fixture::new();
    f.put("Justfile", "target name:\n    echo {{name}}\n");
    f.put(
        "meta-layer/meta-cide/recipes-base/glib/glib.bb",
        "inherit simplemeson\npython () {\n    BD.depends(d, \"meson pcre2 zlib libffi\")\n}\n",
    );
    f.success(&["meta-layer/meta-cide/recipes-base/glib/glib.bb"]);
    let recipe = f.get("conanfile.py");
    assert!(recipe.contains("[\"just\", \"target\", \"glib\"]"));
    assert!(recipe.contains("BitBake build dependency: pcre2"));
    assert!(
        !f.0.join("meta-layer/meta-cide/recipes-base/glib/conanfile.py")
            .exists()
    );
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
