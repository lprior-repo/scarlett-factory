use uuid::Uuid;

use super::revision::{GitSource, RevisionRequest};
use super::{
    AuthorizedRepository, PinnedProvenance, TrustedMirror, WorkflowSourcePin, get_provenance,
    record_provenance_in,
};
use crate::api_runs::{Identity, Scope, Start};

fn sample(run_id: Uuid) -> PinnedProvenance {
    PinnedProvenance::new(
        run_id,
        "https://example.invalid/acme/project.git".to_owned(),
        "main".to_owned(),
        "0123456789abcdef0123456789abcdef01234567".to_owned(),
        Some(WorkflowSourcePin {
            repository: "https://example.invalid/acme/workflows.git".to_owned(),
            base_branch: "release".to_owned(),
            resolved_sha: "ABCDEF0123456789ABCDEF0123456789ABCDEF01".to_owned(),
        }),
    )
    .unwrap()
}

#[test]
fn provenance_derives_run_branch_and_normalizes_workflow_sha() {
    let run_id = Uuid::new_v4();
    let provenance = sample(run_id);
    assert_eq!(
        provenance.run_branch,
        format!("scarlett/run-{}", super::super::uuid_to_ulid(run_id))
    );
    assert_eq!(
        provenance.workflow_source.unwrap().resolved_sha,
        "abcdef0123456789abcdef0123456789abcdef01"
    );
}

#[test]
fn provenance_rejects_credentials_and_unsafe_refs() {
    let run_id = Uuid::new_v4();
    assert!(
        PinnedProvenance::new(
            run_id,
            "https://token@example.invalid/acme/project.git".to_owned(),
            "main".to_owned(),
            "0123456789abcdef0123456789abcdef01234567".to_owned(),
            None,
        )
        .is_err()
    );
    assert!(
        PinnedProvenance::new(
            run_id,
            "https://example.invalid/acme/project.git".to_owned(),
            "main..other".to_owned(),
            "0123456789abcdef0123456789abcdef01234567".to_owned(),
            None,
        )
        .is_err()
    );
}

#[test]
fn local_mirror_resolves_branch_tag_and_packages_workflow() -> Result<(), Box<dyn std::error::Error>>
{
    let directory = tempfile::tempdir()?;
    let seed = directory.path().join("seed");
    let mirror = directory.path().join("mirror.git");
    std::fs::create_dir(&seed)?;
    let run = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(&seed)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()?;
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok::<_, std::io::Error>(output)
    };
    run(&["init", "-q", "-b", "main"])?;
    run(&["config", "user.email", "test@example.invalid"])?;
    run(&["config", "user.name", "Test"])?;
    std::fs::create_dir_all(seed.join(".run_api/workflows/release"))?;
    std::fs::write(
        seed.join(".run_api/workflows/release/workflow.yaml"),
        "finish: done\nnodes:\n  done:\n    step: noop\n    config: {}\n",
    )?;
    run(&["add", "-A"])?;
    run(&["commit", "-q", "-m", "workflow"])?;
    run(&["tag", "v1"])?;
    let mirror_path = mirror.to_str().ok_or("fixture mirror path is not UTF-8")?;
    run(&["clone", "-q", "--bare", ".", mirror_path])?;
    let trusted = TrustedMirror::new(
        AuthorizedRepository {
            link_id: "test".to_owned(),
            slug: "acme/project".to_owned(),
            clone_url: Some("https://example.invalid/acme/project.git".to_owned()),
            default_branch: "main".to_owned(),
        },
        Some(mirror.clone()),
        None,
        None,
        "https://example.invalid/acme/project.git".to_owned(),
    )?;
    let source = GitSource::open(trusted)?;
    let branch = source.resolve_revision("main")?;
    let tag = source.resolve_revision("v1")?;
    assert_eq!(branch, tag);
    assert_eq!(branch.len(), 40);
    assert!(source.resolve_revision("missing").is_err());
    let version = source.package(&branch, "release")?;
    assert_eq!(version.entrypoint, ".run_api/workflows/release/workflow.yaml");
    assert_eq!(version.workflow_dependencies.len(), 0);
    let missing = source.package(&branch, "unknown");
    assert!(missing.is_err());
    let request = RevisionRequest {
        repository: "https://example.invalid/acme/project.git".to_owned(),
        branch: "main".to_owned(),
        tag: None,
        sha: None,
    };
    assert_eq!(request.coordinate(), "main");
    Ok(())
}

