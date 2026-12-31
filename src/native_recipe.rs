//! Translate the literal source/build metadata of a BitBake recipe into a
//! native Conan project. Never execute BitBake classes or CIDE build scripts.
use crate::{Metadata, Options, Result, System, relative_build_path, valid_word};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

#[derive(Debug)]
pub enum Source {
    Git {
        url: String,
        revision: String,
        submodules: bool,
        local_mirror: Option<String>,
    },
    Archive {
        url: String,
        sha256: String,
    },
}

#[derive(Debug)]
pub struct NativeRecipe {
    pub system: System,
    pub source: Source,
    pub options: BTreeMap<String, String>,
    pub cide_root: Option<PathBuf>,
}

fn json(path: &Path) -> Result<Value> {
    let data = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&data).map_err(|e| format!("{}: {e}", path.display()))
}

fn hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn safe_url(value: &str) -> bool {
    ["https://", "http://", "git://", "ssh://", "file://"]
        .iter()
        .any(|prefix| value.starts_with(prefix))
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn cide_source(owner: &Path, root: &Path, module: &str) -> Result<(Source, Option<PathBuf>)> {
    let path = Path::new(module);
    if path
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(format!("invalid CIDE MODULE path: {module}"));
    }
    let (group, directory) = module
        .split_once('/')
        .ok_or("CIDE MODULE must have group/name")?;
    if !valid_word(group) || !valid_word(directory) {
        return Err(format!("invalid CIDE MODULE: {module}"));
    }
    let manifest = owner.join("modules").join(format!("{group}.modules"));
    let records = json(&manifest)?;
    let matches: Vec<_> = records
        .as_array()
        .ok_or("CIDE module manifest must be a JSON array")?
        .iter()
        .filter(|v| v["dir"].as_str() == Some(directory))
        .collect();
    let [record] = matches.as_slice() else {
        return Err(format!(
            "expected one module {module} in {}",
            manifest.display()
        ));
    };
    if record["tool"].as_str() != Some("git") {
        return Err(format!(
            "{module}: only pinned Git modules are currently supported"
        ));
    }
    let url = record["url"]
        .as_str()
        .filter(|v| safe_url(v))
        .ok_or("CIDE module has no supported source URL")?;
    let revision = record["commit"]
        .as_str()
        .filter(|v| hex(v, 40))
        .ok_or("CIDE module must have a full pinned Git commit")?;
    let checkout = owner.join("modules").join(module);
    // A previous native build may already have fetched the exact pinned
    // source even when the CIDE module was not checked out. Inspect it before
    // falling back to potentially stale .pc.json metadata.
    let submodules = record["sm"].as_bool().unwrap_or(false);
    let inspected = [checkout.clone(), root.join("build/projectsetup-source")]
        .into_iter()
        .find(|p| clean_pinned_checkout(p, revision, submodules));
    let mirror = relative_build_path(root, &checkout)?;
    Ok((
        Source::Git {
            url: url.into(),
            revision: revision.to_ascii_lowercase(),
            submodules,
            local_mirror: Some(mirror),
        },
        inspected,
    ))
}

fn clean_pinned_checkout(checkout: &Path, revision: &str, submodules: bool) -> bool {
    checkout.join(".git").exists()
        && Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(checkout)
            .output()
            .ok()
            .is_some_and(|o| {
                o.status.success()
                    && String::from_utf8_lossy(&o.stdout)
                        .trim()
                        .eq_ignore_ascii_case(revision)
            })
        && Command::new("git")
            .args([
                "diff",
                "--quiet",
                "--no-ext-diff",
                "--ignore-submodules=none",
                "HEAD",
                "--",
            ])
            .current_dir(checkout)
            .status()
            .is_ok_and(|s| s.success())
        && (!submodules
            || Command::new("git")
                .args(["submodule", "status", "--recursive"])
                .current_dir(checkout)
                .output()
                .ok()
                .is_some_and(|o| {
                    o.status.success()
                        && String::from_utf8_lossy(&o.stdout)
                            .lines()
                            .all(|line| line.starts_with(' '))
                }))
}

