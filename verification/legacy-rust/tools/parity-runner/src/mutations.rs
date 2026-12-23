use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::util::{
    Result, RunnerError, canonical_existing, copy_dir_recursive, env_non_empty, home_dir,
    kill_process_group, tail_file, unique_temp_dir,
};
use std::os::unix::process::CommandExt;

pub fn run(args: &[String]) -> Result<()> {
    let mut crate_dir: Option<PathBuf> = None;
    let mut list_file: Option<PathBuf> = None;
    let mut filter = String::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--crate-dir" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| RunnerError::usage("--crate-dir requires a path"))?;
                crate_dir = Some(PathBuf::from(val));
            }
            "--list" => {
                i += 1;
                let val = args
                    .get(i)
                    .ok_or_else(|| RunnerError::usage("--list requires a path"))?;
                list_file = Some(PathBuf::from(val));
            }
            other if other.starts_with('-') => {
                return Err(RunnerError::usage(format!("Unknown flag: {other}")));
            }
            other => {
                if !filter.is_empty() {
                    return Err(RunnerError::usage(
                        "usage: parity-runner mutations [--crate-dir DIR] [--list FILE] [FILTER]",
                    ));
                }
                filter = other.to_string();
            }
        }
        i += 1;
    }

    let crate_path = match crate_dir {
        Some(p) => canonical_existing(&p)?,
        None => canonical_existing(&std::env::current_dir()?)?,
    };
    let crate_name = crate_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| RunnerError::usage("Could not determine crate directory name."))?
        .to_string();
    let workspace_root = if matches!(crate_name.as_str(), "scarlett-runtime" | "scarlett-core") {
        crate_path
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| RunnerError::usage("workspace package must be under crates/"))?
            .to_path_buf()
    } else {
        return Err(RunnerError::usage("Only scarlett-runtime and scarlett-core workspace packages support mutation lists."));
    };

    let list_path = match list_file {
        Some(p) => canonical_existing(&p)?,
        None if crate_name == "scarlett-runtime" => {
            let module = env_non_empty("MUTATION_MODULE")
                .ok_or_else(|| RunnerError::usage("MUTATION_MODULE is required when mutating a grouped runtime package"))?;
            canonical_existing(&crate_path.join(format!("tests/{module}/mutants/list.txt")))?
        }
        None if crate_name == "scarlett-core" => {
            canonical_existing(&crate_path.join("tests/board_workflow/mutants/list.txt"))?
        }
        None => canonical_existing(&crate_path.join("tests/mutants/list.txt"))?,
    };

    let home = home_dir()?;
    let (scratch_dir, test_args): (PathBuf, Vec<String>) = match crate_name.as_str() {
        "scarlett-runtime" => {
            let module = mutation_module(&list_path).ok_or_else(|| {
                RunnerError::usage("runtime mutation list must be under tests/<module>/mutants/list.txt")
            })?;
            let (env_name, default_dir) = match module {
                "boards" => ("BOARDS_MUTANTS_DIR", ".cache/boards-mutants"),
                "turn" => ("AH_MUTANTS_DIR", ".cache/ah-mutants"),
                "slack" => ("SLACK_MUTANTS_DIR", ".cache/factory-slack-mutants"),
                _ => return Err(RunnerError::usage(format!("Unsupported runtime mutation module '{module}'"))),
            };
            let scratch_dir = env_non_empty(env_name)
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(default_dir));
            (scratch_dir, runtime_test_args(module))
        }
        "scarlett-core" => {
            let module = mutation_module(&list_path).ok_or_else(|| {
                RunnerError::usage("core mutation list must be under tests/<module>/mutants/list.txt")
            })?;
            if module != "board_workflow" {
                return Err(RunnerError::usage(format!("Unsupported core mutation module '{module}'")));
            }
            let scratch_dir = env_non_empty("FBW_MUTANTS_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".cache/fbw-mutants"));
            (
                scratch_dir,
                vec![
                    "--package".to_string(),
                    "scarlett-core".to_string(),
                    "--test".to_string(),
                    "board_workflow".to_string(),
                ],
            )
        }
        _ => {
            return Err(RunnerError::usage(format!(
                "Unsupported mutation crate '{crate_name}'. Expected scarlett-runtime or scarlett-core."
            )));
        }
    };

    let cargo_target_dir = env_non_empty("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".cache/scarlett-mutants-target"));

    fs::create_dir_all(&scratch_dir)?;
    let root = unique_temp_dir(&scratch_dir, "run")?;
    let outcome = run_mutations_in_workspace(
        &crate_path,
        &workspace_root,
        &crate_name,
        &list_path,
        &filter,
        &test_args,
        &cargo_target_dir,
        &root,
    );
    let _ = fs::remove_dir_all(&root);
    outcome
}

