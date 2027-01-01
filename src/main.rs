mod inspect;
mod native_recipe;
mod recursive;
mod render;
mod resolve;
mod split;
mod validate;

use inspect::{Metadata, System};
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;

const HELP: &str = "projectsetup [PROJECT] [OPTIONS]
Generate Conan 2 and Pixi files for an existing project (default: current directory).
  --system meson|cmake|autotools|make|bitbake  Select a build system
  -r, --recursive              Generate a native Conan workspace from all nested .bb recipes
  --split DIR                  Generate a new standalone native CIDE subset at DIR
  --component NAME[/VERSION]   Select a component for --split (repeatable; includes dependencies)
  --validate                   Validate generated recipes through build-wrapper (Rust scheduler)
  --allow-partial              Permit the aggregate build to omit explicitly blocked recipes
  --recipe FILE                Read BitBake metadata (also with a native backend)
  --bitbake-target NAME        Select recipe (repeatable for legacy BitBake builds)
  --bitbake-build-dir DIR      Legacy BitBake build directory, relative to PROJECT
  --name NAME                  Override discovered package name
  --version VERSION            Override discovered version
  --require [NAME=]REF         Conan host requirement, e.g. liballoc/1.0.0
  --tool-require [NAME=]REF    Conan build requirement
  --local-recipe DIR           Export project-relative Conan recipe before build; repeatable
  --library NAME               Installed library name; repeatable (overrides detection)
  --export PATTERN             Additional Conan exports_sources pattern; repeatable
  --dry-run                    Print files instead of writing
  --force                      Replace existing generated target filenames
  -h, --help                   Show this help
";

#[derive(Default, Clone)]
struct Options {
    project: Option<PathBuf>,
    system: Option<System>,
    recipes: Vec<PathBuf>,
    targets: Vec<String>,
    bitbake_dir: Option<PathBuf>,
    name: Option<String>,
    version: Option<String>,
    requires: BTreeMap<String, String>,
    tool_requires: BTreeMap<String, String>,
    local_recipes: Vec<PathBuf>,
    libraries: Vec<String>,
    exports: Vec<String>,
    recursive: bool,
    split: Option<PathBuf>,
    components: Vec<String>,
    allow_partial: bool,
    dry_run: bool,
    force: bool,
}

fn reference(value: String, refs: &mut BTreeMap<String, String>) -> Result<()> {
    // Split only an alias preceding the first slash; Conan ranges can contain '='.
    let slash = value
        .find('/')
        .ok_or("requirement must be a Conan name/version reference")?;
    let (alias, value) = match value[..slash].split_once('=') {
        Some((alias, _)) => (alias.to_owned(), value[alias.len() + 1..].to_owned()),
        None => (value[..slash].to_owned(), value),
    };
    if !valid_word(&alias)
        || value
            .split_once('/')
            .is_none_or(|(n, v)| !valid_word(n) || v.is_empty())
        || value
            .chars()
            .any(|c| c.is_control() || matches!(c, '"' | '\'' | '\\'))
    {
        return Err(format!("invalid Conan reference: {value}"));
    }
    let alias = alias.to_ascii_lowercase();
    if let Some(old) = refs.get(&alias)
        && old != &value
    {
        return Err(format!("conflicting references for {alias}"));
    }
    refs.insert(alias, value);
    Ok(())
}

fn valid_word(s: &str) -> bool {
    !s.is_empty()
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+'))
}

/// Conan 2 requires lower-case package references, including versions.
/// The upstream source revision and build metadata retain their exact values.
fn conan_version(version: String, meta: &mut Metadata) -> String {
    let normalized = version.to_ascii_lowercase();
    if normalized != version {
        meta.warnings.push(format!(
            "Conan requires lower-case versions; using {normalized} for upstream version {version}."
        ));
    }
    normalized
}

fn parse(args: impl IntoIterator<Item = String>) -> Result<Option<Options>> {
    let mut options = Options::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut next = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--system" => options.system = Some(System::parse(&next()?)?),
            "--recipe" => options.recipes.push(next()?.into()),
            "--bitbake-target" => options.targets.push(next()?),
            "--bitbake-build-dir" => options.bitbake_dir = Some(next()?.into()),
            "--name" => options.name = Some(next()?),
            "--version" => options.version = Some(next()?),
            "--require" => reference(next()?, &mut options.requires)?,
            "--tool-require" => reference(next()?, &mut options.tool_requires)?,
            "--local-recipe" => options.local_recipes.push(next()?.into()),
            "--library" => options.libraries.push(next()?),
            "--export" => options.exports.push(next()?),
            "-r" | "--recursive" => options.recursive = true,
            "--split" => {
                if options.split.is_some() {
                    return Err("--split may only be specified once".into());
                }
                options.split = Some(next()?.into());
            }
            "--component" => options.components.push(next()?),
            "--allow-partial" => options.allow_partial = true,
            "--dry-run" => options.dry_run = true,
            "--force" => options.force = true,
            _ if arg.starts_with('-') => return Err(format!("unknown option: {arg}")),
            _ if options.project.is_none() => options.project = Some(arg.into()),
            _ => return Err(format!("unexpected argument: {arg}")),
        }
    }
    Ok(Some(options))
}

