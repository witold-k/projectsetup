//! Publish a relocatable native CIDE subset without modifying its source tree.
//! Keep the original recipe hierarchy and filtered module manifests, not CIDE
//! build scripts, populated module checkouts, generated state or caches.
use crate::{Options, Result, valid_word};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

pub struct Selection {
    pub requested: Vec<String>,
    pub build_order: Vec<String>,
    pub recipe_dirs: BTreeSet<PathBuf>,
    pub all_recipe_dirs: BTreeSet<PathBuf>,
    pub modules: BTreeMap<String, String>,
}

fn absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
        Ok(_) => Err(format!(
            "split destination already exists: {} (choose a new directory)",
            path.display()
        )),
    }
}

fn destination(root: &Path, path: &Path) -> Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or("--split requires a new directory name")?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = parent
        .canonicalize()
        .map_err(|e| format!("split destination parent {}: {e}", parent.display()))?;
    if !parent.is_dir() {
        return Err("split destination parent is not a directory".into());
    }
    let path = parent.join(name);
    if path == root || path.starts_with(root) {
        return Err("split destination must be outside the source CIDE checkout".into());
    }
    absent(&path)?;
    Ok(path)
}

fn skipped(name: &str, at_recipe_root: bool) -> bool {
    matches!(
        name,
        ".git"
            | ".pixi"
            | ".projectsetup-validation"
            | ".build-wrapper-cache"
            | ".products"
            | ".validation"
            | "__pycache__"
    ) || (at_recipe_root
        && (matches!(
            name,
            "build"
                | "target"
                | "tmp"
                | "downloads"
                | "sstate-cache"
                | "CMakeFiles"
                | "conanfile.py"
                | "conanfile.txt"
                | "build-wrapper.toml"
                | "pixi.toml"
                | "pixi.lock"
                | "projectsetup-graph.json"
                | "CMakeUserPresets.json"
                | "CMakeCache.txt"
        ) || name.starts_with("build-")
            || name.starts_with("cmake-build-")))
}

/// Collect ordinary files before writing. A different nested recipe directory
/// belongs to the catalog, not to its parent recipe's auxiliary files.
fn collect_recipe_files(
    root: &Path,
    dir: &Path,
    at_recipe_root: bool,
    selection: &Selection,
    copies: &mut BTreeSet<PathBuf>,
) -> Result<()> {
    for child in fs::read_dir(root.join(dir)).map_err(|e| format!("{}: {e}", dir.display()))? {
        let child = child.map_err(|e| e.to_string())?;
        let name = child.file_name();
        let name = name.to_str().ok_or("non-UTF8 recipe-local filename")?;
        if skipped(name, at_recipe_root) {
            continue;
        }
        let relative = dir.join(name);
        if selection.all_recipe_dirs.contains(&relative) {
            continue;
        }
        let kind = child.file_type().map_err(|e| e.to_string())?;
        if kind.is_dir() {
            collect_recipe_files(root, &relative, false, selection, copies)?;
        } else if kind.is_file() {
            copies.insert(relative);
        } else {
            return Err(format!(
                "refusing symlink or special recipe input in split: {}",
                relative.display()
            ));
        }
    }
    Ok(())
}

fn filtered_modules(root: &Path, selection: &Selection) -> Result<BTreeMap<PathBuf, String>> {
    let mut groups: BTreeMap<&str, BTreeMap<&str, &str>> = BTreeMap::new();
    for (module, revision) in &selection.modules {
        let (group, name) = module.split_once('/').ok_or("invalid selected module")?;
        if !valid_word(group) || !valid_word(name) {
            return Err(format!("invalid selected module: {module}"));
        }
        groups.entry(group).or_default().insert(name, revision);
    }
    let mut files = BTreeMap::new();
    for (group, names) in groups {
        let relative = PathBuf::from("modules").join(format!("{group}.modules"));
        let path = root.join(&relative);
        if !path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", path.display()))?
            .starts_with(root)
            || !fs::symlink_metadata(&path)
                .map_err(|e| e.to_string())?
                .is_file()
        {
            return Err(format!(
                "module manifest must be a regular input inside CIDE: {}",
                path.display()
            ));
        }
        let data: Value = serde_json::from_slice(&fs::read(&path).map_err(|e| e.to_string())?)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let records = data
            .as_array()
            .ok_or("CIDE module manifest must be a JSON array")?;
        let mut selected = Vec::new();
        let mut seen = BTreeSet::new();
        for record in records {
            if let Some(name) = record["dir"].as_str()
                && let Some(revision) = names.get(name)
            {
                if !seen.insert(name)
                    || !record["commit"]
                        .as_str()
                        .is_some_and(|pin| pin.eq_ignore_ascii_case(revision))
                {
                    return Err(format!(
                        "selected module {group}/{name} changed or is ambiguous"
                    ));
                }
                // Preserve the full original record: URL, commit, branch,
                // recursive submodule flag, and any extra CIDE metadata.
                selected.push(record);
            }
        }
        if seen.len() != names.len() {
            return Err(format!("missing selected module in {}", path.display()));
        }
        files.insert(
            relative,
            serde_json::to_string_pretty(&selected).map_err(|e| e.to_string())? + "\n",
        );
    }
    Ok(files)
}

