use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::Path;

use sha2::{Digest, Sha256};

pub(super) const REFERENCE_REVISION: &str = "5c6b1af9b96fabd2db832d86e4e85de58eb8f84f";
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const WORKFLOW_DIR: &str = ".run_api/workflows/verified-slice";
const WORKFLOW_FILES: [(&str, &str); 2] = [
    (
        "workflow.toml",
        "7203339e965de7dd2adbff798794f8cef48c637e11793376cd10268c7b7fd539",
    ),
    (
        "workflow.run_api",
        "0548e56969ded36dc169515a14e2a731a74b761a61abb660b21d09b716cb03bc",
    ),
];
const PROMPT_FILES: [(&str, &str); 8] = [
    (
        "fix-spec.md",
        "3410800db257eba8a9ee80462a92ce865d30152af134cfe5720ccb8445c6eeb2",
    ),
    (
        "fix.md",
        "255027fea4222044ffedd5ba5a4768428ea13f119108df1cf47e3600f382c00f",
    ),
    (
        "implement.md",
        "197345e62bf21d0d056d4a0c16124d626a7a986edf0d55c65d90c3f4d0577f66",
    ),
    (
        "judge.md",
        "8c55d5c1cb7756fe40471eb03794bda2d1f53611f58d092c42c29ad704d82f72",
    ),
    (
        "red-team.md",
        "7a10442bfbc0bc809bcde6f4ec34124e43c96df4806bc50984d0e54a7c241b047",
    ),
    (
        "review-spec.md",
        "e5c6d4c49f4348c479c60187de88b59705c62eccb5a9fa891e1a825d4f5828f1",
    ),
    (
        "rules.md",
        "b26591182d7654485d4a04bf956718aaf5f8fdd83c1cb7c890c5d6824b230fc0",
    ),
    (
        "spec.md",
        "1cdcce969329d151393a0991555e03093cd0780f669cf5cf89cc036819162c38",
    ),
];

pub(super) fn verify(root: &Path) -> Result<(), String> {
    let workflow_dir = root.join(WORKFLOW_DIR);
    let prompts_dir = workflow_dir.join("prompts");
    verify_components(root, Path::new(WORKFLOW_DIR))?;
    verify_components(root, Path::new(".run_api/workflows/verified-slice/prompts"))?;
    let metadata = symlink_metadata(&prompts_dir)?;
    if !metadata.is_dir() {
        return Err(path_error(&prompts_dir, "is not a directory"));
    }

    for (name, digest) in WORKFLOW_FILES {
        let path = workflow_dir.join(name);
        verify_components(root, Path::new(WORKFLOW_DIR).join(name).as_path())?;
        verify_file(&path, digest)?;
    }
    for (name, digest) in PROMPT_FILES {
        let path = prompts_dir.join(name);
        verify_components(
            root,
            Path::new(".run_api/workflows/verified-slice/prompts")
                .join(name)
                .as_path(),
        )?;
        verify_file(&path, digest)?;
    }
    Ok(())
}

fn verify_components(root: &Path, relative: &Path) -> Result<(), String> {
    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component.as_os_str());
        let metadata = symlink_metadata(&current)?;
        if metadata.file_type().is_symlink() {
            return Err(path_error(&current, "symlink is not allowed"));
        }
    }
    Ok(())
}

fn verify_file(path: &Path, expected: &str) -> Result<(), String> {
    let metadata = symlink_metadata(path)?;
    if !metadata.is_file() {
        return Err(path_error(path, "is not a regular file"));
    }
    let actual = digest_file(path, &metadata)?;
    if actual != expected {
        return Err(path_error(path, "SHA-256 digest mismatch"));
    }
    Ok(())
}

fn symlink_metadata(path: &Path) -> Result<Metadata, String> {
    fs::symlink_metadata(path).map_err(|error| path_error(path, &error.to_string()))
}

fn digest_file(path: &Path, metadata: &Metadata) -> Result<String, String> {
    if metadata.len() > MAX_FILE_BYTES {
        return Err(path_error(path, "exceeds the byte limit"));
    }
    let mut file = File::open(path).map_err(|error| path_error(path, &error.to_string()))?;
    let mut hasher = Sha256::new();
    let mut limited = (&mut file).take(MAX_FILE_BYTES.saturating_add(1));
    let count = io::copy(&mut limited, &mut hasher)
        .map_err(|error| path_error(path, &error.to_string()))?;
    if count > MAX_FILE_BYTES {
        return Err(path_error(path, "exceeds the byte limit"));
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn path_error(path: &Path, detail: &str) -> String {
    format!("{}: {detail}", path.display())
}

#[cfg(test)]
mod tests {
    use super::{MAX_FILE_BYTES, digest_file, verify};
    use std::fs::{self, File};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_ROOT: AtomicUsize = AtomicUsize::new(0);

    fn test_root(name: &str) -> PathBuf {
        let id = TEST_ROOT.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "scarlett-bundle-{name}-{}-{id}",
            std::process::id()
        ))
    }

    #[test]
    fn missing_workflow_reports_failing_path() {
        let root = test_root("missing");
        fs::create_dir_all(root.join(".run_api/workflows/verified-slice/prompts"))
            .expect("create test tree");
        let error = verify(&root).expect_err("bundle must be incomplete");
        assert!(error.contains("workflow.toml"));
        fs::remove_dir_all(root).expect("remove test tree");
    }

    #[test]
    fn changed_workflow_reports_digest_path() {
        let root = test_root("changed");
        let workflow_dir = root.join(".run_api/workflows/verified-slice");
        fs::create_dir_all(workflow_dir.join("prompts")).expect("create test tree");
        fs::write(workflow_dir.join("workflow.toml"), b"changed").expect("write test input");
        let error = verify(&root).expect_err("changed bundle must fail");
        assert!(error.contains("workflow.toml"));
        assert!(error.contains("digest mismatch"));
        fs::remove_dir_all(root).expect("remove test tree");
    }

    #[test]
    fn symlinked_prompt_parent_reports_directory_path() {
        let root = test_root("prompt-parent");
        fs::create_dir_all(root.join(".run_api/workflows")).expect("create test tree");
        let target = test_root("prompt-target");
        fs::create_dir_all(&target).expect("create symlink target");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, root.join(".run_api/workflows/verified-slice"))
            .expect("create symlink parent");
        #[cfg(not(unix))]
        panic!("symlink test requires unix");
        let error = verify(&root).expect_err("symlinked parent must fail");
        assert!(error.contains(".run_api/workflows/verified-slice"));
        assert!(error.contains("symlink is not allowed"));
        fs::remove_dir_all(root).expect("remove test tree");
        fs::remove_dir_all(target).expect("remove symlink target");
    }

    #[test]
    fn oversized_sparse_file_is_rejected_before_digesting() {
        let root = test_root("oversized");
        fs::create_dir_all(&root).expect("create test tree");
        let path = root.join("sparse");
        let file = File::create(&path).expect("create sparse file");
        file.set_len(MAX_FILE_BYTES + 1).expect("size sparse file");
        let metadata = fs::symlink_metadata(&path).expect("stat sparse file");
        let error = digest_file(&path, &metadata).expect_err("oversized file must fail");
        assert!(error.contains("sparse"));
        assert!(error.contains("exceeds the byte limit"));
        fs::remove_dir_all(root).expect("remove test tree");
    }
}
