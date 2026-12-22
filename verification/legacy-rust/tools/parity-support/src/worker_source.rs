use std::env;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::util::{Result, SupportError};

pub fn stage_worker_source(
    root: &Path,
    lab: &Path,
    file: &str,
    optional: bool,
    oracle_rev: Option<&str>,
) -> Result<()> {
    let env_rev = env::var("PARITY_ORACLE_REV").ok();
    let rev = oracle_rev
        .or(env_rev.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or("049d691^");
    let src_path = root.join(file);
    let dst_path = lab.join("source").join(file);
    if src_path.is_file() {
        if let Some(parent) = dst_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&src_path, &dst_path)?;
        return Ok(());
    }

    let spec = format!("{rev}:{file}");
    let exists = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["cat-file", "-e", &spec])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if exists {
        if let Some(parent) = dst_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["show", &spec])
            .output()?;
        if !out.status.success() {
            return Err(SupportError::new(
                out.status.code().unwrap_or(1),
                format!("git show {spec} failed"),
            ));
        }
        fs::write(&dst_path, &out.stdout)?;
        return Ok(());
    }

    if !optional {
        return Err(SupportError::new(
            2,
            format!("Missing worker reference {file} in the checkout and at {rev}"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::TempDirGuard;

    #[test]
    fn stages_existing_file_and_handles_optional_missing() {
        let root = TempDirGuard::new("ws-root").unwrap();
        let lab = TempDirGuard::new("ws-lab").unwrap();
        fs::create_dir_all(root.path().join("scripts")).unwrap();
        fs::write(root.path().join("scripts/velvet-merge.ts"), "merge-code").unwrap();

        stage_worker_source(
            root.path(),
            lab.path(),
            "scripts/velvet-merge.ts",
            false,
            None,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(lab.path().join("source/scripts/velvet-merge.ts")).unwrap(),
            "merge-code"
        );

        stage_worker_source(root.path(), lab.path(), "scripts/missing.ts", true, None).unwrap();
        let err = stage_worker_source(root.path(), lab.path(), "scripts/missing.ts", false, None)
            .unwrap_err();
        assert_eq!(err.code, 2);
    }
}
