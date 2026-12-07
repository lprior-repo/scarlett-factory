//! Parity with `session/environment-repositories.js` (`resolveSessionRepositories`).

mod common;

use common::{TestResult, array, fixture, str_of};
use mastra_workspace::environment_repositories::{
    SessionScope, SourceControl, resolve_session_repositories,
};
use mastra_workspace::rows::{Connection, Link, Repository};
use serde_json::Value;

fn link(
    id: &str,
    repository_id: &str,
    in_environment: bool,
    position: i64,
    connection_id: &str,
) -> Link {
    Link {
        id: id.into(),
        repository_id: repository_id.into(),
        connection_id: connection_id.into(),
        in_environment,
        position,
        created_at_ms: position,
        branch: None,
        setup_command: None,
        teardown_command: None,
    }
}

fn strings(value: &Value) -> Result<Vec<&str>, Box<dyn std::error::Error>> {
    array(value)?
        .iter()
        .map(|item| item.as_str().ok_or_else(|| "expected a string".into()))
        .collect()
}

#[test]
fn session_repositories_match_original() -> TestResult {
    let connections = [
        Connection {
            id: "c1".into(),
            integration_id: "gh".into(),
        },
        Connection {
            id: "c2".into(),
            integration_id: "other".into(),
        },
    ];
    let repositories = [
        Repository {
            id: "r1".into(),
            slug: "acme/web".into(),
            default_branch: "main".into(),
        },
        Repository {
            id: "r2".into(),
            slug: "acme/api".into(),
            default_branch: "main".into(),
        },
        Repository {
            id: "r4".into(),
            slug: "acme/own".into(),
            default_branch: "main".into(),
        },
    ];
    let links = [
        link("l1", "r1", true, 0, "c1"),
        link("l2", "r2", true, 1, "c2"),
        link("l3", "r1", false, 2, "c1"),
        link("l4", "r4", false, 3, "c1"),
    ];
    let source = SourceControl {
        integration_id: "gh",
        org_connections: &connections,
        project_links: &links,
        org_links: &links,
        repositories: &repositories,
    };

    let sessions = [
        ("no-project", None, None),
        ("own-in-env", Some("fp"), Some("l1")),
        ("own-out-of-env", Some("fp"), Some("l4")),
        ("own-unknown", Some("fp"), Some("nope")),
        ("own-wrong-integration", Some("fp"), Some("l2")),
    ];
    let oracle = fixture("session_repositories.json")?;
    let expected = array(&oracle)?;
    if sessions.len() != expected.len() {
        return Err("case count drifted from the oracle".into());
    }
    for ((label, project, own), expected) in sessions.iter().zip(expected) {
        assert_eq!(*label, str_of(expected, "label")?);
        let scope = SessionScope {
            factory_project_id: *project,
            project_repository_id: *own,
        };
        let resolved = resolve_session_repositories(&source, scope);
        let ids: Vec<&str> = resolved.iter().map(|r| r.link.id.as_str()).collect();
        let slugs: Vec<&str> = resolved
            .iter()
            .map(|r| r.repository.slug.as_str())
            .collect();
        assert_eq!(ids, strings(&expected["links"])?, "links for {label}");
        assert_eq!(slugs, strings(&expected["slugs"])?, "slugs for {label}");
    }
    Ok(())
}