fn run_mutations_in_workspace(
    crate_path: &Path,
    workspace_root: &Path,
    crate_name: &str,
    list_path: &Path,
    filter: &str,
    test_args: &[String],
    cargo_target_dir: &Path,
    root: &Path,
) -> Result<()> {
    let work = root.join("crates").join(crate_name);
    let crates_root = root.join("crates");
    fs::create_dir_all(&crates_root)?;
    let source_crates = crate_path.parent().ok_or_else(|| {
        RunnerError::usage("workspace package must have a crates/ parent")
    })?;
    for entry in fs::read_dir(source_crates)? {
        let entry = entry?;
        let dep_dir = entry.path();
        let dep_name = entry.file_name();
        if dep_dir.is_dir()
            && dep_name.to_string_lossy() != crate_name
            && dep_dir.join("Cargo.toml").is_file()
        {
            std::os::unix::fs::symlink(&dep_dir, crates_root.join(dep_name))?;
        }
    }
    fs::copy(workspace_root.join("Cargo.toml"), root.join("Cargo.toml"))?;
    fs::copy(workspace_root.join("Cargo.lock"), root.join("Cargo.lock"))?;
    std::os::unix::fs::symlink(workspace_root.join("rust"), root.join("rust"))?;

    copy_dir_recursive(crate_path, &work, &["target"])?;

    let test_log = root.join("test.log");
    let baseline_rc = run_cargo_test_with_timeout(&work, test_args, cargo_target_dir, &test_log)?;
    if baseline_rc != 0 {
        eprintln!("Baseline failed for {crate_name}");
        eprintln!("{}", tail_file(&test_log, 30));
        return Err(RunnerError::usage(format!(
            "Mutation baseline failed for {crate_name}"
        )));
    }

    let list_text = fs::read_to_string(list_path)?;
    let module = mutation_module(list_path);
    let mut caught = 0usize;
    let mut survived = 0usize;
    let mut broken = 0usize;

    for raw_line in list_text.lines() {
        if raw_line.is_empty() || raw_line.starts_with('#') {
            continue;
        }
        let Some((id, file_rel, from_pat, to_repl)) = parse_mutation_line(raw_line) else {
            return Err(RunnerError::usage(format!(
                "Malformed mutation line: {raw_line}"
            )));
        };
        if !filter.is_empty() && !id.contains(filter) {
            continue;
        }
        if !(file_rel.starts_with("src/") || file_rel.starts_with("tests/"))
            || file_rel.contains("..")
        {
            return Err(RunnerError::usage(format!(
                "Unsafe mutation target path: {file_rel}"
            )));
        }
        let target_rel = relocated_source_path(crate_name, module, &file_rel)?;
        let source_target_rel = relocated_source_path(crate_name, module, &file_rel)?;
        let target_file = work.join(&target_rel);
        let meta = fs::symlink_metadata(&target_file).map_err(|_| {
            RunnerError::usage(format!(
                "Missing mutation target: {}",
                target_file.display()
            ))
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(RunnerError::usage(format!(
                "Mutation target is not a regular file: {}",
                target_file.display()
            )));
        }

        fs::write(&test_log, "")?;
        let original_src = fs::read_to_string(&target_file)?;
        match apply_single_mutation(&original_src, &from_pat, &to_repl) {
            None => {
                println!("BROKEN   {id}");
                broken += 1;
            }
            Some(mutated) => {
                fs::write(&target_file, mutated)?;
                let rc =
                    run_cargo_test_with_timeout(&work, test_args, cargo_target_dir, &test_log)?;
                if rc == 0 {
                    println!("SURVIVED {id}");
                    survived += 1;
                } else if rc == 101 && log_has_test_failure(&test_log) {
                    println!("CAUGHT   {id}");
                    caught += 1;
                } else {
                    println!("BROKEN   {id}");
                    broken += 1;
                    eprintln!("{}", tail_file(&test_log, 8));
                }
                fs::write(&target_file, original_src)?;
            }
        }

        if crate_name == "scarlett-runtime"
            && module == Some("boards")
            && let Some(log_dir) = env_non_empty("BOARDS_MUTANTS_LOG_DIR")
        {
            let dst = PathBuf::from(log_dir).join(format!("{id}.log"));
            let _ = fs::copy(&test_log, dst);
        }
        fs::copy(crate_path.join(&source_target_rel), &target_file)?;
    }

    let total = caught + survived + broken;
    println!("mutants: {total}  caught: {caught}  survived: {survived}  broken: {broken}");
    if caught > 0 && survived == 0 && broken == 0 {
        Ok(())
    } else {
        Err(RunnerError::fail(format!(
            "Mutation check failed (caught={caught}, survived={survived}, broken={broken})"
        )))
    }
}

fn mutation_module(list_path: &Path) -> Option<&str> {
    list_path
        .parent()?
        .parent()?
        .file_name()?
        .to_str()
}

fn runtime_test_args(module: &str) -> Vec<String> {
    if !matches!(module, "boards" | "slack" | "turn") {
        return Vec::new();
    }
    vec![
        "--package".to_string(),
        "scarlett-runtime".to_string(),
        "--test".to_string(),
        module.to_string(),
    ]
}

fn relocated_source_path(crate_name: &str, module: Option<&str>, file_rel: &str) -> Result<PathBuf> {
    let path = Path::new(file_rel);
    let module = module.ok_or_else(|| RunnerError::usage("mutation list must be under tests/<module>/mutants/list.txt"))?;
    if matches!(crate_name, "scarlett-runtime" | "scarlett-core") {
        if crate_name == "scarlett-core" && module == "board_workflow" {
            if let Ok(relative) = path.strip_prefix("src/start_coordinator") {
                return Ok(Path::new("src/board_workflow/start_coordinator").join(relative));
            }
            if let Ok(relative) = path.strip_prefix("src") {
                return Ok(Path::new("src/board_workflow").join(relative));
            }
        }
        if let Ok(relative) = path.strip_prefix("src") {
            return Ok(Path::new("src").join(module).join(relative));
        }
        if let Ok(relative) = path.strip_prefix("tests") {
            return Ok(Path::new("tests").join(module).join(relative));
        }
    }
    Ok(path.to_path_buf())
}

pub fn parse_mutation_line(line: &str) -> Option<(String, String, String, String)> {
    let (id, rest) = line.split_once(" @@@ ")?;
    let (file, rest) = rest.split_once(" @@@ ")?;
    let (from, to_raw) = if let Some((f, t)) = rest.split_once(" @@@ ") {
        (f, t)
    } else {
        let f = rest.strip_suffix(" @@@")?;
        (f, "")
    };
    let to = to_raw.replace("\\n", "\n");
    Some((id.to_string(), file.to_string(), from.to_string(), to))
}

pub fn apply_single_mutation(source: &str, from: &str, to: &str) -> Option<String> {
    if from.is_empty() {
        return None;
    }
    let matches: Vec<(usize, &str)> = source.match_indices(from).collect();
    if matches.len() != 1 {
        return None;
    }
    let idx = matches[0].0;
    let mut out = String::with_capacity(source.len() - from.len() + to.len());
    out.push_str(&source[..idx]);
    out.push_str(to);
    out.push_str(&source[idx + from.len()..]);
    Some(out)
}

fn log_has_test_failure(log_path: &Path) -> bool {
    fs::read_to_string(log_path)
        .map(|s| s.lines().any(|l| l.starts_with("test result: FAILED")))
        .unwrap_or(false)
}

fn run_cargo_test_with_timeout(
    work: &Path,
    test_args: &[String],
    cargo_target_dir: &Path,
    log_path: &Path,
) -> Result<i32> {
    let log_file = File::create(log_path)?;
    let err_file = log_file.try_clone()?;
    let mut cmd = Command::new("cargo");
    cmd.env("CARGO_TARGET_DIR", cargo_target_dir)
        .args([
            "test",
            "--locked",
            "--offline",
            "-q",
            "--manifest-path",
            &work.join("Cargo.toml").to_string_lossy(),
        ])
        .args(test_args)
        .process_group(0)
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(err_file));

    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(900);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.code().unwrap_or(1));
        }
        if Instant::now() >= deadline {
            let pid = child.id();
            kill_process_group(pid, "-TERM");
            thread::sleep(Duration::from_secs(2));
            kill_process_group(pid, "-KILL");
            let _ = child.wait();
            return Ok(124);
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutation_parser_and_single_match() {
        let line = "m01 @@@ src/lib.rs @@@ x > 0 @@@ x >= 0";
        let parsed = parse_mutation_line(line);
        assert!(parsed.is_some());
        if let Some((id, file, from, to)) = parsed {
            assert_eq!(id, "m01");
            assert_eq!(file, "src/lib.rs");
            assert_eq!(
                apply_single_mutation("if x > 0 { 1 }", &from, &to),
                Some("if x >= 0 { 1 }".to_string())
            );
            assert_eq!(apply_single_mutation("x > 0 && x > 0", &from, &to), None);
        }
        let del_line = "m02 @@@ src/lib.rs @@@ drop_me(); @@@";
        assert_eq!(
            parse_mutation_line(del_line),
            Some((
                "m02".to_string(),
                "src/lib.rs".to_string(),
                "drop_me();".to_string(),
                String::new()
            ))
        );
        let nl_line = r"m03 @@@ src/lib.rs @@@ a @@@ b
c";
        assert_eq!(
            parse_mutation_line(nl_line),
            Some((
                "m03".to_string(),
                "src/lib.rs".to_string(),
                "a".to_string(),
                "b
c"
                .to_string()
            ))
        );
    }
}
