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
    pub make: MakePlan,
    pub source_subdir: String,
    pub git_describe: bool,
    pub cmake_enable_testing: bool,
    pub cide_module: Option<String>,
    pub overlays: Vec<(String, String)>,
    pub cmake_flags: BTreeMap<String, Vec<String>>,
    pub xpdf_exception_patch: bool,
}

/// Native configure/make inputs. Build in a disposable copy so bootstrap,
/// generated files and patches cannot change the verified pinned checkout.
#[derive(Debug, Default)]
pub struct MakePlan {
    pub configure_args: Vec<String>,
    pub make_args: Vec<String>,
    pub flags: BTreeMap<String, Vec<String>>,
    pub configure_script: String,
    pub configure_dir: String,
    pub build_dir: String,
    pub bootstrap: Option<String>,
    pub gnulib: Option<Source>,
    pub patches: Vec<String>,
    pub install_links: Vec<(String, String)>,
    pub ncurses_compat: bool,
    pub fzy_patch_compat: bool,
}

fn build_subdir(value: Option<&String>) -> Option<String> {
    let value = value?;
    if value == "${B}" || value == "${S}" {
        return Some(".".into());
    }
    let path = value
        .strip_prefix("${B}/")
        .or_else(|| value.strip_prefix("${S}/"))?;
    (!path.is_empty() && path.split('/').all(valid_word)).then(|| path.to_owned())
}

fn literal_args(value: &str) -> (Vec<String>, Vec<String>) {
    value
        .split_whitespace()
        .map(str::to_owned)
        .partition(|arg| !arg.contains(['$', '\'', '"', '\\', '\n', '\r']) && !arg.starts_with('/'))
}

pub fn pixi_tool(dep: &str) -> Option<&str> {
    let tool = dep.strip_suffix("-native").unwrap_or(dep);
    match tool {
        "cmake" | "meson" | "ninja" | "make" | "autoconf" | "automake" | "libtool" | "m4"
        | "pkg-config" | "pkgconf" | "perl" | "bison" | "flex" | "vim" => Some(tool),
        _ => None,
    }
}

