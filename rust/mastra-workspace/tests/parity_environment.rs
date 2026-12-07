//! Parity with `environment/session-environment.js` (`resolveProjectEnvironment`),
//! against the output the original produced for the same storage rows.

mod common;

use common::{TestResult, array, fixture, str_of};
use mastra_workspace::environment::{
    EnvironmentRepo, ProjectEnvironment, resolve_project_environment,
};
use mastra_workspace::rows::{Link, ProjectRow, Repository};
use serde_json::{Map, Value, json};

fn project(working_directory: Option<&str>, setup: Option<&str>) -> ProjectRow {
    ProjectRow {
        id: "fp1".into(),
        org_id: "org".into(),
        name: "Demo".into(),
        sandbox_working_directory: working_directory.map(str::to_owned),
        workspace_setup_command: setup.map(str::to_owned),
        sandbox_settings: None,
    }
}

fn link(id: &str, repository_id: &str, position: i64, in_environment: bool) -> Link {
    Link {
        id: id.into(),
        repository_id: repository_id.into(),
        connection_id: "c1".into(),
        in_environment,
        position,
        created_at_ms: 1000,
        branch: None,
        setup_command: None,
        teardown_command: None,
    }
}

fn repo(id: &str, slug: &str, default_branch: &str) -> Repository {
    Repository {
        id: id.into(),
        slug: slug.into(),
        default_branch: default_branch.into(),
    }
}

/// The JS `environment` object: optional fields are omitted when unset, as `JSON.stringify` does.
fn environment_json(environment: &ProjectEnvironment) -> Value {
    let repos: Vec<Value> = environment.repos.iter().map(repo_json).collect();
    let mut out = Map::new();
    out.insert("factoryName".into(), json!(environment.factory_name));
    out.insert("repos".into(), Value::Array(repos));
    if let Some(command) = &environment.workspace_setup_command {
        out.insert("workspaceSetupCommand".into(), json!(command));
    }
    if let Some(dir) = &environment.working_directory {
        out.insert("workingDirectory".into(), json!(dir));
    }
    out.insert("settings".into(), environment.settings.clone());
    Value::Object(out)
}

fn repo_json(repo: &EnvironmentRepo) -> Value {
    let mut out = Map::new();
    out.insert(
        "projectRepositoryId".into(),
        json!(repo.project_repository_id),
    );
    out.insert("repositoryId".into(), json!(repo.repository_id));
    out.insert("slug".into(), json!(repo.slug));
    out.insert("defaultBranch".into(), json!(repo.default_branch));
    out.insert("templateBranch".into(), json!(repo.template_branch));
    out.insert("position".into(), json!(repo.position));
    if let Some(command) = &repo.setup_command {
        out.insert("setupCommand".into(), json!(command));
    }
    if let Some(command) = &repo.teardown_command {
        out.insert("teardownCommand".into(), json!(command));
    }
    Value::Object(out)
}

#[test]
fn project_environment_matches_original() -> TestResult {
    let oracle = fixture("environment.json")?;
    let cases = array(&oracle)?;
    let built: Vec<(&str, ProjectRow, Vec<Link>, Vec<Repository>)> = vec![
        (
            "ordered-with-branch-override",
            project(Some("  /srv/work  "), Some("  npm ci  ")),
            vec![
                link("l2", "r2", 1, true),
                Link {
                    branch: Some("dev".into()),
                    setup_command: Some("make".into()),
                    teardown_command: Some(String::new()),
                    ..link("l1", "r1", 0, true)
                },
                link("l3", "r3", 0, false),
            ],
            vec![
                repo("r1", "acme/web", "main"),
                repo("r2", "acme/api", "trunk"),
                repo("r3", "acme/out", "main"),
            ],
        ),
        (
            "dedupe-directory-and-missing-repo",
            project(Some("relative/path"), Some("   ")),
            vec![
                link("a", "r1", 0, true),
                link("b", "r2", 1, true),
                link("c", "r-missing", 2, true),
                Link {
                    branch: Some(String::new()),
                    ..link("d", "r3", 3, true)
                },
            ],
            vec![
                repo("r1", "acme/web", "main"),
                repo("r2", "other/web", "main"),
                repo("r3", "acme/tools", "dev"),
            ],
        ),
        (
            "tie-break-by-created-at",
            project(None, None),
            vec![
                Link {
                    created_at_ms: 5000,
                    ..link("late", "r1", 0, true)
                },
                Link {
                    created_at_ms: 2000,
                    ..link("early", "r2", 0, true)
                },
            ],
            vec![
                repo("r1", "acme/one", "main"),
                repo("r2", "acme/two", "main"),
            ],
        ),
    ];

    if built.len() != cases.len() {
        return Err("case count drifted from the oracle".into());
    }
    for ((label, project, links, repositories), expected) in built.iter().zip(cases) {
        assert_eq!(*label, str_of(expected, "label")?);
        let (environment, _skipped) = resolve_project_environment(project, links, repositories);
        assert_eq!(
            environment_json(&environment),
            expected["environment"],
            "case {label}"
        );
    }
    Ok(())
}
