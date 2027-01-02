use super::loopback_tests::LoopbackHttp;
use super::*;
use sqlx::postgres::PgPoolOptions;
use std::error::Error;

struct Fixture {
    temp: TempDir,
    _server: LoopbackHttp,
    mapping: Mapping,
    first: String,
    second: String,
}

impl Fixture {
    fn new() -> Result<Self, Box<dyn Error>> {
        let temp = tempfile::tempdir()?;
        fs::create_dir(temp.path().join("private-temp"))?;
        let seed = temp.path().join("seed");
        let mirror = temp.path().join("trusted.git");
        let git = Git::new(temp.path(), temp.path())?;
        let path = seed.to_str().ok_or("utf8 path")?;
        git.local(&["init", "-q", "-b", "main", path])?;
        git.local(&["-C", path, "config", "user.name", "Fixture"])?;
        git.local(&[
            "-C",
            path,
            "config",
            "user.email",
            "fixture@example.invalid",
        ])?;
        let commit = |content: &str| -> Result<String, Box<dyn Error>> {
            fs::write(seed.join("value.txt"), content)?;
            git.local(&["-C", path, "add", "value.txt"])?;
            git.local(&["-C", path, "commit", "-qm", "change"])?;
            Ok(git.local(&["-C", path, "rev-parse", "HEAD"])?)
        };
        let first = commit("before\n")?;
        let second = commit("after\n")?;
        git.local(&[
            "clone",
            "-q",
            "--bare",
            "--no-local",
            path,
            mirror.to_str().ok_or("utf8 path")?,
        ])?;
        super::loopback_tests::refresh_dumb_info(&mirror)?;
        let server = super::loopback_tests::serve_dumb_http(temp.path())?;
        let mapping = Mapping {
            org_id: "org".into(),
            factory_project_id: "project".into(),
            project_repository_id: Some("link".into()),
            mirror_path: Some(mirror),
            remote_url: Some(server.url().to_owned()),
            token_env: None,
            publish_branch: Some("scarlett/card-{start}".into()),
            revision: "refs/heads/main".into(),
            toolchain: None,
            unattended: false,
            base_branch: None,
        };
        Ok(Self {
            temp,
            _server: server,
            mapping,
            first,
            second,
        })
    }

    fn scratch(&self) -> PathBuf {
        self.temp.path().join("private-temp")
    }

    fn checkout(
        &self,
        parent: &str,
        lease: Option<PublicationLease>,
    ) -> Result<Checkout, Box<dyn Error>> {
        let mut mapping = self.mapping.clone();
        resolve_base(&mut mapping, &self.scratch(), Some(parent.to_owned()))?;
        Ok(provision_workspace(mapping, self.scratch(), None, lease)?)
    }
}

fn refs(head: &str, extra: &str) -> String {
    format!("ref: refs/heads/main\tHEAD\n{head}\tHEAD\n{extra}")
}

#[test]
fn only_a_trusted_branch_with_mirror_and_remote_can_be_followed() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    assert_eq!(followed_branch(&fixture.mapping)?, Some("refs/heads/main"));
    for revision in [
        "refs/heads/",
        "refs/heads/scarlett/card-a",
        "refs/heads/main:refs/heads/other",
        "refs/heads/a b",
    ] {
        let mapping = Mapping {
            revision: revision.into(),
            ..fixture.mapping.clone()
        };
        assert!(followed_branch(&mapping).is_err(), "{revision}");
    }
    for mapping in [
        Mapping {
            mirror_path: None,
            ..fixture.mapping.clone()
        },
        Mapping {
            remote_url: None,
            ..fixture.mapping.clone()
        },
    ] {
        assert!(followed_branch(&mapping).is_err());
    }
    let pinned = Mapping {
        revision: fixture.first.clone(),
        ..fixture.mapping.clone()
    };
    assert_eq!(followed_branch(&pinned)?, None);
    Ok(())
}