fn make_plan(root: &Path, recipe: &Path, system: System, meta: &mut Metadata) -> Result<MakePlan> {
    let mut plan = MakePlan {
        configure_script: "configure".into(),
        configure_dir: ".".into(),
        build_dir: ".".into(),
        ..Default::default()
    };
    if let Some(script) = meta.bb_variables.get("CONFIGURE_COMMAND") {
        if !valid_word(script) {
            return Err(format!("unsupported configure command: {script}"));
        }
        plan.configure_script = script.clone();
    }
    for (key, destination) in [
        ("CONFIGURE_CONFIGURE_DIR", &mut plan.configure_dir),
        (
            if system == System::Make {
                "MAKE_SRC_DIR"
            } else {
                "CONFIGURE_BUILD_DIR"
            },
            &mut plan.build_dir,
        ),
    ] {
        if let Some(value) = meta.bb_variables.get(key) {
            *destination = build_subdir(Some(value))
                .ok_or_else(|| format!("unsupported {key} path {value}"))?;
        }
    }
    for key in [
        "EXTRA_OECONF",
        "CONFIGURE_OPTIONS",
        "EXTRA_OEMAKE",
        "MAKE_MAKE_OPTIONS",
        "CONFIGURE_MAKE_OPTIONS",
    ] {
        if let Some(value) = meta.bb_variables.get(key) {
            let (mut args, mut omitted) = literal_args(value);
            let configure = matches!(key, "EXTRA_OECONF" | "CONFIGURE_OPTIONS");
            args.retain(|arg| {
                let name = arg.split('=').next().unwrap_or(arg);
                let safe = if configure {
                    !matches!(
                        name,
                        "--prefix"
                            | "--exec-prefix"
                            | "--libdir"
                            | "--bindir"
                            | "--includedir"
                            | "--host"
                            | "--build"
                            | "--target"
                            | "--sysroot"
                    )
                } else {
                    arg.split_once('=').is_some_and(|(key, _)| {
                        valid_word(key)
                            && !matches!(
                                key,
                                "DESTDIR"
                                    | "PREFIX"
                                    | "prefix"
                                    | "CC"
                                    | "CXX"
                                    | "AR"
                                    | "LD"
                                    | "CROSS"
                                    | "CROSS_COMPILE"
                            )
                    })
                };
                if !safe {
                    omitted.push(arg.clone());
                }
                safe
            });
            if configure {
                plan.configure_args.extend(args);
            } else {
                plan.make_args.extend(args);
            }
            if !omitted.is_empty() {
                meta.warnings.push(format!("{key}: omitted nonportable arguments {omitted:?}; use native Conan dependency paths instead"));
            }
        }
    }
    for prefix in ["CONFIGURE_", "MAKE_"] {
        for name in ["CFLAGS", "CXXFLAGS", "CPPFLAGS", "LDFLAGS", "LIBS"] {
            if let Some(value) = meta.bb_variables.get(&format!("{prefix}{name}")) {
                let (args, omitted) = literal_args(value);
                if !args.is_empty() {
                    plan.flags.entry(name.into()).or_default().extend(args);
                }
                if !omitted.is_empty() {
                    meta.warnings.push(format!("{prefix}{name}: omitted BitBake-specific flags {omitted:?}; using Conan dependency flags"));
                }
            }
        }
    }
    // A literal patch path in the recognized CIDE Git apply pattern is data,
    // not executable BitBake Python. The pinned checkout remains unchanged.
    let source = fs::read_to_string(recipe).map_err(|e| e.to_string())?;
    // The pinned CIDE ncurses configure uses CC for its C++ demo link.
    // Preserve the bindings and provide libstdc++ explicitly for native GCC.
    plan.ncurses_compat = system == System::Autotools
        && meta
            .bb_variables
            .get("MODULE")
            .is_some_and(|module| module == "base/libncurses");
    plan.fzy_patch_compat = system == System::Make
        && meta
            .bb_variables
            .get("MODULE")
            .is_some_and(|module| module == "ide/fzy");
    if plan.fzy_patch_compat {
        meta.warnings.push("CIDE fzy patch has older surrounding copyright text; try exact Git apply, then require at least two matching context lines per hunk".into());
    }
    if plan.ncurses_compat {
        meta.warnings
            .push("ncurses C++ demo link uses the C driver; supplying CXXLIBS for GCC".into());
    }
    // CIDE's literal library compatibility links are safe data. Ignore all
    // other shell commands rather than executing the BitBake install hook.
    for line in source.lines().map(str::trim) {
        let words: Vec<_> = line.split_whitespace().collect();
        if let ["ln", "-sf", from, to] = words.as_slice()
            && from.starts_with("lib")
            && to.starts_with("lib")
            && from.ends_with(".a")
            && to.ends_with(".a")
            && valid_word(from)
            && valid_word(to)
        {
            plan.install_links.push(((*from).into(), (*to).into()));
        }
    }
    if source.contains("do_autotools_autogen") || source.contains("do_autotools_autoreconf") {
        plan.bootstrap = Some("autoreconf".into());
    } else if source.contains("do_autotools_autoconf") {
        plan.bootstrap = Some("autoconf".into());
    }
    for line in source.lines().map(str::trim).filter(|line| {
        !line.starts_with('#')
            && (line.contains("applyIfNot(")
                || line.contains("git apply ")
                || line.contains(" apply '"))
    }) {
        for token in line.split(['\'', '"']) {
            let Some(path) = token.strip_prefix('/') else {
                continue;
            };
            if !path.ends_with(".diff") && !path.ends_with(".patch") {
                continue;
            }
            if !path.split('/').all(valid_word) {
                return Err(format!("unsafe patch path {path}"));
            }
            let parent = recipe.parent().ok_or("recipe has no parent")?;
            let file = parent.join(path);
            let resolved = file
                .canonicalize()
                .map_err(|e| format!("missing patch {}: {e}", file.display()))?;
            if !resolved.starts_with(parent.canonicalize().map_err(|e| e.to_string())?)
                || !resolved.is_file()
            {
                return Err(format!("patch escapes recipe: {path}"));
            }
            let relative = file
                .strip_prefix(root)
                .map_err(|_| {
                    format!(
                        "patch {} must be inside the generated package directory",
                        file.display()
                    )
                })?
                .to_str()
                .ok_or("non-UTF8 patch path")?
                .to_owned();
            if !plan.patches.contains(&relative) {
                plan.patches.push(relative);
            }
        }
    }
    Ok(plan)
}

