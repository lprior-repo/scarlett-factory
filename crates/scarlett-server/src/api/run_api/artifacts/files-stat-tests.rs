use std::path::Path;
use std::process::Command;

use super::super::git::LocalCheckout;
use super::{Commit, Origin, Scope, committed, live};

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("/usr/bin/git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(args)
        .output()
        .expect("git fixture");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("git output")
        .trim()
        .to_owned()
}

#[tokio::test]
async fn changed_file_totals_include_binary_files() {
    let directory = tempfile::tempdir().expect("workspace");
    let root = directory.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.name", "Fixture"]);
    git(root, &["config", "user.email", "fixture@example.invalid"]);
    std::fs::write(root.join("one.txt"), "old\nkeep\n").expect("file");
    std::fs::write(root.join("two.txt"), "before\n").expect("file");
    std::fs::write(root.join("image.bin"), [0, 1]).expect("binary");
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "base"]);
    let base = git(root, &["rev-parse", "HEAD"]);
    std::fs::write(root.join("one.txt"), "new\nkeep\nextra\n").expect("file");
    std::fs::write(root.join("two.txt"), "after\nextra\n").expect("file");
    std::fs::write(root.join("image.bin"), [0, 2, 3]).expect("binary");
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "changes"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    let checkout = LocalCheckout::open(root, &[]).await.expect("checkout");
    let listing = match committed(&checkout, &base, &head).await {
        Ok(listing) => listing,
        Err(_) => panic!("diff listing failed"),
    };
    let origin = Origin::live(
        Scope::Committed,
        Commit {
            sha: head,
            committed_at: None,
        },
    );
    let result = live(&checkout, listing, origin)
        .await
        .expect("file listing");
    let body = serde_json::to_value(result).expect("JSON response");
    assert_eq!(body["meta"]["total_changed"], 3);
    assert_eq!(body["meta"]["stats"]["additions"], 4);
    assert_eq!(body["meta"]["stats"]["deletions"], 2);
    let binary = body["data"]
        .as_array()
        .expect("files")
        .iter()
        .find(|file| file["new_file"]["name"] == "image.bin")
        .expect("binary file");
    assert_eq!(binary["binary"], true);
}
