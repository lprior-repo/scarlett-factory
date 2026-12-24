//! Every project session state, driven through the mounted routes: what a read
//! offers must be what the matching change then does.
use super::*;

const REPOSITORY_ID: &str = "5c000000-0000-4000-8000-0000000000e1";
const PROJECT_ID: &str = "5c000000-0000-4000-8000-0000000000c1";

async fn session_router(fx: &Fixture) -> TestResult<Router> {
    sqlx::raw_sql(include_str!(
        "../../../../../verification/legacy-rust/parity/sql/web-project-source-control-fixtures.sql"
    ))
    .execute(&fx.pool)
    .await?;
    Ok(integration_router(fx, &["github", "gitlab"]))
}

#[derive(Clone, Copy, Debug)]
struct State {
    visibility: Option<&'static str>,
    owner: &'static str,
    origin: Option<&'static str>,
    slack: bool,
    bound: bool,
}

impl State {
    fn all() -> Vec<Self> {
        let mut states = Vec::new();
        for visibility in [None, Some("org"), Some("private")] {
            for owner in ["local", "other"] {
                for origin in [None, Some(""), Some("parent-session")] {
                    for slack in [false, true] {
                        for bound in [false, true] {
                            states.push(Self {
                                visibility,
                                owner,
                                origin,
                                slack,
                                bound,
                            });
                        }
                    }
                }
            }
        }
        states
    }

    fn hidden(self) -> bool {
        self.visibility == Some("private") && self.owner != "local"
    }

    fn user_session(self) -> bool {
        !self.slack && !self.bound && self.origin.is_none_or(str::is_empty)
    }
}

async fn insert(fx: &Fixture, number: usize, state: State) -> TestResult<String> {
    let session_id = format!("flow-session-{number}");
    let prefix = if state.slack { "slack" } else { "feature" };
    sqlx::query(
        "INSERT INTO source_control_sessions \
         (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, title, visibility, origin_session_id, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, 'local', $4, $5, 'main', 'Flow', $6, $7, now(), now())",
    )
    .bind(&session_id)
    .bind(REPOSITORY_ID)
    .bind(PROJECT_ID)
    .bind(state.owner)
    .bind(format!("{prefix}/flow-{number}"))
    .bind(state.visibility)
    .bind(state.origin)
    .execute(&fx.pool)
    .await?;
    if state.bound {
        sqlx::query(
            "INSERT INTO factory_run_bindings \
             (id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id, session_id, branch, status, created_at) \
             VALUES (gen_random_uuid(), 'local', $1, gen_random_uuid()::text, 'work', $2, $2, $2, 'main', 'revoked', now())",
        )
        .bind(PROJECT_ID)
        .bind(&session_id)
        .execute(&fx.pool)
        .await?;
    }
    Ok(session_id)
}

async fn detail(router: &Router, session_id: &str) -> TestResult<(StatusCode, Value)> {
    send(
        router,
        Method::GET,
        &format!("/web/user-sessions/{session_id}"),
        None,
    )
    .await
}

