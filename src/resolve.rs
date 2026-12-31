//! Evidence-based Conan resolution. Never executes a project's recipes or
//! contacts a package remote. Ambiguous references remain unresolved.
use crate::{Metadata, Options, Result, checked_relative, reference, valid_word};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Default, Debug)]
struct CmakeComponent {
    target: Option<String>,
    libs: Vec<String>,
}

#[derive(Default, Debug)]
pub struct Recipe {
    pub name: Option<String>,
    pub version: Option<String>,
    pub host: BTreeMap<String, String>,
    pub tools: BTreeMap<String, String>,
    pub component_requires: Vec<String>,
    pub defines: Vec<String>,
    pub system_libs: Vec<String>,
    pub pkg_config_name: Option<String>,
    pub cmake_file_name: Option<String>,
    pub cmake_target_name: Option<String>,
    cmake_components: BTreeMap<String, CmakeComponent>,
    pub warnings: Vec<String>,
}

// A bounded reader for the literal subset of Python. Unknown expressions
// aren't evaluated or treated as unconditional requirements.
fn string(input: &str) -> Option<(String, &str)> {
    let input = input.trim_start();
    let quote = input.chars().next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    let body = &input[1..];
    let end = body.find(quote)?;
    let value = &body[..end];
    if value.contains('\\') || value.chars().any(char::is_control) {
        return None;
    }
    Some((value.to_owned(), &body[end + 1..]))
}

fn strings(input: &str) -> Option<Vec<String>> {
    let mut rest = input.trim();
    let end = match rest.chars().next()? {
        '[' => Some(']'),
        '(' => Some(')'),
        _ => None,
    };
    if end.is_some() {
        rest = &rest[1..];
    }
    let mut result = Vec::new();
    loop {
        rest = rest.trim_start();
        if let Some(end) = end
            && rest.starts_with(end)
        {
            rest = &rest[1..];
            break;
        }
        let (value, tail) = string(rest)?;
        result.push(value);
        rest = tail.trim_start();
        if let Some(tail) = rest.strip_prefix(',') {
            rest = tail;
            if end.is_none() && (rest.trim().is_empty() || rest.trim_start().starts_with('#')) {
                break;
            }
            continue;
        }
        if let Some(end) = end {
            rest = rest.strip_prefix(end)?;
        }
        break;
    }
    (rest.trim().is_empty() || rest.trim_start().starts_with('#')).then_some(result)
}

fn literal_property(raw: &str) -> Option<(String, String)> {
    let (property, tail) = string(raw)?;
    let (value, tail) = string(tail.trim_start().strip_prefix(',')?)?;
    tail.trim_start()
        .starts_with(')')
        .then_some((property, value))
}

fn add_ref(refs: &mut BTreeMap<String, String>, value: String, warnings: &mut Vec<String>) {
    if let Err(error) = reference(value, refs) {
        warnings.push(error);
    }
}