/// Extract only CIDE's literal recipe-local file copy operations. No Python
/// tasks are interpreted. Source destinations are relative to the verified
/// checkout (including the literal S subdirectory).
fn literal_overlays(root: &Path, recipe: &Path, subdir: &str) -> Result<Vec<(String, String)>> {
    let source = fs::read_to_string(recipe).map_err(|e| e.to_string())?;
    let lines: Vec<_> = source.lines().map(str::trim).collect();
    if !lines.contains(&"s = d.getVar('S')") {
        return Ok(Vec::new());
    }
    let base = if lines.contains(&"fd = d.getVar('FILE_DIRNAME') + '/files/'") {
        "files/"
    } else if lines.contains(&"fd = d.getVar('FILE_DIRNAME')") {
        ""
    } else {
        return Ok(Vec::new());
    };
    let parent = recipe.parent().ok_or("recipe has no parent")?;
    let mut result = Vec::new();
    for line in lines {
        let Some(args) = line
            .strip_prefix("fileutils.copy_file(fd + '")
            .and_then(|v| v.strip_suffix("')"))
        else {
            continue;
        };
        let Some((from, to)) = args.split_once("', s + '/") else {
            continue;
        };
        let from = format!("{base}{}", from.trim_start_matches('/'));
        let to = if subdir.is_empty() {
            to.to_owned()
        } else {
            format!("{subdir}/{to}")
        };
        if !from.split('/').all(valid_word) || !to.split('/').all(valid_word) {
            return Err(format!("unsafe literal CIDE overlay {from} -> {to}"));
        }
        let file = parent.join(&from);
        let canonical = file
            .canonicalize()
            .map_err(|e| format!("missing overlay {}: {e}", file.display()))?;
        if !canonical.starts_with(parent.canonicalize().map_err(|e| e.to_string())?)
            || !canonical.is_file()
        {
            return Err(format!("overlay escapes recipe: {from}"));
        }
        let relative = file
            .strip_prefix(root)
            .map_err(|_| format!("overlay must be inside package: {from}"))?;
        result.push((
            relative.to_str().ok_or("non-UTF8 overlay path")?.to_owned(),
            to,
        ));
    }
    Ok(result)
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

fn cide_source(
    owner: &Path,
    root: &Path,
    module: &str,
) -> Result<(Source, Option<PathBuf>, String)> {
    let path = Path::new(module);
    if path
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(format!("invalid CIDE MODULE path: {module}"));
    }
    let mut parts = module.split('/');
    let group = parts.next().ok_or("CIDE MODULE must have group/name")?;
    let directory = parts.next().ok_or("CIDE MODULE must have group/name")?;
    let subdir = parts.collect::<Vec<_>>().join("/");
    if !module.split('/').all(valid_word) {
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
    // Savannah serves the same Git repositories over HTTPS, including
    // environments where the anonymous git:// port is unavailable.
    let url = url
        .strip_prefix("git://git.savannah.gnu.org/")
        .map(|path| {
            format!(
                "https://git.savannah.gnu.org/git/{}",
                path.trim_start_matches("git/")
            )
        })
        .unwrap_or_else(|| url.to_owned());
    let revision = record["commit"]
        .as_str()
        .filter(|v| hex(v, 40))
        .ok_or("CIDE module must have a full pinned Git commit")?;
    let checkout = owner.join("modules").join(group).join(directory);
    // A previous native build may already have fetched the exact pinned
    // source even when the CIDE module was not checked out. Inspect it before
    // falling back to potentially stale .pc.json metadata.
    let submodules = record["sm"].as_bool().unwrap_or(false);
    let inspected = [checkout.clone(), root.join("build/projectsetup-source")]
        .into_iter()
        .find(|p| {
            clean_pinned_checkout(p, revision, submodules || p.join(".gitmodules").is_file())
        });
    let mirror = relative_build_path(root, &checkout)?;
    Ok((
        Source::Git {
            url,
            revision: revision.to_ascii_lowercase(),
            submodules,
            local_mirror: Some(mirror),
        },
        inspected.map(|p| p.join(&subdir)),
        subdir,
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
    if let Some(canonical) = &meta.pkg_config_name {
        for alias in &pc_names {
            if alias.strip_prefix(canonical).is_some_and(|suffix| {
                !suffix.is_empty() && suffix.bytes().all(|c| c.is_ascii_digit())
            }) {
                meta.pkg_config_aliases.insert(alias.clone());
            }
        }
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
    let systems: Vec<_> = [
        (System::Cmake, &["cmake", "simplecmake", "cmake-native"][..]),
        (System::Meson, &["meson", "simplemeson"][..]),
        (
            System::Autotools,
            &["autotools", "autotools-brokensep", "simpleconfigure"][..],
        ),
        (System::Make, &["simplemake", "make"][..]),
    ]
    .into_iter()
    .filter(|(_, classes)| {
        meta.bb_classes
            .iter()
            .any(|c| classes.contains(&c.as_str()))
    })
    .map(|(system, _)| system)
    .collect();
    let system = match systems.as_slice() {
        [system] => *system,
        [] if owner.is_some() => return Err("unsupported CIDE recipe build class; native conversion supports simplecmake, simplemeson, simpleconfigure and simplemake".into()),
        [] => return Ok(None),
        _ => return Err("recipe inherits multiple native build systems; select a prepared native source with --recipe".into()),
    };
    let (source, checkout, mut subdir) = if let Some(owner) = owner {
        let module = meta
            .bb_variables
            .get("MODULE")
            .ok_or("CIDE recipe requires literal MODULE metadata")?;
        cide_source(owner, root, module)?
    } else {
        (yocto_source(meta)?, None, String::new())
    };
    // CIDE S is relative to the module checkout, not the recipe directory.
    // Accept only literal components; do not evaluate arbitrary BitBake code.
    let mut checkout = checkout;
    if owner.is_some()
        && let Some(s) = meta.bb_variables.get("S")
        && let Some(path) = s.strip_prefix("${SOURCE_DIR}/")
    {
        if path.is_empty() || !path.split('/').all(valid_word) {
            return Err(format!("invalid CIDE S path: {s}"));
        }
        subdir = if subdir.is_empty() {
            path.into()
        } else {
            format!("{subdir}/{path}")
        };
        checkout = checkout.map(|p| p.join(path));
    }
    if !subdir.is_empty() && system == System::Meson {
        return Err(format!(
            "nested CIDE module source {subdir} currently requires CMake, Autotools or Make"
        ));
    }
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
    let mut make = if matches!(system, System::Autotools | System::Make) {
        let mut make = make_plan(root, recipe, system, meta)?;
        if !subdir.is_empty() {
            make.configure_dir = format!("{subdir}/{}", make.configure_dir);
            make.build_dir = format!("{subdir}/{}", make.build_dir);
        }
        make
    } else {
        MakePlan::default()
    };
    // Native GNU bootstraps import Gnulib as a second pinned source. CIDE
    // records its exact module commit; never let a bootstrap fetch HEAD.
    if system == System::Autotools
        && let Some(owner) = owner
    {
        let text = fs::read_to_string(recipe).map_err(|e| e.to_string())?;
        if text.contains("os.environ['GNULIB_SRCDIR'] = md + '/base/gnulib'")
            && (text.contains("do_autotools_autogen") || text.contains("do_autotools_bootstrap"))
        {
            let (gnulib, _, _) = cide_source(owner, root, "base/gnulib")?;
            make.gnulib = Some(gnulib);
            make.bootstrap = Some(if text.contains("do_autotools_autogen") {
                "gnulib-autogen".into()
            } else {
                "gnulib-bootstrap".into()
            });
            meta.pixi_build_tools
                .extend(["gperf".into(), "gettext".into(), "wget".into()]);
        }
    }
    // PDFio's pinned CIDE source probes libpng16 as an optional feature,
    // but its PDF/A test suite requires RGBA PNG support. The CIDE .bb
    // declares only zlib. Record the observed native test dependency rather
    // than allowing configure to silently disable the functionality.
    if system == System::Autotools
        && owner.is_some()
        && meta
            .bb_variables
            .get("MODULE")
            .is_some_and(|module| module == "documents/pdfio")
    {
        if meta.dependencies.insert("libpng".into()) {
            meta.warnings.push("PDFio upstream PDF/A tests require libpng RGBA image support; added missing native dependency".into());
        }
        if !make
            .configure_args
            .iter()
            .any(|arg| arg.starts_with("--enable-libpng") || arg == "--disable-libpng")
        {
            make.configure_args.push("--enable-libpng".into());
        }
        // The pinned submodule is built and installed in the same package.
        // Include it after pdfio for static consumers (both archives exist).
        meta.libraries.extend(["pdfio".into(), "ttf".into()]);
        meta.warnings.push("PDFio packages its pinned embedded TTF library; expose both static archives to consumers".into());
    }
    let cide_module = owner.and_then(|_| meta.bb_variables.get("MODULE").cloned());
    // Preserve the explicitly declared legacy compiler compatibility flags
    // for the two CIDE tools whose pinned sources require them. Do not copy
    // unresolved BitBake expressions or machine-specific paths.
    let mut cmake_flags = BTreeMap::new();
    if matches!(cide_module.as_deref(), Some("ide/tig" | "ide/xpdf-4.00")) {
        for (key, destination) in [
            ("CMAKE_C_FLAGS", "extra_cflags"),
            ("CMAKE_CXX_FLAGS", "extra_cxxflags"),
        ] {
            if let Some(value) = meta.bb_variables.get(key) {
                let (flags, omitted) = literal_args(value);
                if !flags.is_empty() {
                    cmake_flags.insert(destination.into(), flags);
                }
                if !omitted.is_empty() {
                    meta.warnings.push(format!(
                        "{key}: omitted unresolved/nonportable flags {omitted:?}"
                    ));
                }
            }
        }
    }
    // Recognize the literal replacement declared in Xpdf's CIDE recipe.
    // No BitBake Python is executed and the verified source is not edited.
    let xpdf_exception_patch = if cide_module.as_deref() == Some("ide/xpdf-4.00") {
        let contents = fs::read_to_string(recipe).map_err(|e| e.to_string())?;
        let lines: Vec<_> = contents.lines().map(str::trim).collect();
        lines.contains(&"p = patcher.Patcher(s + '/goo/gmem.h', None)")
            && lines
                .contains(&"p.replace('GMEM_EXCEP throw(GMemException)', 'GMEM_EXCEP noexcept')")
            && lines.contains(&"p.write()")
    } else {
        false
    };
    if cide_module.as_deref() == Some("nlp/word2vec") {
        // The pinned src/makefile expects a pre-existing ../bin directory;
        // CIDE's literal patch relocates output to the source build directory.
        // Its install task is unimplemented.
        make.make_args.push("BIN_DIR=.".into());
    }
    let git_describe = cide_module.as_deref() == Some("audioformat/opus");
    // Ogg's pinned CMakeLists registers tests under BUILD_TESTING but does
    // not include CTest or enable_testing itself. Activate the actual tests.
    let cmake_enable_testing = cide_module.as_deref() == Some("audioformat/ogg");
    if cide_module.as_deref() == Some("math/gmp") {
        // GMP maintainer mode regenerates demos/calc with yacc/lex.
        meta.pixi_build_tools
            .extend(["bison".into(), "flex".into()]);
        // The CIDE metadata advertises gmpxx as well as gmp. Without
        // --enable-cxx, the C++ library is not built, and every native
        // downstream configure link fails with "cannot find -lgmpxx".
        if !make
            .configure_args
            .iter()
            .any(|arg| arg == "--enable-cxx" || arg == "--disable-cxx")
        {
            make.configure_args.push("--enable-cxx".into());
        }
    }
    if cide_module.as_deref() == Some("crypt/nettle") {
        // Building the optional PDF manual requires a TeX installation.
        // The native library and its entire check suite do not.
        make.configure_args.push("--disable-documentation".into());
    }
    if cide_module.as_deref() == Some("base/libidn2") {
        // The pinned Git bootstrap requires gengetopt to regenerate the CLI.
        // CIDE deliberately skips its own gengetopt package; use a Pixi tool.
        meta.pixi_build_tools.insert("gengetopt".into());
    }
    if cide_module.as_deref() == Some("base/googletest") {
        meta.cmake_file_name = Some("GTest".into());
        meta.cmake_target_name = Some("GTest::GTestPackage".into());
    }
    if cide_module.as_deref() == Some("crypt/openssl") {
        meta.cmake_file_name = Some("OpenSSL".into());
        meta.cmake_target_name = Some("openssl::openssl".into());
    }
    if cide_module.as_deref() == Some("crypt/libtommath") {
        meta.cmake_target_name = Some("libtommath".into());
        meta.package_includedirs.insert("include/libtommath".into());
    }
    if cide_module.as_deref() == Some("base/gengen") {
        // The upstream make rule generates its man page with help2man.
        // Include the actual build utility, rather than bypassing the rule.
        meta.pixi_build_tools.insert("help2man".into());
    }
    if cide_module.as_deref() == Some("ide/abook") {
        // The pinned gnulib code uses pre-C23 non-prototype declarations.
        // GCC 16 defaults to C23, changing their meaning.
        make.flags
            .entry("CFLAGS".into())
            .or_default()
            .push("-std=gnu17".into());
    }
    if cide_module.as_deref() == Some("ide/tig") {
        // Pixi's iconv.h declares libiconv_open rather than the libc symbol.
        // The CIDE overlay does not link that implementation itself.
        meta.pixi_build_tools.insert("libiconv".into());
        meta.cmake_dependency_names
            .insert("libreadline".into(), "Readline".into());
        meta.cmake_dependency_aliases
            .entry("libreadline".into())
            .or_default()
            .insert("Readline::Readline".into());
        meta.cmake_dependency_names
            .insert("libncurses".into(), "Curses".into());
        meta.cmake_dependency_aliases
            .entry("libncurses".into())
            .or_default()
            .insert("NCURSES::NCURSES".into());
    }
    if cide_module.as_deref() == Some("base/libtasn1") {
        meta.pixi_build_tools.insert("bison".into());
        // Git checkouts generate manual pages using help2man; the library
        // and its complete check suite do not require documentation.
        make.configure_args.push("--disable-doc".into());
    }
    if cide_module.as_deref() == Some("graphicimage/fontconfig")
        && meta.dependencies.insert("jsonc".into())
    {
        meta.warnings.push("Fontconfig's upstream JSON test requires the native JSON-C package; added missing local dependency".into());
    }
    if cide_module.as_deref() == Some("graphicimage/libwebp") {
        // The vendored FindWebP modules locate just libwebp.a and omit its
        // private sharpyuv dependency. Export the complete native target.
        meta.cmake_file_name = Some("WebP".into());
        meta.cmake_target_name = Some("WebP::webp".into());
    }
    if cide_module.as_deref() == Some("graphicimage/libtiff") {
        meta.cmake_dependency_names
            .insert("libwebp".into(), "WebP".into());
        meta.cmake_dependency_names
            .insert("zstd".into(), "ZSTD".into());
        meta.cmake_dependency_aliases
            .entry("zstd".into())
            .or_default()
            .insert("ZSTD::ZSTD".into());
    }
    if cide_module.as_deref() == Some("base/glib") {
        // Pixi's libiconv headers can shadow libc iconv while Meson detects
        // the libc symbol. Link the matching Pixi implementation explicitly.
        meta.pixi_build_tools.insert("libiconv".into());
    }
    if cide_module.as_deref() == Some("math/lapack") {
        // Reference LAPACK enables Fortran in its BLAS subdirectory.
        meta.pixi_build_tools.insert("gfortran_linux-64".into());
    }
    if cide_module.as_deref() == Some("base/pcre2") {
        // CIDE's pkg-config metadata lists all widths, but its actual
        // upstream configuration builds only the 8-bit and POSIX libraries.
        // Expose the native pkg-config name that GLib and other consumers use.
        meta.pkg_config_name = Some("libpcre2-8".into());
        meta.pkg_config_aliases.insert("pcre2".into());
        meta.libraries = ["pcre2-8".into(), "pcre2-posix".into()].into();
    }
    if cide_module.as_deref() == Some("base/libusb") {
        // CIDE's local CMakeLists installs libusb but no .pc file.
        // Consumers such as rtl-sdr probe the upstream pkg-config name.
        meta.pkg_config_name = Some("libusb-1.0".into());
        meta.pkg_config_aliases.insert("libusb".into());
    }
    if cide_module.as_deref() == Some("interpreter/luajit") {
        meta.package_includedirs.insert("include/luajit-2.1".into());
        meta.cmake_file_name = Some("LuaJit".into());
        meta.cmake_target_name = Some("LuaJit::LuaJit".into());
        meta.libraries.insert("luajit-5.1".into());
    }
    if cide_module.as_deref() == Some("base/json-c") {
        // Upstream test_json_parse_cli.test uses xxd to construct invalid UTF-8.
        meta.pixi_build_tools.insert("vim".into());
    }
    if cide_module.as_deref() == Some("base/util-linux") {
        meta.pixi_build_tools
            .extend(["bison".into(), "flex".into()]);
    }
    if cide_module.as_deref() == Some("graphicimage/libjpeg") {
        // The upstream SIMD assembly is optional but part of its normal build.
        meta.pixi_build_tools.insert("nasm".into());
    }
    let mut native_options = BTreeMap::new();
    let keys: &[&str] = match system {
        System::Cmake => &["EXTRA_OECMAKE", "CMAKE_OPTIONS"],
        System::Meson => &["EXTRA_OEMESON", "MESON_OPTIONS"],
        _ => &[],
    };
    for &key in keys {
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
    if owner.is_some()
        && let Some(name) = &meta.name
    {
        let self_native = format!("{name}-native");
        if !options.requires.contains_key(&self_native)
            && !options.tool_requires.contains_key(&self_native)
            && meta.dependencies.remove(&self_native)
        {
            meta.warnings.push(format!(
                "{self_native}: separate cross-build bootstrap not needed for native Pixi build"
            ));
        }
    }
    let tools: Vec<_> = meta
        .dependencies
        .iter()
        .filter(|dep| pixi_tool(dep).is_some())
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
    if cide_module.as_deref() == Some("base/util-linux") {
        // Native test_pty uses openpty; the CIDE cross-build disables libutil.
        native_options.insert("libutil".into(), "enabled".into());
    }
    if cmake_enable_testing {
        native_options
            .entry("BUILD_TESTING".into())
            .or_insert("ON".into());
    }
    if cide_module.as_deref() == Some("base/clipper2") {
        native_options
            .entry("USE_EXTERNAL_GTEST".into())
            .or_insert("ON".into());
    }
    let overlays = if owner.is_some() {
        literal_overlays(root, recipe, &subdir)?
    } else {
        Vec::new()
    };
    Ok(Some(NativeRecipe {
        system,
        source,
        options: native_options,
        cide_root: owner.map(Path::to_owned),
        make,
        source_subdir: subdir,
        git_describe,
        cmake_enable_testing,
        cide_module,
        overlays,
        cmake_flags,
        xpdf_exception_patch,
    }))
}