#[tokio::test]
async fn every_session_state_is_read_the_way_it_can_be_changed() -> TestResult {
    let fx = fixture().await?;
    let router = session_router(&fx).await?;
    let mut failures = Vec::new();
    for (number, state) in State::all().into_iter().enumerate() {
        let session_id = insert(&fx, number, state).await?;
        let (read_status, read) = detail(&router, &session_id).await?;
        let (owner_status, owned) = send(
            &router,
            Method::POST,
            &format!("/web/user-sessions/{session_id}/owner"),
            Some(json!({"expectedOwnerId": state.owner})),
        )
        .await?;

        let expected_read = if state.hidden() {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::OK
        };
        if read_status != expected_read {
            failures.push(format!("{state:?}: read {read_status} {read}"));
            continue;
        }
        let offered = read["session"]["capabilities"]["takeOwnership"] == true;
        if offered != (!state.hidden() && state.owner != "local" && state.user_session()) {
            failures.push(format!("{state:?}: takeOwnership offered={offered}"));
        }
        let expected_owner = if state.hidden() {
            StatusCode::NOT_FOUND
        } else if state.owner == "local" || state.user_session() {
            StatusCode::OK
        } else {
            StatusCode::CONFLICT
        };
        if owner_status != expected_owner {
            failures.push(format!(
                "{state:?}: owner expected {expected_owner}, got {owner_status} {owned}"
            ));
        }
        sqlx::query("DELETE FROM source_control_sessions WHERE session_id = $1")
            .bind(&session_id)
            .execute(&fx.pool)
            .await?;
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[tokio::test]
async fn a_session_with_no_visibility_does_not_break_the_project_list() -> TestResult {
    let fx = fixture().await?;
    let router = session_router(&fx).await?;
    let state = State {
        visibility: None,
        owner: "other",
        origin: None,
        slack: false,
        bound: false,
    };
    let session_id = insert(&fx, 0, state).await?;
    let (status, listed) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT_ID}/sessions"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let session = listed["sessions"]
        .as_array()
        .and_then(|sessions| {
            sessions
                .iter()
                .find(|session| session["sessionId"] == session_id.as_str())
        })
        .ok_or("session with no visibility is missing from the list")?;
    assert_eq!(session["visibility"], "org");
    Ok(())
}

#[tokio::test]
async fn visibility_changes_and_deletion_follow_the_session_state() -> TestResult {
    let fx = fixture().await?;
    let router = session_router(&fx).await?;
    let mut failures = Vec::new();
    for (number, state) in State::all().into_iter().enumerate() {
        let session_id = insert(&fx, number, state).await?;
        let path = format!("/web/user-sessions/{session_id}");
        let visibility_path = format!("{path}/visibility");
        for target in ["private", "private", "org", "org"] {
            let (status, body) = send(
                &router,
                Method::PUT,
                &visibility_path,
                Some(json!({"visibility": target})),
            )
            .await?;
            let expected = if state.owner != "local" {
                StatusCode::NOT_FOUND
            } else if state.slack || state.bound {
                StatusCode::CONFLICT
            } else {
                StatusCode::OK
            };
            if status != expected {
                failures.push(format!(
                    "{state:?}: {target} expected {expected}, got {status} {body}"
                ));
            } else if status == StatusCode::OK {
                let (_, read) = detail(&router, &session_id).await?;
                if read["session"]["visibility"] != target {
                    failures.push(format!("{state:?}: {target} read back as {read}"));
                }
            }
        }
        for attempt in [1, 2] {
            let (status, body) = send(&router, Method::DELETE, &path, None).await?;
            let expected = if state.owner == "local" && attempt == 1 {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            };
            if status != expected {
                failures.push(format!(
                    "{state:?}: delete {attempt} expected {expected}, got {status} {body}"
                ));
            }
        }
        sqlx::query("DELETE FROM source_control_sessions WHERE session_id = $1")
            .bind(&session_id)
            .execute(&fx.pool)
            .await?;
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[tokio::test]
async fn sharing_and_unsharing_moves_the_session_thread_with_it() -> TestResult {
    let fx = fixture().await?;
    let router = session_router(&fx).await?;
    let state = State {
        visibility: Some("private"),
        owner: "local",
        origin: None,
        slack: false,
        bound: false,
    };
    let session_id = insert(&fx, 0, state).await?;
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, "createdAt", "updatedAt") VALUES ($1, 'local', 'Flow', now(), now())"#,
    )
    .bind(&session_id)
    .execute(&fx.pool)
    .await?;
    for (target, resource) in [
        ("org", PROJECT_ID),
        ("private", "local"),
        ("org", PROJECT_ID),
    ] {
        let (status, body) = send(
            &router,
            Method::PUT,
            &format!("/web/user-sessions/{session_id}/visibility"),
            Some(json!({"visibility": target})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{target}: {body}");
        let moved: String =
            sqlx::query_scalar(r#"SELECT "resourceId" FROM scarlett_threads WHERE id = $1"#)
                .bind(&session_id)
                .fetch_one(&fx.pool)
                .await?;
        assert_eq!(moved, resource, "{target}");
    }
    Ok(())
}

#[tokio::test]
async fn creating_on_a_branch_another_repository_holds_is_a_conflict() -> TestResult {
    let fx = fixture().await?;
    let router = session_router(&fx).await?;
    let (status, body) = send(
        &router,
        Method::POST,
        "/web/source-control/projects/5c000000-0000-4000-8000-0000000000e2/sessions",
        Some(json!({"branch": "feature/one", "baseBranch": "main"})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let message = body["error"].as_str().unwrap_or_default();
    assert!(message.contains("feature/one"), "{body}");
    Ok(())
}