fn yocto_source(meta: &Metadata) -> Result<Source> {
    let uri = meta
        .bb_variables
        .get("SRC_URI")
        .ok_or("native BitBake conversion needs a literal SRC_URI")?;
    if uri.contains('$') {
        return Err(
            "unresolved SRC_URI variable; provide a native source checkout with --recipe instead"
                .into(),
        );
    }
    // Do not silently drop patches or additional sources from a Yocto recipe.
    let entries: Vec<_> = uri.split_whitespace().collect();
    let [entry] = entries.as_slice() else {
        return Err("multiple SRC_URI entries/patches are not translated; generate from the prepared source checkout with --recipe".into());
    };
    let mut parts = entry.split(';');
    let url = parts.next().unwrap_or("");
    let parameters = parts
        .map(|part| {
            part.split_once('=')
                .ok_or_else(|| format!("unsupported SRC_URI parameter: {part}"))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    if let Some(key) = parameters
        .keys()
        .find(|k| !matches!(**k, "protocol" | "branch" | "nobranch" | "name"))
    {
        return Err(format!(
            "unsupported SRC_URI parameter {key}; use a prepared source checkout with --recipe"
        ));
    }
    if url.starts_with("git://") || url.starts_with("gitsm://") || url.ends_with(".git") {
        let protocol = parameters.get("protocol").copied().unwrap_or("git");
        let url = if url.starts_with("git://") || url.starts_with("gitsm://") {
            format!("{protocol}://{}", url.split_once("://").unwrap().1)
        } else {
            url.into()
        };
        if !safe_url(&url) {
            return Err("unsupported Git SRC_URI URL".into());
        }
        let revision = meta
            .bb_variables
            .get("SRCREV")
            .filter(|v| hex(v, 40))
            .ok_or("native Git source requires a full SRCREV (not AUTOREV)")?;
        Ok(Source::Git {
            url,
            revision: revision.to_ascii_lowercase(),
            submodules: entry.starts_with("gitsm://"),
            local_mirror: None,
        })
    } else {
        if !safe_url(url) {
            return Err("unsupported archive SRC_URI URL".into());
        }
        let sha256 = meta
            .bb_sha256
            .as_deref()
            .filter(|v| hex(v, 64))
            .ok_or("native archive source requires SRC_URI[sha256sum]")?;
        Ok(Source::Archive {
            url: url.into(),
            sha256: sha256.to_ascii_lowercase(),
        })
    }
}

// Translate only package-relative include flags whose prefix is explicit in
// the CIDE metadata. Never carry the BitBake sysroot into a native package.
fn pc_includes(includedir: Option<&str>, cflags: &str, meta: &mut Metadata) {
    fn relative_prefix(value: &str) -> Option<&str> {
        value
            .strip_prefix("${prefix}/")
            .or_else(|| value.strip_prefix("${PREFIX}/"))
    }
    for flag in cflags
        .split_whitespace()
        .filter_map(|s| s.strip_prefix("-I"))
    {
        let path = if let Some(suffix) = flag.strip_prefix("${includedir}") {
            let Some(base) = includedir.and_then(relative_prefix) else {
                continue;
            };
            if !suffix.is_empty() && !suffix.starts_with('/') {
                continue;
            }
            format!("{base}{suffix}")
        } else if let Some(relative) = relative_prefix(flag) {
            relative.to_owned()
        } else {
            continue;
        };
        let path = Path::new(&path);
        if path.starts_with("include")
            && path.components().all(
                |c| matches!(c, Component::Normal(name) if name.to_str().is_some_and(valid_word)),
            )
        {
            meta.package_includedirs
                .insert(path.to_string_lossy().into_owned());
        }
    }
}

fn pc_metadata(recipe: &Path, meta: &mut Metadata) -> Result<()> {
    let parent = recipe.parent().ok_or("recipe has no parent")?;
    let mut versions = BTreeSet::new();
    let mut pc_names = BTreeSet::new();
    for entry in fs::read_dir(parent).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let Some(file) = path.file_name().and_then(|v| v.to_str()) else {
            continue;
        };
        let Some(pc_name) = file
            .strip_suffix(".pc.json")
            .or_else(|| file.strip_suffix(".pc"))
        else {
            continue;
        };
        if !valid_word(pc_name) || !entry.file_type().map_err(|e| e.to_string())?.is_file() {
            continue;
        }
        let (version, libs, includedir, cflags) = if file.ends_with(".pc.json") {
            let data = match json(&path) {
                Ok(value) => value,
                Err(error) => {
                    meta.warnings.push(format!(
                        "optional CIDE pkg-config metadata ignored: {error}"
                    ));
                    continue;
                }
            };
            (
                data["meta"]["Version"].as_str().map(str::to_owned),
                data["build"]["Libs"].as_str().map(str::to_owned),
                data["vars"]["includedir"].as_str().map(str::to_owned),
                data["build"]["Cflags"].as_str().map(str::to_owned),
            )
        } else {
            let data = match fs::read_to_string(&path) {
                Ok(value) => value,
                Err(error) => {
                    meta.warnings.push(format!(
                        "optional CIDE pkg-config metadata ignored: {}: {error}",
                        path.display()
                    ));
                    continue;
                }
            };
            let field = |key: &str, sep: char| {
                data.lines()
                    .filter_map(|line| line.split_once(sep))
                    .find(|(name, _)| name.trim() == key)
                    .map(|(_, value)| value.trim().to_owned())
            };
            (
                field("Version", ':'),
                field("Libs", ':'),
                field("includedir", '='),
                field("Cflags", ':'),
            )
        };
        pc_names.insert(pc_name.to_owned());
        if let Some(version) = version.filter(|v| valid_word(v)) {
            versions.insert(version);
        }
        if let Some(libs) = libs {
            meta.libraries.extend(
                libs.split_whitespace()
                    .filter_map(|s| s.strip_prefix("-l"))
                    .filter(|s| valid_word(s))
                    .map(str::to_owned),
            );
        }
        if let Some(cflags) = cflags {
            pc_includes(includedir.as_deref(), &cflags, meta);
        }
    }
    if let Some(name) = meta.name.as_ref().filter(|name| pc_names.contains(*name)) {
        meta.pkg_config_name = Some(name.clone());
    } else if pc_names.len() == 1 {
        meta.pkg_config_name = pc_names.iter().next().cloned();
    }
    if let Some(version) = &meta.version {
        if versions.iter().any(|pc| pc != version) {
            meta.warnings.push(format!("CIDE pkg-config version(s) {versions:?} differ from discovered recipe/source version {version}; keeping the discovered version"));
        }
    } else if let [version] = versions.into_iter().collect::<Vec<_>>().as_slice() {
        meta.version = Some(version.clone());
        meta.warnings.push(format!("using CIDE pkg-config metadata version {version}; verify against the pinned source or pass --version"));
    }
    if pc_names.len() > 1 {
        meta.warnings.push("multiple CIDE pkg-config files: review Conan components, include directories and dependency links before publishing the package".into());
    }
    Ok(())
}

pub fn plan(
    root: &Path,
    recipe: &Path,
    owner: Option<&Path>,
    meta: &mut Metadata,
    options: &Options,
) -> Result<Option<NativeRecipe>> {
    let cmake = meta
        .bb_classes
        .iter()
        .any(|c| matches!(c.as_str(), "cmake" | "simplecmake" | "cmake-native"));
    let meson = meta
        .bb_classes
        .iter()
        .any(|c| matches!(c.as_str(), "meson" | "simplemeson"));
    let system = match (cmake, meson) {
        (true, false) => System::Cmake,
        (false, true) => System::Meson,
        (true, true) => return Err("recipe inherits both CMake and Meson; select a prepared native source with --recipe".into()),
        _ if owner.is_some() => return Err("unsupported CIDE recipe build class; native conversion currently supports simplecmake and simplemeson".into()),
        _ => return Ok(None),
    };
    let (source, checkout) = if let Some(owner) = owner {
        let module = meta
            .bb_variables
            .get("MODULE")
            .ok_or("CIDE recipe requires literal MODULE metadata")?;
        cide_source(owner, root, module)?
    } else {
        (yocto_source(meta)?, None)
    };
    if let Some(checkout) = checkout {
        let mut native = Metadata::default();
        crate::inspect::native(&checkout, system, &mut native)?;
        if meta.version.is_none() {
            meta.version = native.version;
        }
        meta.cmake_version = native.cmake_version;
        meta.meson_version = native.meson_version;
        meta.cmake_packages.extend(native.cmake_packages);
        meta.cmake_link_targets.extend(native.cmake_link_targets);
        // The declared recipe dependency graph takes precedence over optional,
        // conditional and test-only dependencies of the upstream build files.
        meta.warnings.extend(native.warnings);
    } else if owner.is_some() {
        meta.warnings.push("no clean pinned CIDE module or previously fetched native source; using declared metadata, and the Conan build will fetch the pinned commit".into());
    }
    if owner.is_some() {
        pc_metadata(recipe, meta)?;
    }
    if meta.bb_custom_tasks {
        meta.warnings.push(
            "custom BitBake do_* tasks are not translated; review upstream build and patches"
                .into(),
        );
    }
    let mut native_options = BTreeMap::new();
    let keys = if system == System::Cmake {
        ["EXTRA_OECMAKE", "CMAKE_OPTIONS"]
    } else {
        ["EXTRA_OEMESON", "MESON_OPTIONS"]
    };
    for key in keys {
        if let Some(value) = meta.bb_variables.get(key) {
            if meta.bb_custom_tasks && key == "MESON_OPTIONS" {
                meta.warnings.push(format!(
                    "{key} omitted because custom BitBake tasks may define those options"
                ));
                continue;
            }
            for token in value.split_whitespace() {
                let pair = token
                    .strip_prefix("-D")
                    .and_then(|s| s.split_once('='))
                    .map(|(name, value)| {
                        let name = if system == System::Cmake {
                            name.split_once(':')
                                .filter(|(_, ty)| {
                                    matches!(
                                        *ty,
                                        "BOOL" | "STRING" | "PATH" | "FILEPATH" | "INTERNAL"
                                    )
                                })
                                .map_or(name, |(key, _)| key)
                        } else {
                            name
                        };
                        (name, value)
                    });
                if let Some((name, value)) = pair
                    && valid_word(name)
                    && (!value.contains(['$', '"', '\'', '\\'])
                        || value == "${S}"
                        || value.strip_prefix("${S}/").is_some_and(|path| {
                            !path.is_empty() && path.split('/').all(valid_word)
                        }))
                {
                    native_options.insert(name.into(), value.into());
                } else {
                    meta.warnings.push(format!(
                        "unsupported {key} argument {token}; review generated toolchain"
                    ));
                }
            }
        }
    }
    let tools: Vec<_> = meta
        .dependencies
        .iter()
        .filter(|dep| {
            matches!(
                dep.strip_suffix("-native").unwrap_or(dep),
                "cmake" | "meson" | "ninja" | "pkg-config" | "pkgconf"
            )
        })
        .filter(|dep| {
            !options.requires.contains_key(&dep.to_ascii_lowercase())
                && !options
                    .tool_requires
                    .contains_key(&dep.to_ascii_lowercase())
        })
        .cloned()
        .collect();
    for tool in tools {
        meta.dependencies.remove(&tool);
        meta.pixi_build_tools.insert(tool);
    }
    Ok(Some(NativeRecipe {
        system,
        source,
        options: native_options,
        cide_root: owner.map(Path::to_owned),
    }))
}
