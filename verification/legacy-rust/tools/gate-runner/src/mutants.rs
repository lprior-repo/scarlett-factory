use std::env;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::os::unix::fs as unix_fs;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::regex_engine::replace_single_match;

const TEST_TIMEOUT_SECS: u64 = 900;

struct TempDirGuard {
    path: PathBuf,
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct CrateConfig {
    package: &'static str,
    crate_dir: &'static str,
    source_prefix: &'static str,
    mutant_list: &'static str,
    scratch_dir: PathBuf,
    test_args: Vec<Vec<String>>,
    boards_log_dir: Option<PathBuf>,
}

fn home_dir() -> PathBuf {
    env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

fn env_path_or(var: &str, default: PathBuf) -> PathBuf {
    env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or(default)
}

fn crate_test_selections(name: &str) -> Vec<Vec<String>> {
    let test = |target: &str, filter: Option<&str>| {
        let mut args = vec!["--test".to_owned(), target.to_owned()];
        if let Some(filter) = filter {
            args.push(filter.to_owned());
        }
        args
    };
    match name {
        "scarlett-runtime/boards" => vec![vec!["--lib".to_owned()], test("boards", None)],
        "scarlett-core/board-workflow" => vec![
            vec!["--lib".to_owned()],
            test("board_workflow", Some("start_coordinator_replay::")),
        ],
        "scarlett-runtime/turn" => vec![
            vec!["--lib".to_owned()],
            test("turn", Some("approval_park::")),
            test("turn", Some("replay_approval_classes::")),
        ],
        "scarlett-runtime/slack" => vec![vec!["--lib".to_owned()], test("slack", None)],
        _ => Vec::new(),
    }
}

fn crate_config(name: &str) -> Option<CrateConfig> {
    let cache = home_dir().join(".cache");
    match name {
        "scarlett-runtime/boards" => Some(CrateConfig {
            package: "scarlett-runtime",
            crate_dir: "crates/scarlett-runtime",
            source_prefix: "src/boards",
            mutant_list: "crates/scarlett-runtime/tests/boards/mutants/list.txt",
            scratch_dir: env_path_or("BOARDS_MUTANTS_DIR", cache.join("boards-mutants")),
            test_args: crate_test_selections("scarlett-runtime/boards"),
            boards_log_dir: env::var_os("BOARDS_MUTANTS_LOG_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from),
        }),
        "scarlett-core/board-workflow" => Some(CrateConfig {
            package: "scarlett-core",
            crate_dir: "crates/scarlett-core",
            source_prefix: "src/board_workflow",
            mutant_list: "crates/scarlett-core/tests/board_workflow/mutants/list.txt",
            scratch_dir: env_path_or("FBW_MUTANTS_DIR", cache.join("fbw-mutants")),
            test_args: crate_test_selections("scarlett-core/board-workflow"),
            boards_log_dir: None,
        }),
        "scarlett-runtime/turn" => Some(CrateConfig {
            package: "scarlett-runtime",
            crate_dir: "crates/scarlett-runtime",
            source_prefix: "src/turn",
            mutant_list: "crates/scarlett-runtime/tests/turn/mutants/list.txt",
            scratch_dir: env_path_or("AH_MUTANTS_DIR", cache.join("ah-mutants")),
            test_args: crate_test_selections("scarlett-runtime/turn"),
            boards_log_dir: None,
        }),
        "scarlett-runtime/slack" => Some(CrateConfig {
            package: "scarlett-runtime",
            crate_dir: "crates/scarlett-runtime",
            source_prefix: "src/slack",
            mutant_list: "crates/scarlett-runtime/tests/slack/mutants/list.txt",
            scratch_dir: env_path_or("SLACK_MUTANTS_DIR", cache.join("factory-slack-mutants")),
            test_args: crate_test_selections("scarlett-runtime/slack"),
            boards_log_dir: None,
        }),
        _ => None,
    }
}

fn resolve_repo_root(explicit: Option<&str>) -> PathBuf {
    if let Some(p) = explicit {
        return PathBuf::from(p);
    }
    if let Some(env_root) = env::var_os("SCARLETT_REPO_ROOT")
        && !env_root.is_empty()
    {
        return PathBuf::from(env_root);
    }
    if let Ok(out) = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !text.is_empty() {
            return PathBuf::from(text);
        }
    }
    env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn make_unique_run_dir(scratch: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(scratch)?;
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    for attempt in 0u32..1000 {
        let candidate = scratch.join(format!("run.{pid}.{nanos}.{attempt}"));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "failed to create unique scratch directory",
    ))
}

fn test_targets_exist(repo_root: &Path, config: &CrateConfig) -> bool {
    config.test_args.iter().all(|selection| {
        let Some(kind) = selection.first().map(String::as_str) else {
            return false;
        };
        match kind {
            "--lib" => repo_root
                .join(config.crate_dir)
                .join("src/lib.rs")
                .is_file(),
            "--test" => selection.get(1).is_some_and(|target| {
                repo_root
                    .join(config.crate_dir)
                    .join("tests")
                    .join(target)
                    .join("main.rs")
                    .is_file()
            }),
            _ => false,
        }
    })
}

fn copy_package_tree(source: &Path, destination: &Path) -> io::Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if matches!(name.to_str(), Some("target" | ".git" | "node_modules")) {
            continue;
        }
        let source_path = entry.path();
        let destination_path = destination.join(&name);
        let metadata = fs::symlink_metadata(&source_path)?;
        let file_type = metadata.file_type();
        if file_type.is_symlink() {
            unix_fs::symlink(fs::read_link(&source_path)?, destination_path)?;
        } else if file_type.is_dir() {
            copy_package_tree(&source_path, &destination_path)?;
        } else if file_type.is_file() {
            fs::copy(&source_path, &destination_path)?;
            let _ = fs::set_permissions(&destination_path, metadata.permissions());
        }
    }
    Ok(())
}