pub fn read_recipe(path: &Path) -> Result<Recipe> {
    let source = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut result = Recipe::default();
    let mut class_indent = None;
    let mut method_indent = None;
    let mut method = "";
    let mut body_indent = None;
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if trimmed.starts_with("class ") {
            class_indent = None;
            method_indent = None;
            method = "";
            continue;
        }
        if indent == 0 {
            continue;
        }
        let class_level = *class_indent.get_or_insert(indent);
        if indent == class_level {
            method_indent = None;
            method = "";
            if let Some(name) = trimmed
                .strip_prefix("def ")
                .and_then(|s| s.split_once('('))
                .map(|(n, _)| n)
            {
                method = name;
                method_indent = Some(indent);
                body_indent = None;
            } else if let Some((key, raw)) = trimmed.split_once('=') {
                match key.trim() {
                    "name" => {
                        result.name = strings(raw)
                            .and_then(|mut s| (s.len() == 1).then(|| s.remove(0)))
                            .filter(|s| valid_word(s))
                    }
                    "version" => {
                        result.version = strings(raw)
                            .and_then(|mut s| (s.len() == 1).then(|| s.remove(0)))
                            .filter(|s| valid_word(s))
                    }
                    "requires" | "tool_requires" => {
                        if let Some(values) = strings(raw) {
                            let refs = if key.trim() == "requires" {
                                &mut result.host
                            } else {
                                &mut result.tools
                            };
                            for value in values {
                                add_ref(refs, value, &mut result.warnings);
                            }
                        } else {
                            result
                                .warnings
                                .push(format!("dynamic {} not evaluated", key.trim()));
                        }
                    }
                    _ => {}
                }
            }
        } else if let Some(level) = method_indent
            && indent > level
        {
            let direct = indent == *body_indent.get_or_insert(indent);
            if matches!(method, "requirements" | "build_requirements") {
                for (prefix, refs) in [
                    ("self.requires(", &mut result.host),
                    ("self.tool_requires(", &mut result.tools),
                ] {
                    if let Some(raw) = trimmed.strip_prefix(prefix) {
                        if direct
                            && let Some((value, tail)) = string(raw)
                            && (tail.trim_start().starts_with(')')
                                || tail.trim_start().starts_with(','))
                        {
                            if tail.trim_start().starts_with(',') {
                                result
                                    .warnings
                                    .push(format!("additional arguments to {prefix} need review"));
                            }
                            add_ref(refs, value, &mut result.warnings);
                        } else {
                            result
                                .warnings
                                .push(format!("conditional or dynamic {prefix} not evaluated"));
                        }
                    }
                }
            } else if method == "package_info" && direct {
                for (prefix, target) in [
                    ("self.cpp_info.requires", &mut result.component_requires),
                    ("self.cpp_info.defines", &mut result.defines),
                    ("self.cpp_info.system_libs", &mut result.system_libs),
                ] {
                    if let Some(raw) = trimmed
                        .strip_prefix(prefix)
                        .and_then(|s| s.trim_start().strip_prefix('='))
                        && let Some(values) = strings(raw)
                    {
                        *target = values;
                    }
                }
                if let Some(raw) = trimmed.strip_prefix("self.cpp_info.set_property(")
                    && let Some((property, value)) = literal_property(raw)
                {
                    match property.as_str() {
                        "pkg_config_name" => result.pkg_config_name = Some(value),
                        "cmake_file_name" => result.cmake_file_name = Some(value),
                        "cmake_target_name" => result.cmake_target_name = Some(value),
                        _ => {}
                    }
                }
                if let Some(raw) = trimmed.strip_prefix("self.cpp_info.components[")
                    && let Some((component, tail)) = string(raw)
                    && valid_word(&component)
                    && let Some(tail) = tail.trim_start().strip_prefix(']')
                {
                    let component = result.cmake_components.entry(component).or_default();
                    if let Some(raw) = tail.strip_prefix(".set_property(")
                        && let Some((property, value)) = literal_property(raw)
                        && property == "cmake_target_name"
                    {
                        component.target = Some(value);
                    } else if let Some(raw) = tail
                        .strip_prefix(".libs")
                        .and_then(|s| s.trim_start().strip_prefix('='))
                        && let Some(values) = strings(raw)
                    {
                        component.libs = values;
                    }
                }
            }
        }
    }
    Ok(result)
}

pub fn existing(root: &Path) -> Result<Recipe> {
    let mut recipe = if root.join("conanfile.py").is_file() {
        read_recipe(&root.join("conanfile.py"))?
    } else {
        Recipe::default()
    };
    if root.join("conanfile.txt").is_file() {
        let source = fs::read_to_string(root.join("conanfile.txt")).map_err(|e| e.to_string())?;
        let mut section = "";
        for line in source.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                section = &line[1..line.len() - 1];
                continue;
            }
            let refs = match section {
                "requires" => &mut recipe.host,
                "tool_requires" | "build_requires" => &mut recipe.tools,
                _ => continue,
            };
            let name = line.split('/').next().unwrap_or("").to_ascii_lowercase();
            if !refs.contains_key(&name) {
                add_ref(refs, line.into(), &mut recipe.warnings);
            }
        }
    }
    Ok(recipe)
}

#[derive(Debug)]
struct Candidate {
    root: PathBuf,
    reference: String,
    aliases: BTreeSet<String>,
    cmake_file_name: String,
    cmake_target_name: String,
    cmake_components: BTreeMap<String, CmakeComponent>,
    dependencies: BTreeSet<String>,
    inside: bool,
}

