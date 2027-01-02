use std::fs;
use std::path::Path;
use std::process::Command as StdCommand;

use super::super::CaptureLimits;
use super::{capture, head};

fn git(root: &Path, args: &[&str]) {
    let status = StdCommand::new("/usr/bin/git")
        .arg("-C")
        .arg(root)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?} failed");
}

fn repository() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    git(root.path(), &["init", "-q"]);
    fs::write(root.path().join("tracked.txt"), "base\n").unwrap();
    git(root.path(), &["add", "."]);
    git(root.path(), &["commit", "-qm", "base"]);
    root
}

fn limits() -> CaptureLimits {
    CaptureLimits {
        patch_bytes: 1024 * 1024,
        file_bytes: 1024 * 1024,
        files: 1000,
    }
}

#[tokio::test]
async fn unborn_head_diffs_against_empty_tree() {
    let root = tempfile::tempdir().unwrap();
    git(root.path(), &["init", "-q"]);
    fs::write(root.path().join("new.txt"), "new\n").unwrap();
    git(root.path(), &["add", "."]);
    assert_eq!(head(root.path()).await.unwrap(), None);
    let result = capture(root.path(), "HEAD", &limits()).await.unwrap();
    assert_eq!(result.head, None);
    let patch = String::from_utf8_lossy(&result.patch);
    assert!(patch.contains("new.txt"), "{patch}");
    assert!(patch.contains("+new"), "{patch}");
    assert!(!result.truncated);
    assert!(!result.patch_cut);
    assert!(!result.content_unavailable);
}

#[tokio::test]
async fn ignored_untracked_files_stay_excluded() {
    let root = repository();
    let base = head(root.path()).await.unwrap().unwrap();
    fs::write(root.path().join(".gitignore"), "secret\n").unwrap();
    fs::write(root.path().join("secret"), "do not capture\n").unwrap();
    fs::write(root.path().join("visible.txt"), "visible\n").unwrap();
    let result = capture(root.path(), &base, &limits()).await.unwrap();
    let patch = String::from_utf8_lossy(&result.patch);
    assert!(patch.contains("visible.txt"), "{patch}");
    assert!(patch.contains("diff --git a/.gitignore b/.gitignore"), "{patch}");
    assert!(!patch.contains("diff --git a/secret b/secret"), "{patch}");
    assert!(!patch.contains("do not capture"), "{patch}");
    assert!(result.ignored_content_present);
    assert!(!result.truncated);
    assert!(!result.content_unavailable);
}

#[tokio::test]
async fn patch_cut_is_reported_separately() {
    let root = repository();
    let base = head(root.path()).await.unwrap().unwrap();
    fs::write(root.path().join("tracked.txt"), "changed\n").unwrap();
    let tight = CaptureLimits {
        patch_bytes: 16,
        ..limits()
    };
    let result = capture(root.path(), &base, &tight).await.unwrap();
    assert!(result.patch_cut);
    assert!(result.truncated);
    assert!(!result.content_unavailable);
    assert!(result.patch.len() <= 16);
    let roomy = capture(root.path(), &base, &limits()).await.unwrap();
    assert!(!roomy.patch_cut);
    assert!(!roomy.truncated);
}

#[tokio::test]
async fn oversized_file_marks_content_unavailable() {
    let root = repository();
    let base = head(root.path()).await.unwrap().unwrap();
    fs::write(root.path().join("big.txt"), vec![b'x'; 64 * 1024]).unwrap();
    let tight = CaptureLimits {
        file_bytes: 1024,
        ..limits()
    };
    let result = capture(root.path(), &base, &tight).await.unwrap();
    assert!(result.content_unavailable);
    assert!(result.truncated);
    assert!(!result.patch_cut);
    let patch = String::from_utf8_lossy(&result.patch);
    assert!(!patch.contains("big.txt"), "{patch}");
}

#[tokio::test]
async fn file_count_limit_marks_content_unavailable() {
    let root = repository();
    let base = head(root.path()).await.unwrap().unwrap();
    for index in 0..4 {
        fs::write(root.path().join(format!("file{index}.txt")), "data\n").unwrap();
    }
    let tight = CaptureLimits {
        files: 1,
        ..limits()
    };
    let result = capture(root.path(), &base, &tight).await.unwrap();
    assert!(result.content_unavailable);
    assert!(result.truncated);
}

#[tokio::test]
async fn tree_diff_attribute_does_not_hide_text_hunks() {
    let root = repository();
    let base = head(root.path()).await.unwrap().unwrap();
    fs::write(root.path().join(".gitattributes"), "* -diff\n").unwrap();
    fs::write(root.path().join("tracked.txt"), "changed\n").unwrap();
    let result = capture(root.path(), &base, &limits()).await.unwrap();
    let patch = String::from_utf8_lossy(&result.patch);
    assert!(patch.contains("+changed"), "{patch}");
    assert!(patch.contains("-base"), "{patch}");
}

#[tokio::test]
async fn deletions_are_captured() {
    let root = repository();
    let base = head(root.path()).await.unwrap().unwrap();
    fs::remove_file(root.path().join("tracked.txt")).unwrap();
    let result = capture(root.path(), &base, &limits()).await.unwrap();
    let patch = String::from_utf8_lossy(&result.patch);
    assert!(patch.contains("tracked.txt"), "{patch}");
    assert!(patch.contains("-base"), "{patch}");
    assert!(!result.truncated);
}

#[tokio::test]
async fn alternates_are_rejected() {
    let root = repository();
    let outside = tempfile::tempdir().unwrap();
    git(outside.path(), &["init", "-q", "--bare"]);
    let alternates = root.path().join(".git/objects/info/alternates");
    fs::create_dir_all(alternates.parent().unwrap()).unwrap();
    fs::write(
        &alternates,
        outside.path().join("objects").to_str().unwrap(),
    )
    .unwrap();
    assert!(head(root.path()).await.is_err());
}

#[tokio::test]
async fn commondir_is_rejected() {
    let root = repository();
    fs::write(root.path().join(".git/commondir"), "../other").unwrap();
    assert!(head(root.path()).await.is_err());
}

#[tokio::test]
async fn nested_repository_is_not_silently_omitted() {
    let root = repository();
    let base = head(root.path()).await.unwrap().unwrap();
    let nested = root.path().join("nested");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q"]);
    fs::write(nested.join("inner.txt"), "inner\n").unwrap();
    let result = capture(root.path(), &base, &limits()).await;
    match result {
        Ok(capture) => {
            let patch = String::from_utf8_lossy(&capture.patch);
            assert!(
                capture.truncated || patch.contains("nested"),
                "nested repo omitted without truncation: {patch}"
            );
        }
        Err(_) => {}
    }
}