fn run_tests_with_timeout(
    workspace_root: &Path,
    target_dir: &Path,
    package: &str,
    test_args: &[Vec<String>],
    log_path: &Path,
) -> io::Result<i32> {
    File::create(log_path)?;
    let mut first_failure = 0;
    for selection in test_args {
        let log_file = fs::OpenOptions::new().append(true).open(log_path)?;
        let log_err = log_file.try_clone()?;
        let mut cmd = Command::new("cargo");
        cmd.current_dir(workspace_root)
            .args(["test", "--locked", "--offline", "-q", "--package", package])
            .args(selection)
            .env("CARGO_TARGET_DIR", target_dir)
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(log_err));
        let mut child = cmd.spawn()?;
        let deadline = Instant::now() + Duration::from_secs(TEST_TIMEOUT_SECS);
        let status_code = loop {
            if let Some(status) = child.try_wait()? {
                break status
                    .code()
                    .unwrap_or_else(|| status.signal().map_or(1, |signal| 128 + signal));
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break 124;
            }
            thread::sleep(Duration::from_millis(25));
        };
        if first_failure == 0 && status_code != 0 {
            first_failure = status_code;
        }
    }
    Ok(first_failure)
}

fn crate_source_dir(repo_root: &Path, config: &CrateConfig) -> PathBuf {
    repo_root.join(config.crate_dir)
}

fn prepare_workspace(repo_root: &Path, destination: &Path, crate_dir: &str) -> io::Result<()> {
    for name in [
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain",
        "rust-toolchain.toml",
    ] {
        let source = repo_root.join(name);
        if source.is_file() {
            fs::copy(source, destination.join(name))?;
        }
    }
    let cargo_config = repo_root.join(".cargo");
    if cargo_config.is_dir() {
        unix_fs::symlink(cargo_config, destination.join(".cargo"))?;
    }
    unix_fs::symlink(repo_root.join("rust"), destination.join("rust"))?;
    let crates_dir = destination.join("crates");
    fs::create_dir(&crates_dir)?;
    for member in [
        "scarlett-core",
        "scarlett-runtime",
        "scarlett-server",
        "scarlett-web",
    ] {
        let source = repo_root.join("crates").join(member);
        let target = crates_dir.join(member);
        if crate_dir == format!("crates/{member}") {
            copy_package_tree(&source, &target)?;
        } else {
            unix_fs::symlink(source, target)?;
        }
    }
    Ok(())
}

