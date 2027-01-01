use crate::{Result, valid_word};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    Meson,
    Cmake,
    Bitbake,
    Autotools,
    Make,
}
impl System {
    pub fn parse(name: &str) -> Result<Self> {
        match name {
            "meson" => Ok(Self::Meson),
            "cmake" => Ok(Self::Cmake),
            "bitbake" => Ok(Self::Bitbake),
            "autotools" | "autoconf" | "configure" => Ok(Self::Autotools),
            "make" => Ok(Self::Make),
            _ => Err(format!("unknown build system: {name}")),
        }
    }
}

#[derive(Default)]
pub struct Metadata {
    pub name: Option<String>,
    pub version: Option<String>,
    pub license: Option<String>,
    pub meson_version: Option<String>,
    pub cmake_version: Option<String>,
    pub dependencies: BTreeSet<String>,
    pub cmake_packages: BTreeSet<String>,
    pub cmake_link_targets: BTreeSet<String>,
    pub cmake_dependency_names: BTreeMap<String, String>,
    pub cmake_dependency_aliases: BTreeMap<String, BTreeSet<String>>,
    cmake_defined_libraries: BTreeSet<String>,
    cmake_defined_targets: BTreeSet<String>,
    cmake_installed_targets: BTreeSet<String>,
    pub libraries: BTreeSet<String>,
    pub source_patterns: BTreeSet<String>,
    pub warnings: Vec<String>,
    pub package_requires: Vec<String>,
    pub package_defines: Vec<String>,
    pub package_system_libs: Vec<String>,
    pub package_includedirs: BTreeSet<String>,
    pub pkg_config_name: Option<String>,
    pub pkg_config_aliases: BTreeSet<String>,
    pub cmake_file_name: Option<String>,
    pub cmake_target_name: Option<String>,
    pub bb_classes: BTreeSet<String>,
    pub bb_variables: BTreeMap<String, String>,
    pub bb_sha256: Option<String>,
    pub bb_custom_tasks: bool,
    pub pixi_build_tools: BTreeSet<String>,
}

/// CIDE owns the build environment for every recipe in its layer, not just
/// for calls made from the checkout root.
pub fn cide_root(path: &Path) -> Option<&Path> {
    path.ancestors()
        .find(|p| p.join("meta-layer/meta-cide").is_dir())
}

/// The nearest enclosing initialized workspace wins; retain all candidates at
/// that level so callers can report ambiguous build directory selections.
pub fn enclosing_bitbake_dirs(path: &Path) -> Vec<PathBuf> {
    path.ancestors()
        .map(initialized_bitbake_dirs)
        .find(|dirs| !dirs.is_empty())
        .unwrap_or_default()
}

pub fn initialized_bitbake_dirs(root: &Path) -> Vec<PathBuf> {
    [".", "build", "meta-layer/build"]
        .into_iter()
        .map(|dir| root.join(dir))
        .filter(|dir| {
            dir.join("conf/local.conf").is_file() && dir.join("conf/bblayers.conf").is_file()
        })
        .collect()
}

pub fn detect(root: &Path, selected: Option<System>, recipe: bool) -> Result<System> {
    let meson = root.join("meson.build").is_file();
    let cmake = root.join("CMakeLists.txt").is_file();
    let autotools = ["configure", "configure.ac", "configure.in"]
        .iter()
        .any(|f| root.join(f).is_file());
    let make = ["GNUmakefile", "makefile", "Makefile"]
        .iter()
        .any(|f| root.join(f).is_file());
    if let Some(system) = selected {
        if (system == System::Meson && !meson)
            || (system == System::Cmake && !cmake)
            || (system == System::Autotools && !autotools)
            || (system == System::Make && !make)
        {
            return Err("selected native build file does not exist".into());
        }
        return Ok(system);
    }
    if !meson && !cmake && !recipe && autotools {
        return Ok(System::Autotools);
    }
    if !meson
        && !cmake
        && !recipe
        && make
        && !root.join("meta-layer/meta-cide").is_dir()
        && !root.join("conf/bblayers.conf").is_file()
    {
        return Ok(System::Make);
    }
    let bitbake = !meson
        && !cmake
        && (recipe
            || root.join("conf/bblayers.conf").is_file()
            || !initialized_bitbake_dirs(root).is_empty()
            || root.join("meta-layer/meta-cide").is_dir()
            || !find_recipes(root)?.is_empty());
    match (meson, cmake, bitbake) {
        (true, false, _) => Ok(System::Meson),
        (false, true, _) => Ok(System::Cmake),
        (false, false, true) => Ok(System::Bitbake),
        (true, true, _) => {
            if let Ok(source) = fs::read_to_string(root.join("conanfile.py")) {
                let words = tokens(&source, false);
                let meson = words
                    .iter()
                    .any(|t| !t.quoted && t.value == "MesonToolchain");
                let cmake = words
                    .iter()
                    .any(|t| !t.quoted && t.value == "CMakeToolchain");
                if meson != cmake {
                    return Ok(if meson { System::Meson } else { System::Cmake });
                }
            }
            Err("both Meson and CMake are present; specify --system".into())
        }
        _ => Err("no Meson, CMake, Autotools, Make or BitBake project detected".into()),
    }
}

