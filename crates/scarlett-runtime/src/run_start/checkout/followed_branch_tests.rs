use super::*;
use sqlx::postgres::PgPoolOptions;
use std::error::Error;

const REMOTE: &str = "https://github.com/owner/repository.git";

struct Fixture {
    temp: TempDir,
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
        let mapping = Mapping {
            org_id: "org".into(),
            factory_project_id: "project".into(),
            project_repository_id: Some("link".into()),
            mirror_path: Some(mirror),
            remote_url: Some(REMOTE.into()),
            token_env: None,
            publish_branch: Some("scarlett/card-{start}".into()),
            revision: "refs/heads/main".into(),
            toolchain: None,
            unattended: false,
            base_branch: None,
        };
        Ok(Self {
            temp,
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