fn mapped_mutant_path(rel: &str, source_prefix: &str) -> Option<PathBuf> {
    rel.strip_prefix("src/")
        .map(|relative| Path::new(source_prefix).join(relative))
}

fn print_tail_stderr(path: &Path, count: usize) {
    if let Ok(content) = fs::read_to_string(path) {
        let lines: Vec<&str> = content.lines().collect();
        let start = lines.len().saturating_sub(count);
        for line in &lines[start..] {
            eprintln!("{line}");
        }
    }
}

fn log_has_test_failed(path: &Path) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    let reader = BufReader::new(file);
    for line in reader.lines().map_while(Result::ok) {
        if line.starts_with("test result: FAILED") {
            return true;
        }
    }
    false
}

pub fn split_mutation_line(line: &str) -> Option<(&str, &str, &str, &str)> {
    let mut rest = line;
    let mut fields = [""; 3];
    for slot in &mut fields {
        let idx = rest.find(" @@@")?;
        *slot = &rest[..idx];
        let after = &rest[idx + 4..];
        rest = after.strip_prefix(' ').unwrap_or(after);
    }
    Some((fields[0], fields[1], fields[2], rest))
}

fn is_safe_mutant_path(work_dir: &Path, rel: &Path) -> bool {
    if !rel.to_str().is_some_and(|path| path.starts_with("src/"))
        || !rel
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
    {
        return false;
    }
    let mut current = work_dir.to_path_buf();
    let parts: Vec<_> = rel.components().collect();
    for (index, component) in parts.iter().enumerate() {
        current.push(component.as_os_str());
        let Ok(metadata) = fs::symlink_metadata(&current) else {
            return false;
        };
        let is_last = index + 1 == parts.len();
        if metadata.file_type().is_symlink()
            || (!is_last && !metadata.is_dir())
            || (is_last && !metadata.is_file())
        {
            return false;
        }
    }
    true
}

fn default_cargo_target(repo_root: &Path) -> PathBuf {
    let target = repo_root.join("target");
    env_path_or("CARGO_TARGET_DIR", target)
}

