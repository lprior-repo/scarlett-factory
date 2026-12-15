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
    name: &'static str,
    scratch_dir: PathBuf,
    test_args: Vec<String>,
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

fn crate_config(name: &str) -> Option<CrateConfig> {
    let cache = home_dir().join(".cache");
    match name {
        "factory-boards" => {
            let scratch_dir = env_path_or("BOARDS_MUTANTS_DIR", cache.join("boards-mutants"));
            let test_args = env::var("BOARDS_MUTANTS_TEST_ARGS")
                .unwrap_or_default()
                .split_ascii_whitespace()
                .map(str::to_owned)
                .collect();
            let boards_log_dir = env::var_os("BOARDS_MUTANTS_LOG_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from);
            Some(CrateConfig {
                name: "factory-boards",
                scratch_dir,
                test_args,
                boards_log_dir,
            })
        }
        "factory-board-workflow" => Some(CrateConfig {
            name: "factory-board-workflow",
            scratch_dir: env_path_or("FBW_MUTANTS_DIR", cache.join("fbw-mutants")),
            test_args: vec!["--test".to_owned(), "start_coordinator_replay".to_owned()],
            boards_log_dir: None,
        }),
        "factory-turn" => Some(CrateConfig {
            name: "factory-turn",
            scratch_dir: env_path_or("AH_MUTANTS_DIR", cache.join("ah-mutants")),
            test_args: vec![
                "--test".to_owned(),
                "approval_park".to_owned(),
                "--test".to_owned(),
                "replay_approval_classes".to_owned(),
            ],
            boards_log_dir: None,
        }),
        "factory-slack" => Some(CrateConfig {
            name: "factory-slack",
            scratch_dir: env_path_or("SLACK_MUTANTS_DIR", cache.join("factory-slack-mutants")),
            test_args: Vec::new(),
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

fn copy_dir_excluding_target(src: &Path, dst: &Path, is_root: bool) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if is_root && name == "target" {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        let meta = fs::symlink_metadata(&src_path)?;
        let ftype = meta.file_type();
        if ftype.is_symlink() {
            let link_target = fs::read_link(&src_path)?;
            unix_fs::symlink(link_target, dst_path)?;
        } else if ftype.is_dir() {
            copy_dir_excluding_target(&src_path, &dst_path, false)?;
        } else if ftype.is_file() {
            fs::copy(&src_path, &dst_path)?;
            let _ = fs::set_permissions(&dst_path, meta.permissions());
        }
    }
    Ok(())
}

fn run_tests_with_timeout(
    work_dir: &Path,
    target_dir: &Path,
    test_args: &[String],
    log_path: &Path,
) -> io::Result<i32> {
    let log_file = File::create(log_path)?;
    let log_err = log_file.try_clone()?;
    let manifest = work_dir.join("Cargo.toml");
    let mut cmd = Command::new("cargo");
    cmd.arg("test")
        .arg("--locked")
        .arg("--offline")
        .arg("-q")
        .arg("--manifest-path")
        .arg(&manifest)
        .args(test_args)
        .env("CARGO_TARGET_DIR", target_dir)
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err));
    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(TEST_TIMEOUT_SECS);
    loop {
        if let Some(status) = child.try_wait()? {
            let code = status
                .code()
                .unwrap_or_else(|| status.signal().map_or(1, |s| 128 + s));
            return Ok(code);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(124);
        }
        thread::sleep(Duration::from_millis(25));
    }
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

fn is_safe_mutant_file(work_dir: &Path, rel: &str) -> bool {
    if !(rel.starts_with("src/") || rel.starts_with("tests/")) {
        return false;
    }
    if rel.contains("..") {
        return false;
    }
    let full = work_dir.join(rel);
    match fs::symlink_metadata(&full) {
        Ok(meta) => meta.file_type().is_file(),
        Err(_) => false,
    }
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
    let crate_name = &positional[0];
    let filter = positional.get(1).map(String::as_str).unwrap_or("");
    let Some(cfg) = crate_config(crate_name) else {
        eprintln!(
            "mutants: unsupported crate '{crate_name}' (expected one of: factory-boards, factory-board-workflow, factory-turn, factory-slack)"
        );
        return 2;
    };

    let repo_root = resolve_repo_root(repo_arg.as_deref());
    let rust_dir = repo_root.join("rust");
    let crate_dir = rust_dir.join(cfg.name);
    let list_path = crate_dir.join("tests").join("mutants").join("list.txt");
    if !list_path.is_file() {
        eprintln!("mutants: missing mutant list at {}", list_path.display());
        return 2;
    }

    let target_dir = env_path_or(
        "CARGO_TARGET_DIR",
        home_dir().join(".cache").join("scarlett-mutants-target"),
    );

    let root = match make_unique_run_dir(&cfg.scratch_dir) {
        Ok(dir) => dir,
        Err(err) => {
            eprintln!("mutants: failed to create scratch dir: {err}");
            return 2;
        }
    };
    let _guard = TempDirGuard { path: root.clone() };
    let work = root.join(cfg.name);

    if let Ok(entries) = fs::read_dir(&rust_dir) {
        for entry in entries.flatten() {
            let dep_dir = entry.path();
            if dep_dir.join("Cargo.toml").is_file()
                && let Some(dep_name) = dep_dir.file_name()
                && dep_name != cfg.name
            {
                let link_path = root.join(dep_name);
                if let Err(err) = unix_fs::symlink(&dep_dir, &link_path) {
                    eprintln!("mutants: failed to symlink {}: {err}", dep_dir.display());
                    return 2;
                }
            }
        }
    }

    if let Err(err) = copy_dir_excluding_target(&crate_dir, &work, true) {
        eprintln!("mutants: failed to copy crate: {err}");
        return 2;
    }

    let test_log = root.join("test.log");
    match run_tests_with_timeout(&work, &target_dir, &cfg.test_args, &test_log) {
        Ok(0) => {}
        Ok(_) => {
            eprintln!("Baseline failed for {}", cfg.name);
            print_tail_stderr(&test_log, 30);
            return 2;
        }
        Err(err) => {
            eprintln!("Baseline failed for {}: {err}", cfg.name);
            return 2;
        }
    }

    let list_content = match fs::read_to_string(&list_path) {
        Ok(s) => s,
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
        if !is_safe_mutant_file(&work, file_rel) {
            return 2;
        }
        let _ = File::create(&test_log);
        let work_file = work.join(file_rel);
        let orig_file = crate_dir.join(file_rel);
        let mutated = match fs::read_to_string(&work_file) {
            Ok(text) => replace_single_match(&text, from_pat, to_rep),
            Err(err) => Err(err.to_string()),
        };

        match mutated {
            Err(_) => {
                println!("BROKEN   {id}");
                broken += 1;
            }
            Ok(new_text) => {
                if fs::write(&work_file, new_text).is_err() {
                    println!("BROKEN   {id}");
                    broken += 1;
                } else {
                    match run_tests_with_timeout(&work, &target_dir, &cfg.test_args, &test_log) {
                        Ok(0) => {
                            println!("SURVIVED {id}");
                            survived += 1;
                        }
                        Ok(101) if log_has_test_failed(&test_log) => {
                            println!("CAUGHT   {id}");
                            caught += 1;
                        }
                        _ => {
                            println!("BROKEN   {id}");
                            broken += 1;
                            print_tail_stderr(&test_log, 8);
                        }
                    }
                }
            }
        }

        if let Some(ref log_dir) = cfg.boards_log_dir {
            let _ = fs::copy(&test_log, log_dir.join(format!("{id}.log")));
        }
        if let Err(err) = fs::copy(&orig_file, &work_file) {
            eprintln!("mutants: failed to restore {}: {err}", work_file.display());
            return 2;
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