impl Candidate {
    fn matches_cmake(&self, name: &str) -> bool {
        let package = package_name(&self.reference);
        // A conventional lib prefix alone is not evidence. Require the
        // recipe's actual CMake package name or a matching literal component.
        self.cmake_file_name.eq_ignore_ascii_case(name)
            || (package.eq_ignore_ascii_case(&format!("lib{name}"))
                && self
                    .cmake_components
                    .keys()
                    .any(|c| c.eq_ignore_ascii_case(name)))
    }

    fn configure_cmake(&self, name: &str, meta: &mut Metadata) {
        let package = package_name(&self.reference);
        if !self.cmake_file_name.eq_ignore_ascii_case(name) {
            // CMakeDeps generates only one config-file name per package. Do
            // not silently replace a second explicitly used package name.
            let used_names: Vec<_> = meta
                .cmake_packages
                .iter()
                .filter(|n| {
                    *n == name
                        || self.matches_cmake(n)
                        || self.aliases.contains(&n.to_ascii_lowercase())
                })
                .collect();
            if used_names.len() != 1 {
                meta.warnings.push(format!("{package}: multiple CMake package names {used_names:?}; review find_package calls"));
                return;
            }
            meta.cmake_dependency_names
                .insert(package.into(), name.into());
            meta.warnings.push(format!(
                "{name}: adapting CMake config name from {} for {package}",
                self.cmake_file_name
            ));
        }
        for target in &meta.cmake_link_targets {
            let (namespace, leaf) = target.split_once("::").unwrap_or(("", target));
            if !namespace.is_empty()
                && !namespace.eq_ignore_ascii_case(name)
                && !namespace.eq_ignore_ascii_case(package)
                && !namespace.eq_ignore_ascii_case(&self.cmake_file_name)
            {
                continue;
            }
            if target == &self.cmake_target_name
                || self.cmake_components.iter().any(|(c, info)| {
                    *target
                        == info
                            .target
                            .clone()
                            .unwrap_or_else(|| format!("{package}::{c}"))
                })
            {
                continue;
            }
            let matching: Vec<_> = self
                .cmake_components
                .iter()
                .filter(|(component, info)| {
                    if namespace.is_empty() {
                        // A bare library name is only mapped to an exact
                        // physical library declared by a verified component.
                        return info.libs.iter().any(|lib| lib == leaf);
                    }
                    component.eq_ignore_ascii_case(leaf)
                        || info.libs.iter().any(|lib| lib.eq_ignore_ascii_case(leaf))
                        || info
                            .target
                            .as_deref()
                            .and_then(|t| t.split_once("::"))
                            .is_some_and(|(_, t)| t.eq_ignore_ascii_case(leaf))
                })
                .collect();
            let owner = if let [(component, _)] = matching.as_slice() {
                format!("{package}::{component}")
            } else if !namespace.is_empty()
                && matching.is_empty()
                && (leaf.eq_ignore_ascii_case(name) || leaf.eq_ignore_ascii_case(package))
            {
                package.to_owned()
            } else {
                if namespace.is_empty() && matching.is_empty() {
                    continue;
                }
                meta.warnings.push(format!("{name}: cannot identify Conan component for CMake target {target}; review target_link_libraries"));
                continue;
            };
            meta.cmake_dependency_aliases
                .entry(owner)
                .or_default()
                .insert(target.clone());
        }
    }
}

fn candidate(path: &Path, inside: bool) -> Result<Option<Candidate>> {
    let recipe = read_recipe(&path.join("conanfile.py"))?;
    let Some((name, version)) = recipe.name.zip(recipe.version) else {
        return Ok(None);
    };
    let mut aliases = BTreeSet::from([name.to_ascii_lowercase()]);
    if let Some(alias) = recipe.pkg_config_name {
        aliases.insert(alias.to_ascii_lowercase());
    }
    Ok(Some(Candidate {
        root: path.to_owned(),
        reference: format!("{name}/{version}"),
        aliases,
        cmake_file_name: recipe.cmake_file_name.unwrap_or_else(|| name.clone()),
        cmake_target_name: recipe
            .cmake_target_name
            .unwrap_or_else(|| format!("{name}::{name}")),
        cmake_components: recipe.cmake_components,
        dependencies: recipe
            .host
            .values()
            .chain(recipe.tools.values())
            .cloned()
            .collect(),
        inside,
    }))
}