pub fn run_mutants(args: &[String]) -> i32 {
    let mut repo_arg: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                println!("usage: gate-runner mutants <crate> [FILTER] [--repo-root PATH]");
                return 0;
            }
            "--repo-root" => {
                if i + 1 >= args.len() {
                    eprintln!("mutants: --repo-root requires a path");
                    return 2;
                }
                repo_arg = Some(args[i + 1].clone());
                i += 2;
            }
            other => {
                positional.push(other.to_owned());
                i += 1;
            }
        }
    }
    if positional.is_empty() || positional.len() > 2 {
        eprintln!("usage: gate-runner mutants <crate> [FILTER] [--repo-root PATH]");
        return 2;
    }
    let target = &positional[0];
    let filter = positional.get(1).map(String::as_str).unwrap_or("");
    let Some(config) = crate_config(target) else {
        eprintln!(
            "mutants: unsupported target '{target}' (expected one of: scarlett-runtime/boards, scarlett-core/board-workflow, scarlett-runtime/turn, scarlett-runtime/slack)"
        );
        return 2;
    };
    let repo_root = resolve_repo_root(repo_arg.as_deref());
    let source_crate = crate_source_dir(&repo_root, &config);
    let list_path = repo_root.join(config.mutant_list);
    if !source_crate.is_dir() || !list_path.is_file() {
        eprintln!("mutants: missing crate source or mutant list for '{target}'");
        return 2;
    }
    if !test_targets_exist(&repo_root, &config) {
        eprintln!("mutants: missing configured test target for '{target}'");
        return 2;
    }
    let target_dir = default_cargo_target(&repo_root);
    let root = match make_unique_run_dir(&config.scratch_dir) {
        Ok(directory) => directory,
        Err(err) => {
            eprintln!("mutants: failed to create scratch dir: {err}");
            return 2;
        }
    };
    let _guard = TempDirGuard { path: root.clone() };
    if let Err(err) = prepare_workspace(&repo_root, &root, config.crate_dir) {
        eprintln!("mutants: failed to prepare workspace: {err}");
        return 2;
    }

    let workspace_root = root;
    let work_crate = workspace_root.join(config.crate_dir);
    let test_log = workspace_root.join("test.log");
    match run_tests_with_timeout(
        &workspace_root,
        &target_dir,
        config.package,
        &config.test_args,
        &test_log,
    ) {
        Ok(0) => {}
        Ok(_) => {
            eprintln!("Baseline failed for {target}");
            print_tail_stderr(&test_log, 30);
            return 2;
        }
        Err(err) => {
            eprintln!("Baseline failed for {target}: {err}");
            return 2;
        }
    }

    let list_content = match fs::read_to_string(&list_path) {
        Ok(content) => content,
        Err(err) => {
            eprintln!("mutants: failed to read {}: {err}", list_path.display());
            return 2;
        }
    };

    let mut caught = 0u64;
    let mut survived = 0u64;
    let mut broken = 0u64;
    for raw_line in list_content.lines() {
        if raw_line.is_empty() || raw_line.starts_with('#') {
            continue;
        }
        let Some((id, file_rel, from_pat, to_rep)) = split_mutation_line(raw_line) else {
            return 2;
        };
        if !id.contains(filter) {
            continue;
        }
        let Some(mutant_path) = mapped_mutant_path(file_rel, config.source_prefix) else {
            eprintln!("mutants: invalid mutant path for {id}");
            return 2;
        };
        if !is_safe_mutant_path(&work_crate, &mutant_path) {
            eprintln!("mutants: unsafe or missing mutant file for {id}");
            return 2;
        }
        let work_file = work_crate.join(&mutant_path);
        let original_file = source_crate.join(&mutant_path);
        let mutated = match fs::read_to_string(&work_file) {
            Ok(text) => replace_single_match(&text, from_pat, to_rep),
            Err(err) => Err(err.to_string()),
        };
        match run_one_mutant(
            &test_log,
            &workspace_root,
            &target_dir,
            &work_file,
            &original_file,
            mutated,
            &config,
            id,
        ) {
            MutantResult::Caught => caught += 1,
            MutantResult::Survived => survived += 1,
            MutantResult::Broken => broken += 1,
            MutantResult::RestoreFailed(err) => {
                eprintln!("mutants: failed to restore {}: {err}", work_file.display());
                return 2;
            }
        }
    }
    let total = caught + survived + broken;
    println!("mutants: {total}  caught: {caught}  survived: {survived}  broken: {broken}");
    if caught > 0 && survived == 0 && broken == 0 {
        0
    } else {
        1
    }
}

#[derive(Debug)]
enum MutantResult {
    Caught,
    Survived,
    Broken,
    RestoreFailed(io::Error),
}

fn run_one_mutant(
    log: &Path,
    workspace: &Path,
    target_dir: &Path,
    work_file: &Path,
    original_file: &Path,
    mutation: Result<String, String>,
    config: &CrateConfig,
    id: &str,
) -> MutantResult {
    let result = match mutation {
        Err(_) => MutantResult::Broken,
        Ok(content) if fs::write(work_file, &content).is_err() => MutantResult::Broken,
        Ok(_) => match run_tests_with_timeout(
            workspace,
            target_dir,
            config.package,
            &config.test_args,
            log,
        ) {
            Ok(0) => MutantResult::Survived,
            Ok(101) if log_has_test_failed(log) => MutantResult::Caught,
            _ => {
                print_tail_stderr(log, 8);
                MutantResult::Broken
            }
        },
    };
    println!(
        "{} {id}",
        match result {
            MutantResult::Caught => "CAUGHT  ",
            MutantResult::Survived => "SURVIVED",
            _ => "BROKEN  ",
        }
    );
    if let Some(log_dir) = &config.boards_log_dir {
        let _ = fs::copy(log, log_dir.join(format!("{id}.log")));
    }
    match fs::copy(original_file, work_file) {
        Ok(_) => result,
        Err(err) => MutantResult::RestoreFailed(err),
    }
}