fn read(path: &Path) -> Result<String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn ignored_dir(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "build"
                | "target"
                | "tmp"
                | "downloads"
                | "sstate-cache"
                | "test_package"
                | "conan-recipes"
                | "subprojects"
                | "CMakeFiles"
                | "node_modules"
        )
        || name.starts_with("build-")
        || name.starts_with("cmake-build-")
}

pub fn find_recipes(root: &Path) -> Result<Vec<PathBuf>> {
    fn walk(dir: &Path, result: &mut Vec<PathBuf>) -> Result<()> {
        for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            let ty = entry.file_type().map_err(|e| e.to_string())?;
            if ty.is_dir() && !ignored_dir(&entry.file_name().to_string_lossy()) {
                walk(&entry.path(), result)?;
            } else if ty.is_file() && entry.path().extension().is_some_and(|e| e == "bb") {
                result.push(entry.path());
            }
        }
        Ok(())
    }
    let mut recipes = Vec::new();
    walk(root, &mut recipes)?;
    recipes.sort();
    Ok(recipes)
}

pub fn recipe_identity(path: &Path) -> (String, Option<String>) {
    let stem = path
        .file_stem()
        .and_then(|v| v.to_str())
        .unwrap_or("recipe");
    match stem.rsplit_once('_') {
        Some((name, version)) => (name.into(), valid_word(version).then(|| version.into())),
        None => (stem.into(), None),
    }
}

// A restricted lexical reader for static native build-system calls. Dynamic
// expressions are deliberately not evaluated. Comments and quoted strings do
// not introduce fictitious calls.
#[derive(Clone, Debug)]
struct Token {
    value: String,
    quoted: bool,
}

fn tokens(source: &str, cmake: bool) -> Vec<Token> {
    let mut result = Vec::new();
    let mut rest = source;
    while let Some(c) = rest.chars().next() {
        let n = c.len_utf8();
        if c.is_whitespace() {
            rest = &rest[n..];
            continue;
        }
        if cmake && (c == '[' || rest.starts_with("#[")) {
            let candidate = rest.strip_prefix('#').unwrap_or(rest);
            let equals = candidate[1..].bytes().take_while(|b| *b == b'=').count();
            if candidate.as_bytes().get(equals + 1) == Some(&b'[') {
                let delimiter = format!("]{}]", "=".repeat(equals));
                let body = &candidate[equals + 2..];
                if let Some(end) = body.find(&delimiter) {
                    if c != '#' {
                        result.push(Token {
                            value: body[..end].into(),
                            quoted: true,
                        });
                    }
                    rest = &body[end + delimiter.len()..];
                    continue;
                }
                break;
            }
        }
        if c == '#' {
            rest = rest.split_once('\n').map_or("", |(_, after)| after);
            continue;
        }
        if c == '"' || (c == '\'' && !cmake) {
            let triple = !cmake && rest.starts_with(&c.to_string().repeat(3));
            let delim = c.to_string().repeat(if triple { 3 } else { 1 });
            rest = &rest[delim.len()..];
            let mut value = String::new();
            while !rest.is_empty() && !rest.starts_with(&delim) {
                let ch = rest.chars().next().unwrap();
                rest = &rest[ch.len_utf8()..];
                if ch == '\\' && !rest.is_empty() {
                    let escaped = rest.chars().next().unwrap();
                    value.push(escaped);
                    rest = &rest[escaped.len_utf8()..];
                } else {
                    value.push(ch);
                }
            }
            if rest.is_empty() {
                break;
            }
            rest = &rest[delim.len()..];
            result.push(Token {
                value,
                quoted: true,
            });
            continue;
        }
        if matches!(c, '(' | ')') || (!cmake && matches!(c, ',' | ':' | '[' | ']' | '=' | '+')) {
            result.push(Token {
                value: c.to_string(),
                quoted: false,
            });
            rest = &rest[n..];
            continue;
        }
        let end = rest
            .char_indices()
            .skip(1)
            .find(|(_, ch)| {
                ch.is_whitespace()
                    || matches!(ch, '(' | ')' | '#' | '"')
                    || (!cmake && matches!(ch, ',' | '\'' | '[' | ']' | '=' | ':' | '+'))
            })
            .map_or(rest.len(), |(i, _)| i);
        result.push(Token {
            value: rest[..end].into(),
            quoted: false,
        });
        rest = &rest[end..];
    }
    result
}