fn discover(dir: &Path, depth: usize, output: &mut Vec<Candidate>) -> Result<()> {
    if !dir.is_dir() || depth == 0 {
        return Ok(());
    }
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_type().map_err(|e| e.to_string())?.is_dir()
            || entry.file_name().to_string_lossy().starts_with('.')
        {
            continue;
        }
        let path = entry.path();
        if path.join("conanfile.py").is_file() {
            if let Some(c) = candidate(&path, true)? {
                output.push(c);
            }
        } else {
            discover(&path, depth - 1, output)?;
        }
    }
    Ok(())
}

fn auto_export(
    index: usize,
    candidates: &[Candidate],
    root: &Path,
    active: &mut BTreeSet<usize>,
    local: &mut Vec<String>,
) -> Result<()> {
    let c = &candidates[index];
    if !c.inside {
        return Ok(());
    }
    let relative = checked_relative(root, c.root.strip_prefix(root).map_err(|e| e.to_string())?)?;
    if local.contains(&relative) {
        return Ok(());
    }
    if !active.insert(index) {
        return Err(format!("cycle in local Conan recipes: {}", c.reference));
    }
    for dep in &c.dependencies {
        let matches: Vec<_> = candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| c.inside && &c.reference == dep)
            .collect();
        if let [(i, _)] = matches.as_slice() {
            auto_export(*i, candidates, root, active, local)?;
        }
    }
    active.remove(&index);
    local.push(relative);
    Ok(())
}

fn cache_refs() -> BTreeSet<String> {
    // This is a local cache query; never specify a remote or install a package.
    let Ok(output) = Command::new("conan")
        .args(["list", "*/*", "--format=json"])
        .output()
    else {
        return BTreeSet::new();
    };
    if !output.status.success() {
        return BTreeSet::new();
    }
    let Ok(data) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
        return BTreeSet::new();
    };
    data.get("Local Cache")
        .and_then(|v| v.as_object())
        .into_iter()
        .flat_map(|m| m.keys().cloned())
        .filter(|s| {
            s.split_once('/')
                .is_some_and(|(name, version)| valid_word(name) && !version.is_empty())
        })
        .collect()
}

// Inspect the exported recipe of a matching cache entry, not its Python code.
// This also permits legacy CMake aliases when the source checkout is absent.
fn cache_candidate(reference: &str) -> Option<Candidate> {
    let output = Command::new("conan")
        .args(["cache", "path", reference])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = PathBuf::from(std::str::from_utf8(&output.stdout).ok()?.trim());
    let c = candidate(&path, false).ok()??;
    (c.reference == reference).then_some(c)
}

fn package_name(reference: &str) -> &str {
    reference.split('/').next().unwrap_or("")
}