#[test]
fn workflow_revision_keeps_colliding_branch_and_tag_distinct() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let run = |args: &[&str]| -> Result<String, Box<dyn std::error::Error>> {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()?;
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        Ok(String::from_utf8(output.stdout)?.trim().to_owned())
    };
    run(&["init", "-q", "-b", "release"])?;
    run(&["config", "user.email", "test@example.invalid"])?;
    run(&["config", "user.name", "Test"])?;
    let entrypoint = "release.yaml";
    let save = |marker: &str| -> Result<(String, String), Box<dyn std::error::Error>> {
        let workflow = format!("finish: {marker}\nnodes:\n  {marker}:\n    step: noop\n    config: {{}}\n");
        std::fs::write(root.join(entrypoint), &workflow)?;
        run(&["add", "--", entrypoint])?;
        run(&["commit", "-q", "-m", marker])?;
        Ok((run(&["rev-parse", "HEAD"])?, workflow))
    };
    let sha_only = save("sha")?;
    let tag = save("tag")?;
    run(&["tag", "release"])?;
    let branch = save("branch")?;
    let url = "https://example.invalid/acme/project.git";
    let trusted = TrustedMirror::new(
        AuthorizedRepository {
            link_id: "test".to_owned(),
            slug: "acme/project".to_owned(),
            clone_url: Some(url.to_owned()),
            default_branch: "release".to_owned(),
        },
        Some(root.to_path_buf()),
        None,
        None,
        url.to_owned(),
    )?;
    let mut request = RevisionRequest {
        repository: "acme/project".to_owned(),
        branch: "release".to_owned(),
        tag: None,
        sha: None,
    };
    let assert_packaged = |request: &RevisionRequest, expected: &(String, String)| -> Result<(), Box<dyn std::error::Error>> {
        let resolved = GitSource::open(trusted.clone())?.resolve_request(request)?;
        assert_eq!(resolved.commit, expected.0);
        let version = resolved.source.package(&resolved.commit, "release")?;
        assert_eq!(version.files.get(entrypoint), Some(&expected.1));
        Ok(())
    };
    assert_packaged(&request, &branch)?;
    request.tag = Some("release".to_owned());
    assert_packaged(&request, &tag)?;
    request.sha = Some(sha_only.0.clone());
    assert_packaged(&request, &sha_only)?;
    assert_eq!(GitSource::open(trusted)?.resolve_revision("release")?, tag.0);
    Ok(())
}

#[tokio::test]
async fn scoped_provenance_round_trip_and_foreign_reads() -> Result<(), Box<dyn std::error::Error>>
{
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let pool = sqlx::PgPool::connect(&url).await?;
    crate::flow::owner::install(&pool).await?;
    sqlx::raw_sql(include_str!(
        "../../../../migrations/0492-fb11-run-provenance.sql"
    ))
    .execute(&pool)
    .await?;
    let project = Uuid::new_v4().to_string();
    let scope = Scope::new("org", project)?;
    let run_id = crate::api_runs::start(
        &pool,
        &scope,
        Start {
            identity: Identity::Key("provenance".to_owned()),
            source: "finish: done\nnodes:\n  done:\n    step: noop\n    config: {}\n".to_owned(),
            context: serde_json::json!({}),
            title: "provenance".to_owned(),
            parent: None,
            labels: serde_json::json!({}),
            settings: serde_json::json!({}),
            alias: None,
        },
    )
    .await?
    .id;
    let provenance = sample(run_id);
    let mut transaction = pool.begin().await?;
    record_provenance_in(&mut transaction, &scope, run_id, &provenance).await?;
    transaction.commit().await?;
    assert_eq!(
        get_provenance(&pool, &scope, run_id).await?,
        Some(provenance)
    );
    let foreign = Scope::new("org", Uuid::new_v4().to_string())?;
    assert_eq!(get_provenance(&pool, &foreign, run_id).await?, None);
    let error = sqlx::query(
        "UPDATE public.scarlett_api_run_provenance SET base_branch = 'other'
         WHERE org = 'org' AND project = $1 AND run_id = $2",
    )
    .bind(scope.project())
    .bind(run_id)
    .execute(&pool)
    .await;
    assert!(error.is_err());
    Ok(())
}