fn calls(tokens: &[Token]) -> impl Iterator<Item = (&str, &[Token])> {
    tokens.iter().enumerate().filter_map(move |(i, token)| {
        if token.quoted || tokens.get(i + 1).is_none_or(|t| t.quoted || t.value != "(") {
            return None;
        }
        let mut depth = 1;
        for (j, t) in tokens.iter().enumerate().skip(i + 2) {
            if !t.quoted && t.value == "(" {
                depth += 1;
            }
            if !t.quoted && t.value == ")" {
                depth -= 1;
                if depth == 0 {
                    return Some((token.value.as_str(), &tokens[i + 2..j]));
                }
            }
        }
        None
    })
}
// Resolve only simple literal set() assignments before the root project().
// Stop at any other command: arbitrary CMake evaluation, conditional
// assignments, cache values and includes are not version evidence.
fn cmake_project_version(tokens: &[Token]) -> Option<String> {
    fn expand(value: &str, values: &BTreeMap<String, String>) -> Option<String> {
        let mut result = String::new();
        let mut rest = value;
        while let Some((prefix, after)) = rest.split_once("${") {
            result.push_str(prefix);
            let (name, tail) = after.split_once('}')?;
            result.push_str(values.get(name)?);
            rest = tail;
        }
        result.push_str(rest);
        valid_word(&result).then_some(result)
    }

    let mut values = BTreeMap::new();
    for (call, args) in calls(tokens) {
        match call.to_ascii_lowercase().as_str() {
            "cmake_minimum_required" => {}
            "set" if args.len() == 2 && valid_word(&args[0].value) => {
                let value = expand(&args[1].value, &values)?;
                values.insert(args[0].value.clone(), value);
            }
            "project" => {
                let version = expand(keyword(args, "VERSION", true)?, &values)?;
                return (version
                    .split('.')
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())))
                .then_some(version);
            }
            _ => return None,
        }
    }
    None
}

fn keyword<'a>(args: &'a [Token], word: &str, cmake: bool) -> Option<&'a str> {
    args.iter().enumerate().find_map(|(i, t)| {
        if t.quoted || !t.value.eq_ignore_ascii_case(word) {
            return None;
        }
        let offset = if cmake {
            1
        } else if args.get(i + 1).is_some_and(|t| t.value == ":") {
            2
        } else {
            return None;
        };
        args.get(i + offset)
            .filter(|v| cmake || v.quoted)
            .map(|v| v.value.as_str())
    })
}