pub fn apply(
    root: &Path,
    meta: &mut Metadata,
    options: &mut Options,
    existing: Recipe,
    cide_root: Option<&Path>,
) -> Result<Vec<String>> {
    // Explicit overrides take priority over existing recipe declarations.
    for (name, value) in existing.host {
        if !options.requires.contains_key(&name)
            && !options.tool_requires.contains_key(&name)
            && !options
                .requires
                .values()
                .any(|r| package_name(r) == package_name(&value))
        {
            options.requires.insert(name, value);
        }
    }
    for (name, value) in existing.tools {
        if !options.requires.contains_key(&name) && !options.tool_requires.contains_key(&name) {
            options.tool_requires.insert(name, value);
        }
    }
    meta.warnings.extend(existing.warnings);
    meta.package_requires = existing.component_requires;
    meta.package_defines = existing.defines;
    meta.package_system_libs = existing.system_libs;
    meta.pkg_config_name = meta.pkg_config_name.take().or(existing.pkg_config_name);
    meta.cmake_file_name = existing.cmake_file_name;
    meta.cmake_target_name = existing.cmake_target_name;
    let mut local = Vec::new();
    let mut candidates = Vec::new();
    let wrapper = root.join("build-wrapper.toml");
    if wrapper.is_file() {
        let source = fs::read_to_string(&wrapper).map_err(|e| e.to_string())?;
        let config: toml::Table =
            toml::from_str(&source).map_err(|e| format!("{}: {e}", wrapper.display()))?;
        if let Some(paths) = config.get("conan").and_then(|v| v.get("local_recipes")) {
            for path in paths
                .as_array()
                .ok_or("build-wrapper.toml: conan.local_recipes must be an array")?
            {
                let path = PathBuf::from(
                    path.as_str()
                        .ok_or("build-wrapper.toml: local recipe path must be a string")?,
                );
                if !options.local_recipes.contains(&path) {
                    options.local_recipes.push(path);
                }
            }
        }
    }
    for path in &options.local_recipes {
        let relative = checked_relative(root, path)?;
        if relative == "." || !root.join(&relative).join("conanfile.py").is_file() {
            return Err(format!(
                "local recipe must be a subdirectory containing conanfile.py: {}",
                path.display()
            ));
        }
        if !local.contains(&relative) {
            if let Some(c) = candidate(&root.join(&relative), true)? {
                candidates.push(c);
            }
            local.push(relative);
        }
    }
    for directory in ["conan-recipes", "recipes", "conan/recipes"] {
        discover(&root.join(directory), 5, &mut candidates)?;
    }
    // Adjacent source projects provide version evidence, but build-wrapper
    // deliberately disallows exporting recipes outside the project root.
    // Probe only names relevant to this project, not every unrelated checkout.
    let sibling_names: BTreeSet<_> = meta
        .dependencies
        .iter()
        .map(|d| d.to_ascii_lowercase())
        .chain(
            options
                .requires
                .values()
                .chain(options.tool_requires.values())
                .map(|r| package_name(r).to_ascii_lowercase()),
        )
        .map(|s| s.strip_suffix("-native").unwrap_or(&s).to_owned())
        .collect();
    if let Some(parent) = root.parent() {
        for entry in fs::read_dir(parent).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            if entry.file_name().to_string_lossy().starts_with('.')
                || !entry.file_type().map_err(|e| e.to_string())?.is_dir()
            {
                continue;
            }
            let path = entry.path();
            if path == root || !path.join("conanfile.py").is_file() {
                continue;
            }
            // Look at literal recipe metadata even when the checkout name
            // differs from find_package(), but never execute sibling recipes.
            if let Ok(Some(c)) = candidate(&path, false)
                && (sibling_names.iter().any(|name| c.aliases.contains(name))
                    || meta.cmake_packages.iter().any(|name| c.matches_cmake(name)))
            {
                candidates.push(c);
            }
        }
    }
    if let Some(owner) = cide_root {
        for path in crate::inspect::find_recipes(&owner.join("meta-layer/meta-cide"))? {
            let (name, _) = crate::inspect::recipe_identity(&path);
            let Some(parent) = path.parent() else {
                continue;
            };
            if parent == root
                || !sibling_names.contains(&name.to_ascii_lowercase())
                || !parent.join("conanfile.py").is_file()
            {
                continue;
            }
            if let Ok(Some(c)) = candidate(parent, false) {
                candidates.push(c);
            }
        }
    }
    candidates.sort_by(|a, b| a.root.cmp(&b.root));
    candidates.dedup_by(|a, b| a.root == b.root);

    let mut cache = None;
    let dependencies = meta.dependencies.clone();
    for dep in &dependencies {
        let key = dep.to_ascii_lowercase();
        let conan_name = key.strip_suffix("-native").unwrap_or(&key);
        let is_tool = key.ends_with("-native")
            || matches!(
                key.as_str(),
                "meson" | "cmake" | "ninja" | "pkg-config" | "pkgconf"
            );
        let mapped = options
            .requires
            .get(&key)
            .or_else(|| options.tool_requires.get(&key))
            .cloned();
        // A BitBake dependency may be lowercase while the pinned CMake
        // source spells its package/target differently (zlib vs ZLIB).
        let cmake_name = meta
            .cmake_packages
            .iter()
            .find(|name| name.eq_ignore_ascii_case(dep))
            .cloned();
        let cmake_package = cmake_name.is_some();
        let matches: Vec<_> = candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                if let Some(mapped) = &mapped {
                    &c.reference == mapped
                } else {
                    c.aliases.contains(conan_name) || (cmake_package && c.matches_cmake(dep))
                }
            })
            .collect();
        let refs: BTreeSet<_> = matches.iter().map(|(_, c)| c.reference.clone()).collect();
        if mapped.is_none() {
            if refs.len() == 1 {
                let mut value = refs.into_iter().next().unwrap();
                // Keep an existing explicit version for the same canonical
                // host package rather than introducing a conflicting reference.
                if !is_tool
                    && let Some(previous) = options
                        .requires
                        .values()
                        .find(|r| package_name(r) == package_name(&value))
                {
                    if previous != &value {
                        meta.warnings.push(format!("{dep}: retaining existing Conan requirement {previous} rather than detected {value}"));
                    }
                    value = previous.clone();
                }
                // Native BitBake build tools are not host requirements.
                if is_tool {
                    options.tool_requires.insert(key.clone(), value);
                } else {
                    options.requires.insert(key.clone(), value);
                }
            } else if refs.len() > 1 {
                meta.warnings.push(format!(
                    "ambiguous local Conan references for {dep}: {refs:?}; specify --require"
                ));
                continue;
            }
        }
        if matches.is_empty() {
            // Prefer a verified cached CMake package/component to a name
            // guess. For a conventional lib-prefix match, metadata is required.
            let cache = cache.get_or_insert_with(cache_refs);
            let mut found = BTreeMap::new();
            for reference in cache.iter().filter(|r| {
                if let Some(mapped) = &mapped {
                    return *r == mapped;
                }
                package_name(r).eq_ignore_ascii_case(conan_name)
                    || (cmake_package
                        && package_name(r).eq_ignore_ascii_case(&format!("lib{conan_name}")))
            }) {
                let candidate = if cmake_package {
                    cache_candidate(reference)
                } else {
                    None
                };
                if mapped.is_some()
                    || package_name(reference).eq_ignore_ascii_case(conan_name)
                    || candidate.as_ref().is_some_and(|c| c.matches_cmake(dep))
                {
                    found.insert(reference.clone(), candidate);
                }
            }
            if found.len() == 1 {
                let (reference, candidate) = found.into_iter().next().unwrap();
                if mapped.is_none() {
                    if is_tool {
                        options.tool_requires.insert(key.clone(), reference);
                    } else {
                        options.requires.insert(key.clone(), reference);
                    }
                }
                if cmake_package
                    && options.requires.contains_key(&key)
                    && let Some(candidate) = candidate
                {
                    candidate.configure_cmake(cmake_name.as_deref().unwrap_or(dep), meta);
                }
            } else if found.len() > 1 {
                meta.warnings.push(format!(
                    "multiple cached Conan versions for {dep}; specify --require"
                ));
            }
        } else if cmake_package && let Some(reference) = options.requires.get(&key) {
            let matched: Vec<_> = matches
                .iter()
                .filter(|(_, c)| &c.reference == reference)
                .collect();
            if let [entry] = matched.as_slice() {
                entry
                    .1
                    .configure_cmake(cmake_name.as_deref().unwrap_or(dep), meta);
            }
        }
        let inside: Vec<_> = matches.iter().filter(|(_, c)| c.inside).collect();
        if let [entry] = inside.as_slice() {
            auto_export(entry.0, &candidates, root, &mut BTreeSet::new(), &mut local)?;
        } else if inside.len() > 1 {
            meta.warnings.push(format!(
                "multiple project-local recipes for {dep}; specify --local-recipe"
            ));
        } else if !matches.is_empty() {
            meta.warnings.push(format!(
                "{dep}: reference found in adjacent project; build/export dependency separately"
            ));
        }
    }
    // A requirement from existing Conan metadata may not appear in native
    // calls (e.g. generated headers). Still export its uniquely matched recipe.
    for value in options
        .requires
        .values()
        .chain(options.tool_requires.values())
    {
        let matched: Vec<_> = candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| c.inside && &c.reference == value)
            .collect();
        if let [(index, _)] = matched.as_slice() {
            auto_export(*index, &candidates, root, &mut BTreeSet::new(), &mut local)?;
        }
    }
    let mut owners: BTreeMap<String, usize> = BTreeMap::new();
    for targets in meta.cmake_dependency_aliases.values() {
        for target in targets {
            *owners.entry(target.clone()).or_default() += 1;
        }
    }
    for (target, count) in owners {
        if count > 1 {
            meta.warnings.push(format!(
                "ambiguous CMake target alias {target}; review target_link_libraries"
            ));
            for targets in meta.cmake_dependency_aliases.values_mut() {
                targets.remove(&target);
            }
        }
    }
    meta.cmake_dependency_aliases
        .retain(|_, targets| !targets.is_empty());
    Ok(local)
}