#[tokio::test]
async fn each_start_publishes_to_its_own_branch() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let lease = |task: &str| -> Result<PublicationLease, Box<dyn Error>> {
        Ok(PublicationLease {
            task_id: task.into(),
            generation: 1,
            worker_id: "worker".into(),
            worker_principal: "worker".into(),
            pool: PgPoolOptions::new().connect_lazy("postgres://127.0.0.1:1/none")?,
        })
    };
    for task in ["start-a", "start-b"] {
        let checkout = fixture.checkout(&fixture.second, Some(lease(task)?))?;
        assert_eq!(
            checkout.publish_branch(),
            Some(format!("scarlett/card-{task}").as_str())
        );
        assert_eq!(checkout.base_branch(), Some("main"));
    }
    let checkout = fixture.checkout(&fixture.second, None)?;
    assert_eq!(checkout.publish_branch(), None);
    Ok(())
}

#[test]
fn a_followed_branch_may_move_but_a_pinned_commit_may_not() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let target = "refs/heads/scarlett/card-a";
    let following = fixture.checkout(&fixture.first, None)?;
    assert_eq!(following.observed_parent(), fixture.first);
    let moved = refs(&fixture.second, "");
    assert!(
        matches!(following.publishable_parent(&moved, target), Ok(parent) if parent == fixture.second)
    );
    let occupied = refs(&fixture.second, &format!("{}\t{target}\n", fixture.first));
    assert!(matches!(
        following.publishable_parent(&occupied, target),
        Err(publication::PublishError::TargetOccupied)
    ));
    let mut pinned = fixture.checkout(&fixture.first, None)?;
    pinned.mapping.base_branch = None;
    assert!(matches!(
        pinned.publishable_parent(&moved, target),
        Err(publication::PublishError::MovedParentAtSeal { .. })
    ));
    Ok(())
}

impl Fixture {
    fn push_to_mirror(&self, refspecs: &[&str]) -> Result<(), Box<dyn Error>> {
        let seed = self.temp.path().join("seed");
        let mirror = self.temp.path().join("trusted.git");
        let git = Git::new(self.temp.path(), self.temp.path())?;
        let mut args = vec!["-C", seed.to_str().ok_or("utf8 path")?, "push", "-q"];
        args.push(mirror.to_str().ok_or("utf8 path")?);
        args.extend_from_slice(refspecs);
        git.local(&args)?;
        super::loopback_tests::refresh_dumb_info(&mirror)?;
        Ok(())
    }
}

#[test]
fn review_change_with_target_branch_diffs_from_the_branch_point() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let seed = fixture.temp.path().join("seed");
    let git = Git::new(fixture.temp.path(), fixture.temp.path())?;
    git.local(&[
        "-C",
        seed.to_str().ok_or("utf8 path")?,
        "checkout",
        "-qb",
        "feature",
        &fixture.first,
    ])?;
    for name in ["one", "two", "three"] {
        fs::write(seed.join(format!("{name}.txt")), format!("{name}\n"))?;
        git.local(&[
            "-C",
            seed.to_str().ok_or("utf8 path")?,
            "add",
            &format!("{name}.txt"),
        ])?;
        git.local(&[
            "-C",
            seed.to_str().ok_or("utf8 path")?,
            "commit",
            "-qm",
            name,
        ])?;
    }
    let head = git.local(&["-C", seed.to_str().ok_or("utf8 path")?, "rev-parse", "HEAD"])?;
    fixture.push_to_mirror(&["feature", "main"])?;
    let checkout = fixture.checkout(&head, None)?;
    let change = tokio::runtime::Runtime::new()?.block_on(checkout.review_change(Some("main")))?;
    assert_eq!(
        change.base, fixture.first,
        "base is the branch point, not main's tip"
    );
    assert_eq!(change.head, head);
    for name in ["one", "two", "three"] {
        assert!(
            change.diff.contains(&format!("{name}.txt")),
            "{}",
            change.diff
        );
    }
    assert!(!change.truncated);
    Ok(())
}

