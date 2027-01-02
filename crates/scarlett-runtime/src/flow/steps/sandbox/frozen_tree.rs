use super::{BTreeMap, File, MAX_PAYLOAD_BYTES, PROCESS_DEADLINE, Path, ROOT, Signals, StepResult, check_head, command, execute};

pub(super) async fn check(workspace: &File, commit: &str, signals: &Signals) -> StepResult<()> {
    check_head(workspace, commit, signals).await?;
    let mut git = command(workspace, Path::new(ROOT), None, &BTreeMap::new())?;
    git.args([
        "/usr/bin/git", "--no-replace-objects", "--git-dir=/workspace/.git",
        "--work-tree=/workspace", "status", "--porcelain=v1", "--untracked-files=all",
        "--ignore-submodules=none", "--no-renames", "-z",
    ]);
    let result = execute(git, signals, MAX_PAYLOAD_BYTES, PROCESS_DEADLINE).await?;
    if !result.status.success() || !result.stdout.is_empty() {
        return Err("dirty_tree");
    }
    Ok(())
}