fn checked_relative(root: &Path, path: &Path) -> Result<String> {
    if path.is_absolute() {
        return Err(format!(
            "expected a project-relative path: {}",
            path.display()
        ));
    }
    let resolved = root
        .join(path)
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let relative = resolved
        .strip_prefix(root)
        .map_err(|_| format!("path escapes project: {}", path.display()))?;
    relative
        .to_str()
        .map(|s| {
            if s.is_empty() {
                ".".to_owned()
            } else {
                s.replace('\\', "/")
            }
        })
        .ok_or_else(|| "path is not UTF-8".into())
}

/// BitBake/CIDE dispatch may intentionally run in an enclosing workspace.
/// Keep generated paths relative to their recipe directory, rather than
/// embedding the machine's absolute checkout path. Local Conan exports still
/// use checked_relative and must remain inside the project.
fn relative_build_path(root: &Path, destination: &Path) -> Result<String> {
    let common = root
        .ancestors()
        .find(|p| destination.starts_with(p))
        .ok_or("BitBake build directory and project have no common ancestor")?;
    let mut relative = PathBuf::new();
    for _ in root
        .strip_prefix(common)
        .map_err(|e| e.to_string())?
        .components()
    {
        relative.push("..");
    }
    let suffix = destination
        .strip_prefix(common)
        .map_err(|e| e.to_string())?;
    if !suffix.as_os_str().is_empty() {
        relative.push(suffix);
    }
    if relative.as_os_str().is_empty() {
        relative.push(".");
    }
    relative
        .to_str()
        .map(|s| s.replace('\\', "/"))
        .ok_or_else(|| "path is not UTF-8".into())
}