#[test]
fn review_change_rejects_unsafe_target_branch_names() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let checkout = fixture.checkout(&fixture.second, None)?;
    let run = tokio::runtime::Runtime::new()?;
    for branch in ["a:b", "..", "head~1", ""] {
        assert!(
            run.block_on(checkout.review_change(Some(branch))).is_err(),
            "{branch}"
        );
    }
    // Option-like names are legal branch names and only ever act as one: the
    // fetch against the real remote reports a missing branch, nothing executed.
    let error = run
        .block_on(checkout.review_change(Some("--upload-pack=x")))
        .err()
        .ok_or("expected a missing-branch error")?;
    assert!(error.contains("could not be fetched"), "{error}");
    Ok(())
}

#[test]
fn review_change_accepts_legal_but_unusual_branch_names() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let seed = fixture.temp.path().join("seed");
    let seed_path = seed.to_str().ok_or("utf8 path")?;
    let git = Git::new(fixture.temp.path(), fixture.temp.path())?;
    git.local(&["-C", seed_path, "branch", "release+1", &fixture.first])?;
    git.local(&["-C", seed_path, "branch", "fix#12", &fixture.first])?;
    git.local(&["-C", seed_path, "branch", "user@x", &fixture.first])?;
    git.local(&["-C", seed_path, "branch", "scarlett/like", &fixture.first])?;
    fixture.push_to_mirror(&["release+1", "fix#12", "user@x", "scarlett/like"])?;
    let checkout = fixture.checkout(&fixture.second, None)?;
    let run = tokio::runtime::Runtime::new()?;
    for branch in ["release+1", "fix#12", "user@x", "scarlett/like"] {
        let change = run.block_on(checkout.review_change(Some(branch)))?;
        assert_eq!(change.base, fixture.first, "{branch}");
    }
    Ok(())
}

#[test]
fn review_change_fails_when_the_target_is_missing_from_the_remote() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let scratch = fixture.scratch();
    let git = Git::new(&scratch, &scratch)?;
    // With a remote configured, a missing target must not fall back to the
    // possibly stale mirror ref.
    let mirror = fixture.temp.path().join("trusted.git");
    let mirror_str = mirror.to_str().ok_or("utf8 path")?;
    git.local(&[
        "--git-dir",
        mirror_str,
        "update-ref",
        "-d",
        "refs/heads/main",
    ])?;
    super::loopback_tests::refresh_dumb_info(&mirror)?;
    let checkout = fixture.checkout(&fixture.second, None)?;
    let error = tokio::runtime::Runtime::new()?
        .block_on(checkout.review_change(Some("main")))
        .err()
        .ok_or("expected a fetch error")?;
    assert!(error.contains("could not be fetched"), "{error}");
    Ok(())
}

#[test]
fn review_change_sees_a_force_pushed_target_again() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let seed = fixture.temp.path().join("seed");
    let seed_path = seed.to_str().ok_or("utf8 path")?;
    let git = Git::new(fixture.temp.path(), fixture.temp.path())?;
    fs::write(seed.join("value.txt"), "rework\n")?;
    git.local(&["-C", seed_path, "add", "value.txt"])?;
    git.local(&["-C", seed_path, "commit", "-qm", "rework"])?;
    let reworked = git.local(&["-C", seed_path, "rev-parse", "HEAD"])?;
    fixture.push_to_mirror(&["--force", "main"])?;
    let checkout = fixture.checkout(&reworked, None)?;
    let run = tokio::runtime::Runtime::new()?;
    let first = run.block_on(checkout.review_change(Some("main")))?;
    // Force-push main back to the first commit after the first review.
    git.local(&[
        "-C",
        seed_path,
        "update-ref",
        "refs/heads/main",
        &fixture.first,
    ])?;
    fixture.push_to_mirror(&["--force", "main"])?;
    let second = run.block_on(checkout.review_change(Some("main")))?;
    assert_eq!(second.base, fixture.first, "the new target must be used");
    assert_eq!(first.head, second.head);
    Ok(())
}

