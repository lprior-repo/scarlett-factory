use std::path::Path;

use super::Git;

pub(super) fn create_independent(
    git: &Git<'_>,
    mirror: &Path,
    target: &Path,
) -> Result<(), String> {
    let mirror = mirror.to_str().ok_or("mirror path is not UTF-8")?;
    let target = target.to_str().ok_or("checkout path is not UTF-8")?;
    git.local(&[
        "clone",
        "--no-local",
        "--no-checkout",
        "--no-tags",
        "--",
        mirror,
        target,
    ])?;
    git.local(&["-C", target, "remote", "remove", "origin"])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::run_start::checkout::{Mapping, provision_workspace};

    #[test]
    fn local_mirror_checkouts_keep_writes_private() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let seed = root.path().join("seed");
        let mirror = root.path().join("host-mirror.git");
        let workspaces = root.path().join("private-workspaces");
        fs::create_dir(&workspaces)?;
        let seed_text = seed.to_str().ok_or("seed path is not UTF-8")?;
        let git = Git::new(root.path(), root.path())?;
        git.local(&["init", "-q", seed_text])?;
        git.local(&["-C", seed_text, "config", "user.name", "Fixture"])?;
        git.local(&[
            "-C",
            seed_text,
            "config",
            "user.email",
            "fixture@example.invalid",
        ])?;
        fs::write(seed.join("source.txt"), "pinned\n")?;
        git.local(&["-C", seed_text, "add", "source.txt"])?;
        git.local(&["-C", seed_text, "commit", "-qm", "fixture"])?;
        let revision = git.local(&["-C", seed_text, "rev-parse", "HEAD"])?;
        let mirror_text = mirror.to_str().ok_or("mirror path is not UTF-8")?;
        git.local(&["clone", "-q", "--bare", seed_text, mirror_text])?;
        git.local(&["--git-dir", mirror_text, "repack", "-adq"])?;
        let mapping = Mapping {
            org_id: "org".into(),
            factory_project_id: "project".into(),
            project_repository_id: Some("repository".into()),
            mirror_path: Some(mirror.clone()),
            remote_url: Some("https://github.com/org/repository.git".into()),
            publish_branch: Some("feature/worker".into()),
            token_env: None,
            revision: revision.clone(),
            toolchain: None,
            unattended: false,
            base_branch: None,
        };

        let first = provision_workspace(mapping.clone(), workspaces.clone(), None, None)?;
        let second = provision_workspace(mapping, workspaces.clone(), None, None)?;
        assert_eq!(
            first.remote_url(),
            Some("https://github.com/org/repository.git")
        );
        let first_git = Git::new(root.path(), &first.roots.worktree)?;
        let second_git = Git::new(root.path(), &second.roots.worktree)?;
        assert!(first_git.local(&["remote"])?.is_empty());
        assert_ne!(first.mapping.remote_url.as_deref(), Some(mirror_text));
        assert!(second_git.local(&["remote"])?.is_empty());
        assert!(
            !first
                .roots
                .worktree
                .join(".git/objects/info/alternates")
                .exists()
        );
        assert!(
            !second
                .roots
                .worktree
                .join(".git/objects/info/alternates")
                .exists()
        );
        assert_ne!(first.roots.worktree, second.roots.worktree);

        first_git.local(&["update-ref", "refs/heads/private-worker", &revision])?;
        fs::write(first.roots.worktree.join("source.txt"), "private change\n")?;
        first_git.local(&["add", "source.txt"])?;
        let private_tree = first_git.local(&["write-tree"])?;
        assert_eq!(first_git.local(&["cat-file", "-t", &private_tree])?, "tree");
        assert!(
            git.local(&["--git-dir", mirror_text, "cat-file", "-e", &private_tree])
                .is_err()
        );
        assert!(
            second_git
                .local(&["show-ref", "--verify", "refs/heads/private-worker"])
                .is_err()
        );
        assert_eq!(
            fs::read_to_string(second.roots.worktree.join("source.txt"))?,
            "pinned\n"
        );
        assert!(
            git.local(&[
                "--git-dir",
                mirror_text,
                "show-ref",
                "--verify",
                "refs/heads/private-worker"
            ])
            .is_err()
        );
        let changed_blob = first_git.local(&["hash-object", "-w", "source.txt"])?;
        assert!(
            git.local(&["--git-dir", mirror_text, "cat-file", "-e", &changed_blob])
                .is_err()
        );
        let private_tree = first_git.local(&["write-tree"])?;
        assert!(first_git.local(&["cat-file", "-e", &private_tree]).is_ok());
        assert!(
            second_git
                .local(&["cat-file", "-e", &private_tree])
                .is_err()
        );
        assert_eq!(
            git.local(&["--git-dir", mirror_text, "rev-parse", "HEAD"])?,
            revision
        );
        fs::remove_dir_all(&mirror)?;
        assert_eq!(first_git.local(&["cat-file", "-t", &revision])?, "commit");
        assert_eq!(second_git.local(&["cat-file", "-t", &revision])?, "commit");
        assert_eq!(first_git.local(&["rev-parse", "HEAD"])?, revision);
        assert_eq!(second_git.local(&["rev-parse", "HEAD"])?, revision);
        assert_eq!(first_git.local(&["cat-file", "-t", &revision])?, "commit");
        assert_eq!(second_git.local(&["cat-file", "-t", &revision])?, "commit");
        assert_eq!(
            fs::read_to_string(first.roots.worktree.join("source.txt"))?,
            "private change\n"
        );
        drop(first);
        drop(second);
        assert_eq!(fs::read_dir(&workspaces)?.count(), 0);
        Ok(())
    }

    #[test]
    fn private_overlay_survives_source_mirror_removal() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let seed = root.path().join("seed");
        let mirror = root.path().join("host-mirror.git");
        let target = root.path().join("private-overlay");
        let seed_text = seed.to_str().ok_or("seed path is not UTF-8")?;
        let git = Git::new(root.path(), root.path())?;
        git.local(&["init", "-q", seed_text])?;
        git.local(&["-C", seed_text, "config", "user.name", "Fixture"])?;
        git.local(&[
            "-C",
            seed_text,
            "config",
            "user.email",
            "fixture@example.invalid",
        ])?;
        fs::write(seed.join("source.txt"), "pinned after mirror removal\n")?;
        git.local(&["-C", seed_text, "add", "source.txt"])?;
        git.local(&["-C", seed_text, "commit", "-qm", "fixture"])?;
        let revision = git.local(&["-C", seed_text, "rev-parse", "HEAD"])?;
        let mirror_text = mirror.to_str().ok_or("mirror path is not UTF-8")?;
        git.local(&["clone", "-q", "--bare", seed_text, mirror_text])?;
        git.local(&["--git-dir", mirror_text, "repack", "-adq"])?;
        create_independent(&git, &mirror, &target)?;
        fs::remove_dir_all(&mirror)?;

        let overlay = Git::new(root.path(), &target)?;
        assert_eq!(overlay.local(&["cat-file", "-t", &revision])?, "commit");
        overlay.local(&["checkout", "--quiet", "--detach", &revision])?;
        assert_eq!(
            fs::read_to_string(target.join("source.txt"))?,
            "pinned after mirror removal\n"
        );
        assert!(overlay.local(&["remote"])?.is_empty());
        assert!(!target.join(".git/objects/info/alternates").exists());
        Ok(())
    }
}
