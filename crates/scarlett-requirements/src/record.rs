use crate::error::{RequirementError, Result};
use crate::{git, ledger, results};
use std::path::Path;
use std::process::{Command, Stdio};

const NEXTEST_SUCCESS: i32 = 0;
const NEXTEST_TESTS_FAILED: i32 = 100;

fn clean_head(repo: &Path) -> Result<String> {
    if git::is_clean(repo)? {
        return git::head(repo);
    }
    Err(RequirementError::Command(
        "the worktree has uncommitted files, so a run would not describe a commit".to_string(),
    ))
}

pub fn record(repo: &Path, out: &Path, command: &[String]) -> Result<()> {
    let (program, args) = command
        .split_first()
        .ok_or_else(|| RequirementError::Command("nothing to run after --".to_string()))?;
    let commit = clean_head(repo)?;
    let output = Command::new(program)
        .args(args)
        .current_dir(repo)
        .env("NEXTEST_EXPERIMENTAL_LIBTEST_JSON", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| RequirementError::Command(format!("{program}: {error}")))?;
    if !matches!(
        output.status.code(),
        Some(NEXTEST_SUCCESS | NEXTEST_TESTS_FAILED)
    ) {
        return Err(RequirementError::Command(format!(
            "{program} ended with {}, so the run is incomplete",
            output.status
        )));
    }
    let events = results::events_from_nextest(&String::from_utf8_lossy(&output.stdout))
        .map_err(RequirementError::Command)?;
    if clean_head(repo)? != commit {
        return Err(RequirementError::Command(
            "HEAD moved during the run".to_string(),
        ));
    }
    ledger::write_file(out, &results::render(&commit, &events))?;
    println!("recorded {} finished tests at {commit}", events.len());
    Ok(())
}