fn git_head(root: &Path) -> Option<String> {
    let git = |arg: &str| {
        let output = Command::new("git")
            .args(["rev-parse", arg])
            .current_dir(root)
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    if Path::new(&git("--show-toplevel")?).canonicalize().ok()? == root {
        git("HEAD")
    } else {
        None
    }
}

struct Staging(PathBuf);
impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn staging(parent: &Path) -> Result<Staging> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let path = parent.join(format!(
            ".projectsetup-split-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(Staging(path)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
}

pub fn publish(
    root: &Path,
    dest: &Path,
    options: &Options,
    selection: Selection,
    generated: BTreeMap<PathBuf, String>,
) -> Result<()> {
    let dest = destination(root, dest)?;
    let mut copies = BTreeSet::new();
    for dir in &selection.recipe_dirs {
        collect_recipe_files(root, dir, true, &selection, &mut copies)?;
    }
    for name in ["LICENSE", "COPYING", "NOTICE", "AUTHORS"] {
        let path = root.join(name);
        match fs::symlink_metadata(&path) {
            Ok(info) if info.is_file() => {
                copies.insert(name.into());
            }
            Ok(_) => {
                return Err(format!(
                    "refusing non-regular CIDE attribution input {}",
                    path.display()
                ));
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    let mut files = filtered_modules(root, &selection)?;
    for (path, contents) in generated {
        let relative = path
            .strip_prefix(root)
            .map_err(|_| "generated path escapes source workspace")?;
        if copies.contains(relative) || files.insert(relative.to_owned(), contents).is_some() {
            return Err(format!("split output conflict at {}", relative.display()));
        }
    }
    let provenance = json!({
        "schema_version": 1,
        "source_git_head": git_head(root),
        "selected_components": selection.requested,
        "build_order": selection.build_order,
        "modules": selection.modules,
        "require_overrides": options.requires,
        "tool_require_overrides": options.tool_requires,
    });
    files.insert(
        "projectsetup-split.json".into(),
        serde_json::to_string_pretty(&provenance).map_err(|e| e.to_string())? + "\n",
    );
    let items = |refs: &[String]| {
        refs.iter()
            .map(|reference| format!("- `{reference}`\n"))
            .collect::<String>()
    };
    files.insert("README.md".into(), format!("# Native CIDE subset\n\nGenerated by projectsetup from the selected CIDE recipe metadata.\n\n## Requested components\n\n{}\n## Complete local dependency closure (build order)\n\n{}\n## Build\n\nInstall Pixi and build-wrapper (including `pb` if using that alias). From this directory:\n\n```sh\n# Aggregate native Conan/Pixi build\nbuild-wrapper\n# The identical second invocation should skip a successful build\nbuild-wrapper\n# Optional per-recipe validation, including repeat checks\nprojectsetup . --validate --jobs 3 --prune-builds\n```\n\nThe root Pixi manifest contains only tools needed by the selected closure. Recipe-local files and exact source pins are preserved in `meta-layer/meta-cide` and `modules/*.modules`. Sources are fetched at their pinned commits (including pinned submodules); no parent CIDE checkout or CIDE build scripts are needed. Declared external sources and explicit Conan overrides still need to be accessible. See `projectsetup-graph.json` for resolved dependencies and `projectsetup-split.json` for selection provenance. This is a native subset, not an initialized BitBake distribution.\n", items(&selection.requested), items(&selection.build_order)));
    files.insert(".gitignore".into(), "# Local build and validation state\n.pixi/\n.projectsetup-validation/\n**/.build-wrapper-cache/\n**/.products/\n**/build/\n**/build-*/\n**/CMakeUserPresets.json\n**/__pycache__/\nmodules/*/\n".into());
    println!(
        "CIDE split: {} requested component(s), {} recipes ({} dependencies), {} pinned modules",
        selection.requested.len(),
        selection.build_order.len(),
        selection.build_order.len() - selection.requested.len(),
        selection.modules.len()
    );
    for reference in &selection.build_order {
        let kind = if selection.requested.contains(reference) {
            "requested"
        } else {
            "dependency"
        };
        println!("  {reference} ({kind})");
    }
    if options.dry_run {
        println!(
            "Would create {} ({} generated files, {} copied inputs)",
            dest.display(),
            files.len(),
            copies.len()
        );
        return Ok(());
    }
    let temporary = staging(dest.parent().ok_or("split destination has no parent")?)?;
    for relative in copies {
        let target = temporary.0.join(&relative);
        fs::create_dir_all(target.parent().ok_or("copy target has no parent")?)
            .map_err(|e| e.to_string())?;
        fs::copy(root.join(&relative), &target)
            .map_err(|e| format!("{}: {e}", relative.display()))?;
    }
    for (relative, contents) in files {
        let target = temporary.0.join(&relative);
        fs::create_dir_all(target.parent().ok_or("generated target has no parent")?)
            .map_err(|e| e.to_string())?;
        fs::write(&target, contents).map_err(|e| format!("{}: {e}", relative.display()))?;
    }
    // Reserve the final destination exclusively. rename then replaces only
    // our own empty directory; a pre-existing directory is never overwritten.
    fs::create_dir(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    if let Err(e) = fs::rename(&temporary.0, &dest) {
        let _ = fs::remove_dir(&dest);
        return Err(format!(
            "could not publish CIDE subset {}: {e}",
            dest.display()
        ));
    }
    println!("Created standalone native CIDE project: {}", dest.display());
    Ok(())
}