pub fn native(root: &Path, system: System, metadata: &mut Metadata) -> Result<()> {
    if matches!(system, System::Autotools | System::Make) {
        return make_metadata(root, system, metadata);
    }
    fn visit(
        root: &Path,
        path: &Path,
        system: System,
        seen: &mut BTreeSet<PathBuf>,
        m: &mut Metadata,
    ) -> Result<()> {
        let path = path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if !path.starts_with(root) {
            return Err(format!("build file escapes project: {}", path.display()));
        }
        if !seen.insert(path.clone()) {
            return Ok(());
        }
        let root_file = path.parent() == Some(root);
        let relative = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        m.source_patterns.insert(relative.clone());
        if let Some((dir, _)) = relative.split_once('/') {
            m.source_patterns.insert(format!("{dir}/*"));
        }
        let cmake = system == System::Cmake;
        let source = read(&path)?;
        let tokens = tokens(&source, cmake);
        for (call, args) in calls(&tokens) {
            let call = if cmake {
                call.to_ascii_lowercase()
            } else {
                call.to_owned()
            };
            let first = args
                .first()
                .filter(|t| (cmake || t.quoted) && valid_word(&t.value))
                .map(|t| t.value.as_str());
            match call.as_str() {
                "project" if root_file && m.name.is_none() => {
                    m.name = first.map(str::to_owned);
                    m.version = keyword(args, "version", cmake)
                        .filter(|s| valid_word(s))
                        .map(str::to_owned)
                        .or_else(|| cmake.then(|| cmake_project_version(&tokens)).flatten());
                    if !cmake {
                        m.license = keyword(args, "license", false).map(str::to_owned);
                        m.meson_version = keyword(args, "meson_version", false).map(str::to_owned);
                    }
                }
                "cmake_minimum_required" if cmake => {
                    m.cmake_version = keyword(args, "VERSION", true)
                        .filter(|s| valid_word(s))
                        .map(str::to_owned);
                }
                "dependency" if !cmake => {
                    if let Some(name) = first {
                        m.dependencies.insert(name.into());
                    } else {
                        m.warnings
                            .push(format!("dynamic dependency in {relative}; review manually"));
                    }
                }
                "find_package" if cmake => {
                    if let Some(name) = first {
                        m.dependencies.insert(name.into());
                        m.cmake_packages.insert(name.into());
                    } else {
                        m.warnings.push(format!(
                            "dynamic find_package in {relative}; review manually"
                        ));
                    }
                }
                // CMake projects can store imported link targets in a
                // variable (libpng's PNG_LINK_LIBRARIES is one example).
                // Only collect explicitly namespaced targets from set/list;
                // ordinary variable values are not library evidence.
                "set" | "list" if cmake => {
                    for arg in args.iter().skip(1) {
                        if arg
                            .value
                            .split_once("::")
                            .is_some_and(|(namespace, target)| {
                                valid_word(namespace) && valid_word(target)
                            })
                        {
                            m.cmake_link_targets.insert(arg.value.clone());
                        }
                    }
                }
                "target_link_libraries" if cmake => {
                    for arg in args.iter().skip(1) {
                        if valid_word(&arg.value)
                            || arg
                                .value
                                .split_once("::")
                                .is_some_and(|(namespace, target)| {
                                    valid_word(namespace) && valid_word(target)
                                })
                        {
                            m.cmake_link_targets.insert(arg.value.clone());
                        }
                    }
                }
                "pkg_check_modules" | "pkg_search_module" if cmake => {
                    for arg in args.iter().skip(1) {
                        if matches!(
                            arg.value.as_str(),
                            "REQUIRED"
                                | "QUIET"
                                | "IMPORTED_TARGET"
                                | "GLOBAL"
                                | "NO_CMAKE_PATH"
                                | "NO_CMAKE_ENVIRONMENT_PATH"
                        ) {
                            continue;
                        }
                        let name = arg.value.split(['<', '>', '=']).next().unwrap_or("");
                        if valid_word(name) {
                            m.dependencies.insert(name.into());
                        }
                    }
                }
                "library" | "static_library" | "shared_library" if !cmake => {
                    if args.windows(3).any(|w| {
                        w[0].value == "install" && w[1].value == ":" && w[2].value == "true"
                    }) && let Some(name) = first
                    {
                        m.libraries.insert(name.into());
                    }
                }
                "add_executable" if cmake => {
                    if let Some(name) = args.first() {
                        m.cmake_defined_targets.insert(name.value.clone());
                    }
                }
                "add_library" if cmake => {
                    if let Some(name) = args.first() {
                        m.cmake_defined_targets.insert(name.value.clone());
                    }
                    if let Some(name) = first
                        && !args.iter().any(|t| {
                            matches!(
                                t.value.as_str(),
                                "ALIAS" | "IMPORTED" | "INTERFACE" | "OBJECT" | "MODULE"
                            )
                        })
                    {
                        m.cmake_defined_libraries.insert(name.into());
                    }
                }
                "install"
                    if cmake
                        && args
                            .first()
                            .is_some_and(|t| t.value.eq_ignore_ascii_case("TARGETS")) =>
                {
                    // Library declarations and installation rules can be in
                    // different CMakeLists files (e.g. src/ vs the root).
                    for target in args.iter().skip(1).take_while(|t| {
                        !matches!(
                            t.value.as_str(),
                            "EXPORT"
                                | "RUNTIME"
                                | "LIBRARY"
                                | "ARCHIVE"
                                | "FRAMEWORK"
                                | "BUNDLE"
                                | "PUBLIC_HEADER"
                                | "PRIVATE_HEADER"
                                | "RESOURCE"
                                | "FILE_SET"
                                | "CXX_MODULES_BMI"
                                | "INCLUDES"
                                | "DESTINATION"
                                | "COMPONENT"
                                | "NAMELINK_COMPONENT"
                                | "PERMISSIONS"
                                | "CONFIGURATIONS"
                                | "OPTIONAL"
                                | "EXCLUDE_FROM_ALL"
                                | "NAMELINK_ONLY"
                                | "NAMELINK_SKIP"
                                | "RUNTIME_DEPENDENCIES"
                                | "RUNTIME_DEPENDENCY_SET"
                        )
                    }) {
                        if valid_word(&target.value) {
                            m.cmake_installed_targets.insert(target.value.clone());
                        }
                    }
                }
                "subdir" | "add_subdirectory" | "include" => {
                    if call == "include" && !cmake {
                        continue;
                    }
                    if let Some(arg) = args
                        .first()
                        .filter(|v| (cmake || v.quoted) && !v.value.contains('$'))
                    {
                        let parent = path.parent().unwrap();
                        let child = if call == "include" {
                            parent.join(&arg.value)
                        } else {
                            parent.join(&arg.value).join(if cmake {
                                "CMakeLists.txt"
                            } else {
                                "meson.build"
                            })
                        };
                        if child.is_file() {
                            visit(root, &child, system, seen, m)?;
                        } else if call != "include" {
                            m.warnings.push(format!(
                                "cannot resolve subdirectory {} in {relative}",
                                arg.value
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    let file = if system == System::Meson {
        "meson.build"
    } else {
        "CMakeLists.txt"
    };
    visit(
        root,
        &root.join(file),
        system,
        &mut BTreeSet::new(),
        metadata,
    )?;
    if system == System::Cmake {
        metadata
            .cmake_link_targets
            .retain(|t| !metadata.cmake_defined_targets.contains(t));
        metadata.libraries.extend(
            metadata
                .cmake_defined_libraries
                .intersection(&metadata.cmake_installed_targets)
                .cloned(),
        );
        for lib in &metadata.libraries {
            if let Some(base) = lib.strip_suffix("-static")
                && metadata.libraries.contains(base)
            {
                metadata.warnings.push(format!("both {base} and {lib} are installed; choose --library if consumers should link only one variant"));
            }
        }
    }
    // Include conventional source trees and root source files. Unusual
    // asset/configuration trees can be added explicitly using --export.
    for entry in fs::read_dir(root).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir()
            && matches!(
                name.as_str(),
                "src"
                    | "source"
                    | "include"
                    | "main"
                    | "test"
                    | "tests"
                    | "cmake"
                    | "lib"
                    | "app"
                    | "apps"
                    | "examples"
                    | "collect"
                    | "data"
                    | "resources"
                    | "subprojects"
            )
        {
            metadata.source_patterns.insert(format!("{name}/*"));
        } else if kind.is_file()
            && (matches!(
                name.as_str(),
                "meson.options" | "meson_options.txt" | "CMakePresets.json" | "LICENSE" | "COPYING"
            ) || entry
                .path()
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| {
                    matches!(
                        s,
                        "c" | "cc" | "cpp" | "cxx" | "h" | "hpp" | "hxx" | "in" | "cmake" | "S"
                    )
                }))
        {
            metadata.source_patterns.insert(name);
        }
    }
    Ok(())
}

// A small literal reader, not an M4/Make evaluator. Copy only real source
// entries and never traverse generated output directories or directory links.
fn make_metadata(root: &Path, system: System, meta: &mut Metadata) -> Result<()> {
    if system == System::Autotools {
        for name in ["configure.ac", "configure.in"] {
            if let Ok(source) = fs::read_to_string(root.join(name)) {
                if let Some(args) = source
                    .lines()
                    .map(str::trim)
                    .find_map(|line| line.strip_prefix("AC_INIT("))
                    && let Some((name, version)) = args.split_once(',')
                {
                    let literal =
                        |value: &str| value.trim().trim_matches(['[', ']', '"', '\'']).to_owned();
                    let name = literal(name);
                    let version = literal(version.split([',', ')']).next().unwrap_or(""));
                    if valid_word(&name) {
                        meta.name = Some(name);
                    }
                    if valid_word(&version) {
                        meta.version = Some(version);
                    }
                }
                break;
            }
        }
    }
    for file in ["GNUmakefile", "makefile", "Makefile", "configure"] {
        if let Ok(source) = fs::read_to_string(root.join(file)) {
            for line in source.lines() {
                if let Some((key, value)) = line.split_once('=') {
                    let value = value.trim().trim_matches(['"', '\'']);
                    if matches!(
                        key.trim().trim_end_matches([':', '?']),
                        "VERSION" | "PACKAGE_VERSION"
                    ) && valid_word(value)
                    {
                        meta.version.get_or_insert_with(|| value.to_owned());
                    }
                }
            }
        }
    }
    for entry in fs::read_dir(root).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if ignored_dir(&name)
            || matches!(
                name.as_str(),
                "conanfile.py"
                    | "conanfile.txt"
                    | "pixi.toml"
                    | "pixi.lock"
                    | "build-wrapper.toml"
                    | "projectsetup-graph.json"
            )
        {
            continue;
        }
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_file() {
            meta.source_patterns.insert(name);
        } else if kind.is_dir() {
            meta.source_patterns.insert(format!("{name}/*"));
        }
    }
    Ok(())
}

pub fn bitbake(path: &Path, metadata: &mut Metadata) -> Result<()> {
    let source = read(path)?;
    let source = format!("{source}\n");
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_bitbake::LANGUAGE.into())
        .map_err(|e| e.to_string())?;
    let tree = parser
        .parse(&source, None)
        .ok_or("BitBake parser returned no tree")?;
    let root = tree.root_node();
    let text = |node: tree_sitter::Node<'_>| node.utf8_text(source.as_bytes()).unwrap_or("");
    if root.has_error() {
        metadata.warnings.push(format!("{}: BitBake grammar reported syntax errors; only recognized literal metadata was collected", path.display()));
    }
    // Collect only literal, unconditional local variables. BitBake '=' is
    // lazy; later declarations can supply earlier DEPENDS expansions.
    let mut variables = BTreeMap::new();
    let mut weak = BTreeMap::new();
    let mut blocked = BTreeSet::new();
    let mut variable_cursor = root.walk();
    for node in root.named_children(&mut variable_cursor) {
        if node.kind() != "variable_assignment" || node.has_error() {
            continue;
        }
        let Some(lhs) = node.named_child(0) else {
            continue;
        };
        let key = text(lhs);
        let Some(op_node) = node.child_by_field_name("operator") else {
            continue;
        };
        if !valid_word(key) || matches!(key, "DEPENDS" | "DEPEND") {
            continue;
        }
        let modifier = source[lhs.end_byte()..op_node.start_byte()].trim();
        if !modifier.is_empty() {
            if !modifier.starts_with('[') {
                blocked.insert(key.to_owned());
            }
            continue;
        }
        let raw = source[op_node.end_byte()..node.end_byte()].trim();
        if let Some(value) = literal(raw) {
            match text(op_node) {
                "=" => {
                    variables.insert(key.to_owned(), value);
                }
                "?=" => {
                    variables.entry(key.to_owned()).or_insert(value);
                }
                "??=" => {
                    weak.insert(key.to_owned(), value);
                }
                _ => {
                    blocked.insert(key.to_owned());
                }
            }
        } else {
            blocked.insert(key.to_owned());
        }
    }
    for (key, value) in weak {
        variables.entry(key).or_insert(value);
    }
    variables.retain(|key, _| !blocked.contains(key));
    let (fallback_name, fallback_version) = recipe_identity(path);
    variables.entry("PN".into()).or_insert(fallback_name);
    if let Some(version) = fallback_version {
        variables.entry("PV".into()).or_insert(version);
    }
    for key in [
        "MODULE",
        "S",
        "SRC_URI",
        "SRCREV",
        "EXTRA_OECMAKE",
        "EXTRA_OEMESON",
        "CMAKE_OPTIONS",
        "CMAKE_C_FLAGS",
        "CMAKE_CXX_FLAGS",
        "MESON_OPTIONS",
        "EXTRA_OECONF",
        "EXTRA_OEMAKE",
        "CONFIGURE_OPTIONS",
        "CONFIGURE_COMMAND",
        "CONFIGURE_COPY_SRC",
        "CONFIGURE_CONFIGURE_DIR",
        "CONFIGURE_BUILD_DIR",
        "CONFIGURE_MAKE_OPTIONS",
        "MAKE_MAKE_OPTIONS",
        "MAKE_SRC_DIR",
        "CONFIGURE_CFLAGS",
        "CONFIGURE_CXXFLAGS",
        "CONFIGURE_CPPFLAGS",
        "CONFIGURE_LDFLAGS",
        "CONFIGURE_LIBS",
        "MAKE_CFLAGS",
        "MAKE_CXXFLAGS",
        "MAKE_LDFLAGS",
        "DEPEND_LIST",
        "SKIP_BUILD",
    ] {
        if let Some(value) = variables.get(key) {
            metadata.bb_variables.insert(
                key.into(),
                expand_static(value, &variables, &mut BTreeSet::new(), 0),
            );
        }
    }
    let (name, version) = recipe_identity(path);
    let mut pn = Some(name);
    let mut pv = version;
    let mut license = None;
    #[derive(Default)]
    struct DependencyAssignments {
        strong: Option<BTreeSet<String>>,
        weak: Option<BTreeSet<String>>,
        append: BTreeSet<String>,
        remove: BTreeSet<String>,
    }
    let mut assignments: BTreeMap<String, DependencyAssignments> = BTreeMap::new();
    let mut cursor = root.walk();
    for node in root.named_children(&mut cursor) {
        let task = text(node).trim_start();
        if task.starts_with("python do_") || (task.starts_with("do_") && task.contains("()")) {
            metadata.bb_custom_tasks = true;
        }
        match node.kind() {
            "variable_assignment" if !node.has_error() => {
                let Some(lhs) = node.named_child(0) else {
                    continue;
                };
                let key = text(lhs);
                let Some(operator) = node.child_by_field_name("operator") else {
                    continue;
                };
                let op = text(operator);
                let lhs_end = &source[lhs.end_byte()..operator.start_byte()];
                let modifier = lhs_end.trim();
                let raw = source[operator.end_byte()..node.end_byte()].trim();
                let value = literal(raw);
                if key == "SRC_URI" && modifier == "[sha256sum]" {
                    metadata.bb_sha256 = value.clone();
                }
                match key {
                    "DEPENDS" | "DEPEND" => {
                        if !matches!(modifier, "" | ":append" | ":prepend" | ":remove") {
                            metadata.warnings.push(format!(
                                "{}: conditional/flagged {key}{modifier} not evaluated",
                                path.display()
                            ));
                            continue;
                        }
                        let Some(value) = value else {
                            continue;
                        };
                        let value = expand_static(&value, &variables, &mut BTreeSet::new(), 0);
                        let words = dependency_words(&value);
                        if value.split_whitespace().any(|w| !valid_word(w)) {
                            metadata.warnings.push(format!(
                                "{}: dynamic/nonliteral {key} entries omitted",
                                path.display()
                            ));
                        }
                        let state = assignments.entry(key.to_owned()).or_default();
                        if modifier == ":remove" {
                            state.remove.extend(words);
                        } else if matches!(modifier, ":append" | ":prepend") {
                            state.append.extend(words);
                        } else if matches!(op, "+=" | "=+") {
                            state.strong.get_or_insert_with(BTreeSet::new).extend(words);
                        } else if matches!(op, ".=" | "=.") {
                            metadata.warnings.push(format!(
                                "{}: concatenating {key} assignment not evaluated",
                                path.display()
                            ));
                        } else if op == "??=" {
                            state.weak = Some(words);
                        } else if op == "?=" {
                            state.strong.get_or_insert(words);
                        } else {
                            state.strong = Some(words);
                        }
                    }
                    "PN" | "PV" | "LICENSE" if modifier.is_empty() => {
                        if let Some(value) = value
                            .map(|v| expand_static(&v, &variables, &mut BTreeSet::new(), 0))
                            .filter(|v| !v.contains('$'))
                        {
                            match key {
                                "PN" => pn = Some(value),
                                "PV" => pv = Some(value),
                                _ => license = Some(value),
                            }
                        }
                    }
                    _ => {}
                }
            }
            "inherit_directive" => {
                let classes = text(node).split_whitespace().skip(1).collect::<Vec<_>>();
                metadata
                    .bb_classes
                    .extend(classes.iter().map(|class| (*class).to_owned()));
                metadata.warnings.push(format!(
                    "{}: inherits {}; classes are not evaluated",
                    path.display(),
                    classes.join(" ")
                ));
            }
            "include_directive" | "require_directive" => {
                metadata.warnings.push(format!(
                    "{}: {} not resolved; review inherited metadata",
                    path.display(),
                    text(node)
                ));
            }
            _ => {}
        }
    }
    // CIDE places its build dependency list in anonymous Python functions.
    // Inspect calls in the syntax tree, not comments, quoted code, or shell tasks.
    fn cide_calls(
        node: tree_sitter::Node<'_>,
        source: &str,
        deps: &mut BTreeSet<String>,
        warnings: &mut Vec<String>,
        variables: &BTreeMap<String, String>,
    ) {
        if node.kind() == "call" && !node.has_error() {
            let function = node
                .child_by_field_name("function")
                .and_then(|n| n.utf8_text(source.as_bytes()).ok());
            if matches!(
                function,
                Some(
                    "BD.depends"
                        | "BBDepend.depends"
                        | "BD.native_depends"
                        | "BBDepend.native_depends"
                )
            ) {
                if let Some(args) = node.child_by_field_name("arguments")
                    && let Some(arg) = args.named_child(1)
                    && let Ok(raw) = arg.utf8_text(source.as_bytes())
                    && let Some(value) = literal(raw).or_else(|| {
                        let raw = raw.trim();
                        let inner = raw
                            .strip_prefix("d.get(")
                            .or_else(|| raw.strip_prefix("d.getVar("))?
                            .strip_suffix(')')?;
                        let key = literal(inner.trim())?;
                        variables.get(&key).cloned()
                    })
                {
                    let value = expand_static(&value, variables, &mut BTreeSet::new(), 0);
                    if value.contains('$') {
                        warnings.push("dynamic CIDE dependency entries omitted".into());
                    }
                    let native = matches!(
                        function,
                        Some("BD.native_depends" | "BBDepend.native_depends")
                    );
                    deps.extend(dependency_words(&value).into_iter().map(|name| {
                        if native && !name.ends_with("-native") {
                            format!("{name}-native")
                        } else {
                            name
                        }
                    }));
                } else {
                    warnings.push("dynamic CIDE BBDepend.depends call not evaluated".into());
                }
            }
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            cide_calls(child, source, deps, warnings, variables);
        }
    }
    let mut depends = BTreeSet::new();
    for state in assignments.into_values() {
        let mut words = state.strong.or(state.weak).unwrap_or_default();
        words.extend(state.append);
        words.retain(|word| !state.remove.contains(word));
        depends.extend(words);
    }
    cide_calls(
        root,
        &source,
        &mut depends,
        &mut metadata.warnings,
        &variables,
    );
    metadata.dependencies.extend(depends);
    if metadata.name.is_none() {
        metadata.name = pn;
    }
    if metadata.version.is_none() {
        metadata.version = pv;
    }
    if metadata.license.is_none() {
        metadata.license = license;
    }
    Ok(())
}

fn literal(raw: &str) -> Option<String> {
    let quote = raw.chars().next()?;
    if !matches!(quote, '\'' | '"') || !raw.ends_with(quote) || raw.len() < 2 {
        return None;
    }
    Some(
        raw[1..raw.len() - 1]
            .replace("\\\r\n", "")
            .replace("\\\n", ""),
    )
}

// Remove entire variable/inline-Python expansions before collecting literal
// words, including expansions containing whitespace or nested braces.
fn dependency_words(value: &str) -> BTreeSet<String> {
    let mut plain = String::new();
    let mut depth = 0usize;
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '$' && chars.peek() == Some(&'{') {
            chars.next();
            depth += 1;
            if depth == 1 {
                plain.push('!');
            }
        } else if depth > 0 {
            if c == '{' {
                depth += 1;
            }
            if c == '}' {
                depth -= 1;
            }
        } else {
            plain.push(c);
        }
    }
    plain
        .split_whitespace()
        .filter(|word| valid_word(word))
        .map(str::to_owned)
        .collect()
}

// Substitute simple local variable references only. Unknown references and
// inline Python remain intact for dependency_words to omit. Cycles are bounded.
fn expand_static(
    value: &str,
    variables: &BTreeMap<String, String>,
    active: &mut BTreeSet<String>,
    depth: usize,
) -> String {
    if depth >= 16 {
        return value.to_owned();
    }
    let mut result = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        result.push_str(&rest[..start]);
        let body = &rest[start + 2..];
        let mut nesting = 1;
        let mut end = None;
        for (i, c) in body.char_indices() {
            match c {
                '{' => nesting += 1,
                '}' => {
                    nesting -= 1;
                    if nesting == 0 {
                        end = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end) = end else {
            result.push_str(&rest[start..]);
            return result;
        };
        let name = &body[..end];
        if valid_word(name)
            && let Some(replacement) = variables.get(name)
            && active.insert(name.into())
        {
            result.push_str(&expand_static(replacement, variables, active, depth + 1));
            active.remove(name);
        } else {
            result.push_str(&rest[start..start + 2 + end + 1]);
        }
        if result.len() > 65536 {
            return value.to_owned();
        }
        rest = &body[end + 1..];
    }
    result.push_str(rest);
    result
}