fn run(mut options: Options) -> Result<()> {
    let input = options.project.take().unwrap_or_else(|| PathBuf::from("."));
    let input = input
        .canonicalize()
        .map_err(|e| format!("{}: {e}", input.display()))?;
    if options.split.is_some() {
        if options.components.is_empty() {
            return Err("--split requires at least one --component NAME[/VERSION]".into());
        }
        if options.allow_partial || options.force {
            return Err("--split requires a new destination and a complete dependency closure; --force and --allow-partial are not supported".into());
        }
        return recursive::run(&input, &options);
    }
    if !options.components.is_empty() {
        return Err("--component requires --split DIR".into());
    }
    if options.recursive {
        return recursive::run(&input, &options);
    }
    if options.allow_partial {
        return Err("--allow-partial requires --recursive".into());
    }
    let direct_recipe = input.is_file();
    let root = if direct_recipe {
        if input.extension().is_none_or(|ext| ext != "bb") {
            return Err("PROJECT must be a directory or a .bb recipe".into());
        }
        options.recipes.push(input.clone());
        if options.system.is_none() {
            options.system = Some(System::Bitbake);
        }
        input.parent().ok_or("recipe has no parent")?.to_owned()
    } else {
        input
    };
    let root = if direct_recipe && options.system == Some(System::Bitbake) {
        if inspect::cide_root(&root).is_some() {
            root // Native CIDE packages belong beside their selected .bb file.
        } else {
            root.ancestors()
                .find(|p| !inspect::initialized_bitbake_dirs(p).is_empty())
                .map(Path::to_owned)
                .unwrap_or(root)
        }
    } else {
        root
    };
    if !root.is_dir() {
        return Err("PROJECT must be a directory".into());
    }
    let mut system = inspect::detect(&root, options.system, !options.recipes.is_empty())?;
    let cide_root = if system == System::Bitbake {
        inspect::cide_root(&root)
    } else {
        None
    };
    let cide = cide_root.is_some();
    let cide_top_level = cide_root == Some(root.as_path());
    if cide_top_level && options.recipes.is_empty() && options.targets.is_empty() {
        return Err("select a single CIDE recipe directory, --recipe FILE, or --bitbake-target NAME for native Conan conversion, or use --recursive".into());
    }
    let mut metadata = Metadata::default();
    if system != System::Bitbake {
        inspect::native(&root, system, &mut metadata)?;
        if options.recipes.is_empty() {
            let name = metadata
                .name
                .as_deref()
                .or_else(|| root.file_name().and_then(|n| n.to_str()))
                .unwrap_or("");
            let matching: Vec<_> = inspect::find_recipes(&root)?
                .into_iter()
                .filter(|p| inspect::recipe_identity(p).0.eq_ignore_ascii_case(name))
                .collect();
            if matching.len() == 1 {
                options.recipes = matching;
            } else if matching.len() > 1 {
                metadata
                    .warnings
                    .push("multiple matching BitBake recipes; specify --recipe".into());
            }
        }
    } else if options.recipes.is_empty() && (!cide_top_level || !options.targets.is_empty()) {
        options.recipes = inspect::find_recipes(&root)?;
        if options.recipes.len() > 1 || !options.targets.is_empty() {
            if options.targets.is_empty() {
                return Err(
                    "multiple BitBake recipes: choose --recipe FILE, --bitbake-target NAME or --recursive"
                        .into(),
                );
            }
            options.recipes.retain(|p| {
                options
                    .targets
                    .iter()
                    .any(|t| inspect::recipe_identity(p).0 == *t)
            });
        }
    }
    for recipe in &options.recipes {
        let path = if recipe.is_absolute() {
            recipe.clone()
        } else {
            root.join(recipe)
        };
        inspect::bitbake(&path, &mut metadata)?;
    }
    let native = if system == System::Bitbake && options.recipes.len() == 1 {
        let recipe = &options.recipes[0];
        let path = if recipe.is_absolute() {
            recipe.clone()
        } else {
            root.join(recipe)
        };
        native_recipe::plan(&root, &path, cide_root, &mut metadata, &options)?
    } else {
        None
    };
    if let Some(plan) = &native {
        if options.bitbake_dir.is_some() {
            return Err("native Conan conversion does not use a BitBake build directory".into());
        }
        system = plan.system;
        options.targets.clear();
        eprintln!("BitBake recipe: generating native {system:?} Conan/Pixi build");
    } else if cide {
        return Err("select exactly one CIDE recipe for native Conan conversion; CIDE Justfile and Docker are not used".into());
    } else if system == System::Bitbake && options.targets.is_empty() && options.recipes.len() == 1
    {
        options.targets.push(
            metadata
                .name
                .clone()
                .unwrap_or_else(|| inspect::recipe_identity(&options.recipes[0]).0),
        );
    }
    let mut existing = if system != System::Bitbake {
        resolve::existing(&root)?
    } else {
        resolve::Recipe::default()
    };
    if metadata.name.is_none() {
        metadata.name = existing.name.clone();
    }
    if metadata.version.is_none() {
        metadata.version = existing.version.clone();
    }
    let fallback_name = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("project");
    if system == System::Cmake
        && options.name.is_none()
        && let Some(declared) = metadata.name.as_deref()
        && !declared.eq_ignore_ascii_case(fallback_name)
    {
        metadata.warnings.push(format!(
            "CMake declares project({declared}) but the directory is {fallback_name}; using the declared project name (correct CMakeLists.txt or pass --name)."
        ));
    }
    let name = options
        .name
        .take()
        .or(metadata.name.take())
        .unwrap_or_else(|| fallback_name.into())
        .to_ascii_lowercase()
        .replace(' ', "-");
    let version = options
        .version
        .take()
        .or(metadata.version.take())
        .unwrap_or_else(|| {
            metadata.warnings.push(
                "No literal project version found; using 0.1.0 (override with --version).".into(),
            );
            "0.1.0".into()
        });
    let version = conan_version(version, &mut metadata);
    if !valid_word(&name) || !valid_word(&version) {
        return Err(format!(
            "invalid package name/version {name}/{version}; use --name and --version"
        ));
    }
    if system == System::Bitbake && !options.local_recipes.is_empty() {
        return Err(
            "local Conan recipes are supported for Meson/CMake, not native BitBake builds".into(),
        );
    }
    // A previous generated default should track a corrected package name.
    if existing.name.as_deref() != Some(&name)
        && existing.pkg_config_name == existing.name
        && fs::read_to_string(root.join("conanfile.py"))
            .is_ok_and(|s| s.starts_with("# Generated by projectsetup."))
    {
        existing.pkg_config_name = None;
    }
    let local = if system != System::Bitbake {
        resolve::apply(
            &root,
            &mut metadata,
            &mut options,
            existing,
            native.as_ref().and_then(|n| n.cide_root.as_deref()),
        )?
    } else {
        Vec::new()
    };
    let bitbake_dir = if system == System::Bitbake {
        let detected = inspect::enclosing_bitbake_dirs(&root);
        let relative = if let Some(dir) = options.bitbake_dir.as_deref() {
            if dir.is_absolute() {
                return Err(format!(
                    "expected a project-relative BitBake build directory: {}",
                    dir.display()
                ));
            }
            let resolved = root
                .join(dir)
                .canonicalize()
                .map_err(|e| format!("{}: {e}", dir.display()))?;
            relative_build_path(&root, &resolved)?
        } else if let [dir] = detected.as_slice() {
            // Avoid following a discovered build-directory symlink at runtime.
            let resolved = dir
                .canonicalize()
                .map_err(|e| format!("{}: {e}", dir.display()))?;
            relative_build_path(&root, &resolved)?
        } else if detected.is_empty() {
            ".".into()
        } else {
            return Err(
                "multiple initialized BitBake build directories; specify --bitbake-build-dir"
                    .into(),
            );
        };
        if !root.join(&relative).join("conf/local.conf").is_file()
            || !root.join(&relative).join("conf/bblayers.conf").is_file()
        {
            metadata.warnings.push("BitBake build directory is not initialized; initialize it before building or use --bitbake-build-dir.".into());
        }
        relative
    } else {
        ".".into()
    };
    if system == System::Bitbake && options.targets.is_empty() {
        return Err("BitBake requires --bitbake-target NAME or a single --recipe FILE".into());
    }
    if options.targets.iter().any(|t| !valid_word(t)) {
        return Err("invalid BitBake target name".into());
    }
    if system != System::Bitbake && (options.bitbake_dir.is_some() || !options.targets.is_empty()) {
        return Err("BitBake target/build-dir options require --system bitbake".into());
    }
    if system == System::Bitbake
        && (!options.requires.is_empty() || !options.tool_requires.is_empty())
    {
        return Err("BitBake resolves its own dependencies; use --system meson/cmake with --recipe to generate a native Conan package".into());
    }
    for dep in &metadata.dependencies {
        let mapped = options.requires.contains_key(&dep.to_ascii_lowercase())
            || options
                .tool_requires
                .contains_key(&dep.to_ascii_lowercase());
        eprintln!("dependency: {dep}{}", if mapped { " (mapped)" } else { "" });
    }
    for tool in &metadata.pixi_build_tools {
        eprintln!("dependency: {tool} (provided by Pixi)");
    }
    for warning in &metadata.warnings {
        eprintln!("warning: {warning}");
    }
    let files = render::generate(
        &root,
        system,
        &name,
        &version,
        &metadata,
        &options,
        &local,
        &bitbake_dir,
        native.as_ref(),
    )?;
    // Preflight every target (including broken symlinks); never follow links or
    // partially write a set merely because another target already exists.
    if !options.dry_run {
        for (filename, _) in &files {
            let path = root.join(filename);
            match fs::symlink_metadata(&path) {
                Ok(info) if !info.is_file() || info.file_type().is_symlink() => {
                    return Err(format!("refusing non-regular output {}", path.display()));
                }
                Ok(_) if !options.force => {
                    return Err(format!(
                        "{} already exists; use --dry-run to inspect or --force to replace",
                        path.display()
                    ));
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
        if system != System::Bitbake && root.join("conanfile.txt").exists() {
            eprintln!(
                "warning: only literal requirements from conanfile.txt are migrated; review custom options and generators."
            );
        }
    }
    for (filename, contents) in files {
        if options.dry_run {
            println!("--- {filename} ---\n{contents}");
        } else {
            let path = root.join(filename);
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(!options.force)
                .create(options.force)
                .truncate(options.force)
                .open(&path)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            file.write_all(contents.as_bytes())
                .map_err(|e| format!("{}: {e}", path.display()))?;
            println!("created {}", path.display());
        }
    }
    Ok(())
}

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--validate") {
        match validate::run(args) {
            Ok(true) => return,
            Ok(false) => std::process::exit(1),
            Err(error) => {
                eprintln!("projectsetup: {error}");
                std::process::exit(2);
            }
        }
    }
    match parse(args).and_then(|options| match options {
        Some(options) => run(options),
        None => {
            print!("{HELP}");
            Ok(())
        }
    }) {
        Ok(()) => {}
        Err(error) => {
            eprintln!("projectsetup: {error}");
            std::process::exit(2);
        }
    }
}