#[test]
fn review_change_leaves_no_target_ref_or_workspace_files() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let checkout = fixture.checkout(&fixture.second, None)?;
    tokio::runtime::Runtime::new()?.block_on(async {
        let _ = checkout.review_change(Some("main")).await?;
        Ok::<(), Box<dyn Error>>(())
    })?;
    let mirror = fixture.temp.path().join("trusted.git");
    let scratch = fixture.scratch();
    let git = Git::new(&scratch, &scratch)?;
    let path = mirror.to_str().ok_or("utf8 path")?;
    let leftover = git.local(&[
        "--git-dir",
        path,
        "for-each-ref",
        "refs/scarlett/review-target/",
    ])?;
    assert_eq!(leftover, "", "no review-target ref may remain");
    let files: Vec<_> = fs::read_dir(&checkout.roots.worktree)?
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name())
        .collect();
    assert!(!files.is_empty());
    assert!(
        files.iter().all(|name| name != "review-target"),
        "{files:?}"
    );
    assert_eq!(
        git.local(&["--git-dir", path, "rev-parse", "refs/heads/main"])?,
        fixture.second
    );
    Ok(())
}

#[test]
fn review_change_errors_when_the_target_shares_no_history() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let seed = fixture.temp.path().join("seed");
    let seed_path = seed.to_str().ok_or("utf8 path")?;
    let git = Git::new(fixture.temp.path(), fixture.temp.path())?;
    git.local(&["-C", seed_path, "checkout", "-q", "--orphan", "isolated"])?;
    fs::write(seed.join("orphan.txt"), "orphan\n")?;
    git.local(&["-C", seed_path, "add", "orphan.txt"])?;
    git.local(&["-C", seed_path, "commit", "-qm", "orphan"])?;
    fixture.push_to_mirror(&["isolated"])?;
    git.local(&["-C", seed_path, "checkout", "-q", "main"])?;
    let checkout = fixture.checkout(&fixture.second, None)?;
    let error = tokio::runtime::Runtime::new()?
        .block_on(checkout.review_change(Some("isolated")))
        .err()
        .ok_or("expected an error for unrelated history")?;
    assert!(error.contains("common ancestor"), "{error}");
    Ok(())
}

#[test]
fn review_change_is_the_diff_of_the_commit_checked_out() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let change = tokio::runtime::Runtime::new()?
        .block_on(fixture.checkout(&fixture.second, None)?.review_change(None))?;
    assert_eq!(change.base, fixture.first);
    assert_eq!(change.head, fixture.second);
    assert!(change.diff.contains("-before\n+after"), "{}", change.diff);
    assert!(!change.truncated);
    Ok(())
}

#[test]
fn review_change_keeps_large_diff_tail_or_rejects_over_limit() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::new()?;
    let seed = fixture.temp.path().join("seed");
    let git = Git::new(fixture.temp.path(), &seed)?;
    let run = tokio::runtime::Runtime::new()?;
    for size in [120 * 1024, REVIEW_DIFF_LIMIT + 1] {
        fs::write(
            seed.join("value.txt"),
            format!("{}\nend-{size}\n", "x".repeat(size)),
        )?;
        git.local(&["commit", "-qam", "large change"])?;
        fixture.push_to_mirror(&["main"])?;
        let head = git.local(&["rev-parse", "HEAD"])?;
        let result = run.block_on(fixture.checkout(&head, None)?.review_change(None));
        if size > REVIEW_DIFF_LIMIT {
            assert!(matches!(result, Err(reason) if reason.contains("exceeds 2 MiB")));
        } else {
            let change = result?;
            assert!(!change.truncated);
            assert!(change.diff.contains(&format!("+end-{size}")));
        }
    }
    Ok(())
}
