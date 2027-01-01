//! Validate the generated native recipe graph through build-wrapper. The
//! scheduler, persistence, hashing and process control are entirely Rust.
use crate::{Result, render, valid_word};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const IGNORE: &[&str] = &[
    ".git",
    ".pixi",
    "build",
    "target",
    ".products",
    ".build-wrapper-cache",
    ".projectsetup-validation",
    ".validation",
    "pixi.lock",
];

const HELP: &str = "projectsetup PROJECT --validate [OPTIONS]
  --wrapper COMMAND        build-wrapper executable (default: build-wrapper)
  --pixi-manifest FILE     Shared Pixi manifest (default: PROJECT/pixi.toml)
  --conan-home DIR         Use a dedicated Conan home (default: .projectsetup-validation/conan-home)
  --jobs N                 Parallel independent validations (default: 1)
  --timeout SECONDS        Timeout for one build (default: 7200)
  --retry                  Retry failures and repeat-cache failures
  --recheck                Validate all selected packages again (may reuse Conan binaries)
  --only NAME              Validate a package and its transitive dependencies (repeatable)
  --prioritize NAME        Give a package and its prerequisites priority (repeatable)
  --prune-builds            Clean source/build caches of successful recipes; preserve binaries
  --rebuild-packages       Remove selected package binaries before each validation (requires --jobs 1)
";

#[derive(Debug)]
struct Options {
    root: PathBuf,
    wrapper: String,
    manifest: Option<PathBuf>,
    home: Option<PathBuf>,
    jobs: usize,
    timeout: Duration,
    retry: bool,
    recheck: bool,
    only: Vec<String>,
    priority: Vec<String>,
    prune: bool,
    rebuild: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            root: ".".into(),
            wrapper: "build-wrapper".into(),
            manifest: None,
            home: None,
            jobs: 1,
            timeout: Duration::from_secs(7200),
            retry: false,
            recheck: false,
            only: vec![],
            priority: vec![],
            prune: false,
            rebuild: false,
        }
    }
}

fn parse(args: Vec<String>) -> Result<Option<Options>> {
    let mut opts = Options::default();
    let mut root = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut next = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--validate" => {}
            "-h" | "--help" => return Ok(None),
            "--wrapper" => opts.wrapper = next()?,
            "--pixi-manifest" => opts.manifest = Some(next()?.into()),
            "--conan-home" => opts.home = Some(next()?.into()),
            "--jobs" => opts.jobs = next()?.parse().map_err(|_| "invalid --jobs")?,
            "--timeout" => {
                opts.timeout =
                    Duration::from_secs(next()?.parse().map_err(|_| "invalid --timeout")?)
            }
            "--retry" => opts.retry = true,
            "--recheck" => opts.recheck = true,
            "--only" => opts.only.push(next()?),
            "--prioritize" => opts.priority.push(next()?),
            "--prune-builds" => opts.prune = true,
            "--rebuild-packages" => opts.rebuild = true,
            _ if arg.starts_with('-') => return Err(format!("unknown validation option: {arg}")),
            _ if root.is_none() => root = Some(PathBuf::from(arg)),
            _ => return Err(format!("unexpected validation argument: {arg}")),
        }
    }
    opts.root = root.unwrap_or_else(|| ".".into());
    if opts.jobs == 0 || opts.timeout.is_zero() {
        return Err("--jobs and --timeout must be positive".into());
    }
    if opts.rebuild && opts.jobs != 1 {
        return Err(
            "--rebuild-packages requires --jobs 1 to avoid invalidating active dependencies".into(),
        );
    }
    if opts.rebuild {
        opts.recheck = true;
    }
    Ok(Some(opts))
}

#[derive(Clone, Debug)]
struct Recipe {
    reference: String,
    folder: PathBuf,
    deps: Vec<String>,
    digest: String,
}
fn string(value: &Value, key: &str) -> Result<String> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("missing {key} in graph"))
}
fn strings(value: &Value) -> Result<Vec<String>> {
    value
        .as_array()
        .ok_or("expected graph array")?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or("expected graph string".into())
        })
        .collect()
}
fn read_json(path: &Path) -> Result<Value> {
    let data = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_slice(&data).map_err(|e| format!("{}: {e}", path.display()))
}
fn name(reference: &str) -> &str {
    reference.split('/').next().unwrap_or(reference)
}
fn graph(root: &Path) -> Result<(Vec<String>, BTreeMap<String, Recipe>)> {
    let graph = read_json(&root.join("projectsetup-graph.json"))?;
    let order = strings(&graph["build_order"])?;
    if order.is_empty() {
        return Err("no dependency-ready recipes".into());
    }
    let mut recipes = BTreeMap::new();
    for record in graph["recipes"]
        .as_array()
        .ok_or("missing recipes in graph")?
    {
        if record["status"] != "ready" {
            continue;
        }
        let reference = string(record, "reference")?;
        if !reference.split_once('/').is_some_and(|(n, v)| {
            valid_word(n)
                && !v.is_empty()
                && !v
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '"' | '\'' | '\\' | '/'))
        }) {
            return Err(format!("invalid package reference {reference}"));
        }
        let path = root
            .join(string(record, "recipe")?)
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let folder = path.parent().ok_or("recipe has no parent")?.to_owned();
        if !folder.starts_with(root) || folder == root || !folder.join("conanfile.py").is_file() {
            return Err(format!(
                "recipe outside workspace or missing generated Conan recipe: {}",
                folder.display()
            ));
        }
        let deps = strings(&record["local_dependencies"])?;
        if recipes
            .insert(
                reference.clone(),
                Recipe {
                    reference,
                    folder,
                    deps,
                    digest: String::new(),
                },
            )
            .is_some()
        {
            return Err("duplicate ready package".into());
        }
    }
    let mut seen = BTreeSet::new();
    for reference in &order {
        let r = recipes
            .get(reference)
            .ok_or("build order contains unknown package")?;
        if r.deps.iter().any(|d| !seen.contains(d)) || !seen.insert(reference.clone()) {
            return Err(format!("invalid dependency order at {reference}"));
        }
    }
    if seen.len() != recipes.len() {
        return Err("build order does not match all ready recipes".into());
    }
    Ok((order, recipes))
}
fn resolve_program(program: &str) -> Result<PathBuf> {
    let path = Path::new(program);
    let paths = if path.components().count() > 1 {
        vec![path.to_owned()]
    } else {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|p| p.join(program))
            .collect()
    };
    paths
        .into_iter()
        .find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0))
        .ok_or_else(|| format!("{program} is not executable or not on PATH"))?
        .canonicalize()
        .map_err(|e| e.to_string())
}
fn resolve_pixi() -> Result<PathBuf> {
    // Match build-wrapper's default and explicit override exactly; otherwise
    // a PATH installation could pass preflight while the wrapper uses a
    // different executable in ~/.pixi/bin.
    match std::env::var("PIXI_BIN") {
        Ok(program) if !program.is_empty() => resolve_program(&program),
        Ok(_) => Err("PIXI_BIN is empty".into()),
        Err(std::env::VarError::NotPresent) => {
            let home = std::env::var("HOME")
                .map_err(|err| format!("cannot resolve Pixi: HOME: {err}; set PIXI_BIN"))?;
            if home.is_empty() {
                return Err("cannot resolve Pixi: HOME is empty; set PIXI_BIN".into());
            }
            let path = Path::new(&home).join(".pixi/bin/pixi");
            resolve_program(&path.to_string_lossy()).map_err(|e| format!("{e}; set PIXI_BIN"))
        }
        Err(err) => Err(format!("invalid PIXI_BIN: {err}")),
    }
}
fn sorted_entries(path: &Path) -> Result<Vec<fs::DirEntry>> {
    let mut entries = fs::read_dir(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|e| e.to_string())?;
    entries.sort_by_key(|e| e.file_name());
    Ok(entries)
}
fn skip(file: &OsStr) -> bool {
    IGNORE.iter().any(|name| file == OsStr::new(name))
}
fn hash_file(hash: &mut Sha256, path: &Path) -> Result<()> {
    let mut f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut block = [0; 65536];
    loop {
        let n = f.read(&mut block).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hash.update(&block[..n]);
    }
    Ok(())
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn hash_field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}
fn hash_tree(hash: &mut Sha256, path: &Path, root: &Path) -> Result<()> {
    for entry in sorted_entries(path)? {
        if skip(&entry.file_name()) {
            continue;
        }
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        hash_field(
            hash,
            path.strip_prefix(root)
                .map_err(|e| e.to_string())?
                .as_os_str()
                .as_encoded_bytes(),
        );
        if kind.is_symlink() {
            hash.update(b"link");
            hash_field(
                hash,
                fs::read_link(path)
                    .map_err(|e| e.to_string())?
                    .as_os_str()
                    .as_encoded_bytes(),
            );
        } else if kind.is_dir() {
            hash.update(b"dir");
            hash_tree(hash, &path, root)?;
        } else if kind.is_file() {
            hash.update(b"file");
            hash.update(
                fs::metadata(&path)
                    .map_err(|e| e.to_string())?
                    .permissions()
                    .mode()
                    .to_le_bytes(),
            );
            let mut file_hash = Sha256::new();
            hash_file(&mut file_hash, &path)?;
            hash.update(file_hash.finalize());
        } else {
            return Err(format!("unsupported recipe input: {}", path.display()));
        }
    }
    Ok(())
}
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for entry in sorted_entries(from)? {
        if skip(&entry.file_name()) {
            continue;
        }
        let path = entry.path();
        let target = to.join(entry.file_name());
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        if kind.is_symlink() {
            // Preserve a recipe-local link; do not copy targets outside the tree.
            symlink(fs::read_link(path).map_err(|e| e.to_string())?, target)
                .map_err(|e| e.to_string())?;
        } else if kind.is_dir() {
            copy_tree(&path, &target)?;
        } else if kind.is_file() {
            fs::copy(&path, &target).map_err(|e| format!("{}: {e}", path.display()))?;
        } else {
            return Err(format!("unsupported recipe input {}", path.display()));
        }
    }
    Ok(())
}
fn closure(seeds: &[String], recipes: &BTreeMap<String, Recipe>) -> Result<BTreeSet<String>> {
    let mut selected = BTreeSet::new();
    let mut todo = Vec::new();
    for seed in seeds {
        let found: Vec<_> = recipes
            .keys()
            .filter(|r| *r == seed || name(r) == seed)
            .cloned()
            .collect();
        if found.len() != 1 {
            return Err(format!("unknown or ambiguous ready package: {seed}"));
        }
        todo.extend(found);
    }
    while let Some(r) = todo.pop() {
        if selected.insert(r.clone()) {
            todo.extend(recipes[&r].deps.clone());
        }
    }
    Ok(selected)
}
fn priorities(order: &[String], recipes: &BTreeMap<String, Recipe>) -> BTreeMap<String, usize> {
    let mut reverse: BTreeMap<String, BTreeSet<String>> =
        order.iter().map(|r| (r.clone(), BTreeSet::new())).collect();
    for r in order.iter().rev() {
        let mut descendants = reverse[r].clone();
        descendants.insert(r.clone());
        for dep in &recipes[r].deps {
            reverse
                .get_mut(dep)
                .expect("validated graph")
                .extend(descendants.clone());
        }
    }
    reverse.into_iter().map(|(r, d)| (r, d.len())).collect()
}
fn save(path: &Path, state: &BTreeMap<String, Value>, home: &Path) -> Result<()> {
    let temporary = path.with_extension("tmp");
    let bytes =
        serde_json::to_vec_pretty(&json!({"schema": 1, "conan_home": home, "recipes": state}))
            .map_err(|e| e.to_string())?;
    fs::write(&temporary, bytes).map_err(|e| e.to_string())?;
    fs::rename(&temporary, path).map_err(|e| e.to_string())
}
fn lock(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.try_lock()
        .map_err(|e| format!("validation is already using {}: {e}", path.display()))?;
    Ok(file)
}
fn canonical_dir(path: &Path) -> Result<PathBuf> {
    fs::create_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))?;
    path.canonicalize().map_err(|e| e.to_string())
}
#[derive(Clone)]
struct Context {
    root: PathBuf,
    work: PathBuf,
    manifest: PathBuf,
    wrapper: PathBuf,
    pixi: PathBuf,
    home: PathBuf,
    timeout: Duration,
    rebuild: bool,
}
fn command(context: &Context, executable: &Path) -> Command {
    let mut cmd = Command::new(executable);
    cmd.env("CONAN_HOME", &context.home)
        .env("PIXI_BIN", &context.pixi);
    if std::env::var_os("PROJECTSETUP_CIDE_ROOT").is_none() {
        cmd.env("PROJECTSETUP_CIDE_ROOT", &context.root);
    }
    cmd
}
fn wait_child(mut child: Child, timeout: Duration) -> Result<i32> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return Ok(status.code().unwrap_or(1));
        }
        if start.elapsed() >= timeout {
            // The wrapper starts Conan, Ninja, tests, etc. in its process group.
            // Kill the entire owned group, not just the wrapper process.
            let pid = format!("-{}", child.id());
            let _ = Command::new("kill").args(["-TERM", "--", &pid]).status();
            let grace = Instant::now();
            while grace.elapsed() < Duration::from_secs(5) {
                if child.try_wait().map_err(|e| e.to_string())?.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = Command::new("kill").args(["-KILL", "--", &pid]).status();
            let _ = child.kill();
            let _ = child.wait();
            return Ok(124);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
fn run_logged(cmd: &mut Command, log: &File, timeout: Duration) -> Result<i32> {
    cmd.stdout(Stdio::from(log.try_clone().map_err(|e| e.to_string())?))
        .stderr(Stdio::from(log.try_clone().map_err(|e| e.to_string())?))
        .stdin(Stdio::null())
        .process_group(0);
    wait_child(
        cmd.spawn()
            .map_err(|e| format!("failed to start {:?}: {e}", cmd.get_program()))?,
        timeout,
    )
}
fn pixi_command(context: &Context) -> Command {
    let mut cmd = command(context, &context.pixi);
    cmd.args(["run", "--manifest-path"])
        .arg(&context.manifest)
        .args(["--executable", "--", "conan"]);
    cmd
}
fn preflight(context: &Context) -> Result<()> {
    // Every recipe uses this manifest and Conan home. Detect a malformed
    // manifest, failed environment solve or unavailable Conan once, before
    // recording any package outcomes or launching concurrent workers.
    let path = context.work.join("logs").join("preflight.log");
    let log = File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut cmd = pixi_command(context);
    cmd.current_dir(&context.root)
        .args(["profile", "list", "--format=json"]);
    println!(
        "Checking shared Pixi/Conan environment: {}",
        context.manifest.display()
    );
    let code = run_logged(&mut cmd, &log, context.timeout)?;
    if code != 0 {
        let output = fs::read(&path).unwrap_or_default();
        let tail = &output[output.len().saturating_sub(4096)..];
        return Err(format!(
            "shared Pixi/Conan environment check failed (exit {code}); no recipe validations were started. Log: {}\n{}",
            path.display(),
            String::from_utf8_lossy(tail).trim()
        ));
    }
    // A freshly generated subset often has a fresh Conan home as well.
    // The scheduler owns the home lock, so bootstrap the default profile
    // once here rather than letting parallel wrapper workers all detect it.
    // Never overwrite an existing user/default profile.
    if !context.home.join("profiles/default").is_file() {
        let mut cmd = pixi_command(context);
        cmd.current_dir(&context.root).args(["profile", "detect"]);
        let code = run_logged(&mut cmd, &log, context.timeout)?;
        if code != 0 {
            let output = fs::read(&path).unwrap_or_default();
            let tail = &output[output.len().saturating_sub(4096)..];
            return Err(format!(
                "shared Conan profile detection failed (exit {code}); no recipe validations were started. Log: {}\n{}",
                path.display(),
                String::from_utf8_lossy(tail).trim()
            ));
        }
    }
    Ok(())
}
fn invoke(context: &Context, consumer: &Path, log: &File, force: bool) -> Result<i32> {
    let mut cmd = command(context, &context.wrapper);
    cmd.current_dir(consumer)
        .args(["--pixi-manifest"])
        .arg(&context.manifest);
    if force {
        cmd.arg("--force");
    }
    run_logged(
        &mut cmd,
        log,
        if force {
            context.timeout
        } else {
            Duration::from_secs(120)
        },
    )
}
#[derive(Debug, PartialEq, Eq)]
struct LogEvidence {
    repeat_skipped: bool,
    built_from_source: bool,
    test_notes: BTreeSet<String>,
}

fn log_evidence(
    path: &Path,
    reference: &str,
    rc: i32,
    repeat_rc: Option<i32>,
) -> Result<LogEvidence> {
    let mut repeated = false;
    let mut skipped = false;
    let mut repeated_work = false;
    let mut built = false;
    let mut test_notes = BTreeSet::new();
    let needle = format!("Building from source {reference}:");
    for line in BufReader::new(File::open(path).map_err(|e| e.to_string())?).split(b'\n') {
        let bytes = line.map_err(|e| e.to_string())?;
        let line = String::from_utf8_lossy(&bytes);
        if line == "--- REPEAT ---" {
            repeated = true;
            continue;
        }
        if repeated {
            if line.contains("[BLT]") {
                skipped |= line.contains("Nothing to do.") || line.contains("Build: Skipped");
                repeated_work |= line.contains("Build: Running") || line.contains("Setup: Running");
            }
        } else {
            built |= line.contains(&needle);
            // These are limitations of actual upstream test execution,
            // not package-build failures. Never count them as test passes.
            if line.contains("No CTest tests registered") || line.contains("No tests were found") {
                test_notes.insert("No CTest tests registered".into());
            }
            if line.contains("could not find 'runtest'") {
                test_notes.insert("DejaGnu runtest unavailable".into());
            }
        }
    }
    Ok(LogEvidence {
        repeat_skipped: rc == 0 && repeat_rc == Some(0) && skipped && !repeated_work,
        built_from_source: built,
        test_notes,
    })
}
fn validate(context: &Context, recipe: &Recipe) -> Result<Value> {
    let reference = &recipe.reference;
    // The full reference is hashed into the directory so distinct versions
    // cannot silently share a consumer or a cache receipt.
    let key = format!(
        "{}-{}",
        name(reference),
        hex(&Sha256::digest(reference.as_bytes()))
    );
    let consumer = canonical_dir(&context.work.join("consumers").join(&key))?;
    let local = consumer.join("recipe");
    if local.exists() {
        fs::remove_dir_all(&local).map_err(|e| e.to_string())?;
    }
    copy_tree(&recipe.folder, &local)?;
    // Conan's API requires a conanfile.py. This is only declarative package
    // input; the validator itself never executes a separate Python script.
    fs::write(consumer.join("conanfile.py"), format!(
        "from conan import ConanFile\nclass Validation(ConanFile):\n    settings = \"os\", \"arch\", \"compiler\", \"build_type\"\n    requires = {}\n    def build(self):\n        self.output.info({})\n",
        render::quote(reference), render::quote(&format!("Validated {reference}"))
    )).map_err(|e| e.to_string())?;
    fs::write(
        consumer.join("build-wrapper.toml"),
        "[conan]\nlocal_recipes = [\"recipe\"]\n",
    )
    .map_err(|e| e.to_string())?;
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let path = context.work.join("logs").join(format!("{key}-{time}.log"));
    let mut log = File::create(&path).map_err(|e| e.to_string())?;
    println!("START {reference}");
    let start = Instant::now();
    if context.rebuild {
        // Only the explicit validation Conan home is touched. Keep export
        // recipes so downstream packages can resolve their references.
        let mut cmd = pixi_command(context);
        cmd.args(["remove", &format!("{reference}:*"), "--confirm"]);
        let code = run_logged(&mut cmd, &log, Duration::from_secs(120))?;
        if code != 0 {
            return Err(format!(
                "could not remove package binaries for {reference}, exit {code}"
            ));
        }
    }
    let rc = invoke(context, &consumer, &log, true)?;
    let repeat = if rc == 0 {
        writeln!(log, "\n--- REPEAT ---").map_err(|e| e.to_string())?;
        log.flush().map_err(|e| e.to_string())?;
        Some(invoke(context, &consumer, &log, false)?)
    } else {
        None
    };
    let LogEvidence {
        repeat_skipped: skipped,
        built_from_source: built,
        test_notes,
    } = log_evidence(&path, reference, rc, repeat)?;
    let status = if rc == 0 { "passed" } else { "failed" };
    println!("END {reference} {status}; repeat skipped={skipped}; source build={built}");
    Ok(
        json!({"reference": reference, "digest": recipe.digest, "status": status, "rc": rc, "repeat": repeat, "repeat_skipped": skipped, "built_from_source": built, "test_notes": test_notes, "log": path, "seconds": start.elapsed().as_secs_f64()}),
    )
}
fn prune(context: &Context, references: &mut Vec<String>) {
    for reference in references.drain(..) {
        let mut cmd = pixi_command(context);
        cmd.args([
            "cache", "clean", &reference, "--build", "--source", "-vquiet",
        ]);
        let path = context.work.join("logs").join("prune.log");
        if let Ok(log) = OpenOptions::new().create(true).append(true).open(path)
            && !matches!(run_logged(&mut cmd, &log, Duration::from_secs(120)), Ok(0))
        {
            eprintln!("warning: cache cleanup failed for {reference}");
        }
    }
}

fn available_kib(text: &str) -> Option<u64> {
    // POSIX df -P uses one line per filesystem and -k uses 1024-byte units.
    text.lines().last()?.split_whitespace().nth(3)?.parse().ok()
}

fn cleanup_needs_idle(home: &Path, queued: usize, jobs: usize) -> bool {
    if queued == 0 {
        return false;
    }
    // Drain active builds for safe cleanup only when space is getting low.
    // A long-running test must not otherwise hold up unrelated packages.
    let free_kib = Command::new("df")
        .args(["-Pk", "--"])
        .arg(home)
        .env("LC_ALL", "C")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| available_kib(&String::from_utf8_lossy(&output.stdout)));
    free_kib.map_or(queued >= jobs.saturating_mul(2).max(6), |free| {
        free < 3 * 1024 * 1024
    })
}

pub fn run(args: Vec<String>) -> Result<bool> {
    let Some(options) = parse(args)? else {
        print!("{HELP}");
        return Ok(true);
    };
    let root = options.root.canonicalize().map_err(|e| e.to_string())?;
    let (order, mut recipes) = graph(&root)?;
    let work = canonical_dir(&root.join(".projectsetup-validation"))?;
    let home = canonical_dir(&options.home.unwrap_or_else(|| work.join("conan-home")))?;
    let _workspace_lock = lock(&work.join("run.lock"))?;
    let _cache_lock = lock(&home.join(".projectsetup-validation.lock"))?;
    let manifest = options
        .manifest
        .unwrap_or_else(|| root.join("pixi.toml"))
        .canonicalize()
        .map_err(|e| format!("Pixi manifest: {e}"))?;
    let wrapper = resolve_program(&options.wrapper)?;
    let pixi = resolve_pixi()?;
    fs::create_dir_all(work.join("logs")).map_err(|e| e.to_string())?;
    let context = Context {
        root,
        work,
        home,
        manifest,
        wrapper,
        pixi,
        timeout: options.timeout,
        rebuild: options.rebuild,
    };
    // Pixi may create/update its lockfile here, so fingerprint only after
    // the shared environment has been checked and the lock is stable.
    preflight(&context)?;
    let mut environment = Sha256::new();
    hash_file(&mut environment, &context.manifest)?;
    if let Some(parent) = context.manifest.parent() {
        let p = parent.join("pixi.lock");
        if p.is_file() {
            hash_file(&mut environment, &p)?;
        }
    }
    hash_file(&mut environment, &context.wrapper)?;
    let environment_digest = environment.finalize();
    for reference in &order {
        let recipe = &recipes[reference];
        let mut hash = Sha256::new();
        hash.update(environment_digest);
        hash_field(&mut hash, reference.as_bytes());
        hash_tree(&mut hash, &recipe.folder, &recipe.folder)?;
        for dep in &recipe.deps {
            hash_field(&mut hash, recipes[dep].digest.as_bytes());
        }
        let digest = hex(&hash.finalize());
        recipes.get_mut(reference).expect("validated graph").digest = digest;
    }
    let selected = if options.only.is_empty() {
        order.iter().cloned().collect()
    } else {
        closure(&options.only, &recipes)?
    };
    let preferred = closure(&options.priority, &recipes)?;
    let scores = priorities(&order, &recipes);
    let state_path = context.work.join("state.json");
    let previous = if state_path.exists() {
        read_json(&state_path)?
    } else {
        json!({})
    };
    let mut state: BTreeMap<String, Value> =
        if previous["schema"] == 1 && previous["conan_home"] == json!(context.home) {
            serde_json::from_value(previous["recipes"].clone()).map_err(|e| e.to_string())?
        } else {
            BTreeMap::new()
        };
    state.retain(|reference, old| {
        recipes
            .get(reference)
            .is_some_and(|recipe| old["digest"] == recipe.digest)
            && (!selected.contains(reference)
                || (!options.recheck
                    && old["status"] != "blocked"
                    && !(options.retry
                        && (old["status"] == "failed" || old["repeat_skipped"] != true))))
    });
    // A previous result with an invalidated dependency cannot be reused.
    for reference in &order {
        if recipes[reference]
            .deps
            .iter()
            .any(|dep| state.get(dep).is_none_or(|v| v["status"] != "passed"))
        {
            state.remove(reference);
        }
    }
    let mut pending: Vec<_> = order
        .iter()
        .filter(|r| selected.contains(*r) && !state.contains_key(*r))
        .cloned()
        .collect();
    pending.sort_by_key(|r| (!preferred.contains(r), std::cmp::Reverse(scores[r])));
    save(&state_path, &state, &context.home)?;
    println!(
        "Validating {} of {} dependency-ready recipes; {} pending",
        selected.len(),
        order.len(),
        pending.len()
    );
    let (tx, rx) = mpsc::channel();
    let mut running = BTreeSet::new();
    let mut cleanup = Vec::new();
    std::thread::scope(|scope| -> Result<()> {
        while !pending.is_empty() || !running.is_empty() {
            let cleanup_pending =
                options.prune && cleanup_needs_idle(&context.home, cleanup.len(), options.jobs);
            let mut i = 0;
            while i < pending.len() {
                let r = &pending[i];
                let recipe = &recipes[r];
                let bad: Vec<_> = recipe
                    .deps
                    .iter()
                    .filter(|d| state.get(*d).is_some_and(|v| v["status"] != "passed"))
                    .collect();
                if !bad.is_empty() {
                    let r = pending.remove(i);
                    println!("BLOCKED {r}: {bad:?}");
                    state.insert(r.clone(), json!({"reference": r, "digest": recipe.digest, "status": "blocked", "blocked_by": bad}));
                    save(&state_path, &state, &context.home)?;
                } else if running.len() < options.jobs
                    && !cleanup_pending
                    && recipe
                        .deps
                        .iter()
                        .all(|d| state.get(d).is_some_and(|v| v["status"] == "passed"))
                {
                    let r = pending.remove(i);
                    running.insert(r.clone());
                    let tx = tx.clone();
                    let context = &context;
                    scope.spawn(move || {
                        let outcome = validate(context, recipe).unwrap_or_else(|error| {
                            eprintln!("ERROR {}: {error}", recipe.reference);
                            json!({"reference": recipe.reference, "digest": recipe.digest, "status": "failed", "error": error})
                        });
                        let _ = tx.send((r, outcome));
                    });
                } else {
                    i += 1;
                }
            }
            if running.is_empty() {
                if options.prune {
                    prune(&context, &mut cleanup);
                }
                if !pending.is_empty() {
                    return Err(format!("unresolved dependency order: {pending:?}"));
                }
                break;
            }
            let (r, result) = rx.recv().map_err(|e| e.to_string())?;
            running.remove(&r);
            if options.prune && result["status"] == "passed" {
                cleanup.push(r.clone());
            }
            state.insert(r, result);
            save(&state_path, &state, &context.home)?;
            // Never prune caches while another Conan process may access them.
            if running.is_empty() && options.prune {
                prune(&context, &mut cleanup);
            }
        }
        Ok(())
    })?;
    let mut counts = BTreeMap::new();
    let mut skips = 0;
    let mut built = 0;
    for r in &selected {
        let result = &state[r];
        *counts
            .entry(result["status"].as_str().unwrap_or("unknown"))
            .or_insert(0usize) += 1;
        skips += usize::from(result["repeat_skipped"] == true);
        built += usize::from(result["built_from_source"] == true);
    }
    println!(
        "Results: {counts:?}; repeat skips {skips}/{}; built from source {built}; logs {}",
        selected.len(),
        context.work.display()
    );
    Ok(counts.get("passed") == Some(&selected.len()) && skips == selected.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "projectsetup-validation-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn graph_fixture(root: &Path) {
        for name in ["a", "b", "c", "d"] {
            let dir = root.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("{name}.bb")), "test").unwrap();
            fs::write(dir.join("conanfile.py"), "generated").unwrap();
        }
        let record = |name: &str, deps: Vec<&str>| json!({"status":"ready","recipe":format!("{name}/{name}.bb"),"reference":format!("{name}/1"),"local_dependencies":deps});
        fs::write(root.join("projectsetup-graph.json"), serde_json::to_string(&json!({
            "build_order":["a/1","b/1","c/1","d/1"],
            "recipes":[record("a", vec![]), record("b",vec!["a/1"]), record("c",vec!["a/1","b/1"]),record("d",vec![])]
        })).unwrap()).unwrap();
    }
    #[test]
    fn graph_priority_and_closure() {
        let temp = Temp::new();
        graph_fixture(&temp.0);
        let (order, recipes) = graph(&temp.0).unwrap();
        assert_eq!(priorities(&order, &recipes)["a/1"], 2);
        let selected = closure(&["c".into()], &recipes).unwrap();
        assert_eq!(selected, ["a/1", "b/1", "c/1"].map(str::to_owned).into());
        assert!(closure(&["unknown".into()], &recipes).is_err());
    }
    #[test]
    fn graph_rejects_bad_dependency_order() {
        let temp = Temp::new();
        graph_fixture(&temp.0);
        let path = temp.0.join("projectsetup-graph.json");
        let mut value = read_json(&path).unwrap();
        value["build_order"] = json!(["c/1", "a/1", "b/1", "d/1"]);
        fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(graph(&temp.0).is_err());
    }
    #[test]
    fn repeat_detects_real_skip_and_source_build() {
        let temp = Temp::new();
        let log = temp.0.join("result.log");
        fs::write(
            &log,
            "Building from source a/1:abc\n--- REPEAT ---\n[BLT] 0.1 Nothing to do.\n",
        )
        .unwrap();
        let evidence = log_evidence(&log, "a/1", 0, Some(0)).unwrap();
        assert!(evidence.repeat_skipped && evidence.built_from_source);
        assert!(evidence.test_notes.is_empty());
        fs::write(&log, "Building from source b/1:abc\n--- REPEAT ---\n[BLT] 0.1 Build: Running\n[BLT] 0.2 Build: Skipped\n").unwrap();
        let evidence = log_evidence(&log, "a/1", 0, Some(0)).unwrap();
        assert!(!evidence.repeat_skipped && !evidence.built_from_source);
        assert!(
            !log_evidence(&log, "a/1", 0, Some(1))
                .unwrap()
                .repeat_skipped
        );
        fs::write(&log, "Building from source a/1:abc\nWARNING: could not find 'runtest'\nNo CTest tests registered by this configuration\n--- REPEAT ---\n[BLT] Nothing to do.\n").unwrap();
        let evidence = log_evidence(&log, "a/1", 0, Some(0)).unwrap();
        assert!(evidence.repeat_skipped && evidence.built_from_source);
        assert_eq!(evidence.test_notes.len(), 2);
    }
    #[test]
    fn fingerprint_ignores_generated_outputs_but_includes_source_and_symlink() {
        let temp = Temp::new();
        let source = temp.0.join("recipe");
        fs::create_dir_all(source.join("build")).unwrap();
        fs::write(source.join("data"), b"original").unwrap();
        let digest = || {
            let mut h = Sha256::new();
            hash_tree(&mut h, &source, &source).unwrap();
            h.finalize()
        };
        let original = digest();
        fs::write(source.join("build/ignored"), b"not an input").unwrap();
        assert_eq!(digest(), original);
        fs::write(source.join("data"), b"changed").unwrap();
        assert_ne!(digest(), original);
        symlink("data", source.join("link")).unwrap();
        let dest = temp.0.join("copy");
        copy_tree(&source, &dest).unwrap();
        assert!(!dest.join("build").exists());
        assert_eq!(
            fs::read_link(dest.join("link")).unwrap(),
            PathBuf::from("data")
        );
    }
    #[test]
    fn recheck_and_rebuild_require_valid_options() {
        assert!(parse(vec!["--validate".into(), "--jobs".into(), "0".into()]).is_err());
        assert!(
            parse(vec![
                "--validate".into(),
                "--jobs".into(),
                "2".into(),
                "--rebuild-packages".into()
            ])
            .is_err()
        );
        assert!(
            parse(vec!["--validate".into(), "--rebuild-packages".into()])
                .unwrap()
                .unwrap()
                .recheck
        );
    }

    #[test]
    fn disk_pressure_parser_uses_available_not_total_blocks() {
        assert_eq!(
            available_kib(
                "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/vdb 20000000 14000000 6000000 70% /workspace\n"
            ),
            Some(6000000)
        );
        assert_eq!(available_kib("df failed"), None);
    }
}
