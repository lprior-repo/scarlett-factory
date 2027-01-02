use std::{error::Error, time::Duration};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

use super::super::parity::mastra::stored_scope::StoredScope;
use super::super::parity::principal::{ApiPrincipal, PrincipalKind};
use super::kind::Kind;
use super::test_support::{OTHER_PROJECT, PROJECT, mount};
use crate::units::observability_traces::delta_tests::{Fixture, fixture, router_for};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const ITEM: &str = "contract-item";

pub(super) struct Lab {
    pub(super) fx: Fixture,
    pub(super) router: Router,
}

async fn scoped_raw(
    router: &Router,
    method: Method,
    path: &str,
    org: &str,
    user: &str,
    project: Uuid,
    permissions: Option<Vec<String>>,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let principal = ApiPrincipal::new(
        org,
        user,
        vec![project],
        Some(project),
        PrincipalKind::Local,
    );
    let scope = StoredScope::new(org, project, user);
    let scope = permissions.map_or(scope.clone(), |granted| scope.with_permissions(granted));
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-scarlett-project", project.to_string())
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))?;
    request.extensions_mut().insert(principal);
    request.extensions_mut().insert(scope);
    let response =
        tokio::time::timeout(Duration::from_secs(30), router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn foreign_raw(
    router: &Router,
    method: Method,
    path: &str,
    project: Uuid,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    scoped_raw(
        router,
        method,
        path,
        "other-org",
        "other-user",
        project,
        None,
        body,
    )
    .await
}

pub(super) async fn raw(
    router: &Router,
    method: Method,
    path: &str,
    project: Option<&str>,
    body: impl Into<Body>,
) -> TestResult<(StatusCode, Value)> {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(project) = project {
        request = request.header("x-scarlett-project", project);
    }
    let response = tokio::time::timeout(
        Duration::from_secs(30),
        router.clone().oneshot(request.body(body.into())?),
    )
    .await??;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

impl Lab {
    pub(super) async fn start() -> TestResult<Self> {
        let fx = fixture().await?;
        let router = mount(&fx.pool, router_for(&fx).await?).await?;
        Ok(Self { fx, router })
    }

    pub(super) async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> TestResult<(StatusCode, Value)> {
        raw(
            &self.router,
            method,
            path,
            Some(PROJECT),
            body.map_or_else(Body::empty, |body| Body::from(body.to_string())),
        )
        .await
    }

    pub(super) async fn ok(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> TestResult<Value> {
        let (status, value) = self.send(method.clone(), path, body).await?;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {value}");
        Ok(value)
    }

    async fn refused(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        expected: (StatusCode, Value),
    ) -> TestResult {
        let found = self.send(method.clone(), path, body).await?;
        assert_eq!(found, expected, "{method} {path}");
        Ok(())
    }
}

pub(super) fn config(kind: Kind, name: &str, description: &str) -> Value {
    let specific = match kind {
        Kind::Mcp => json!({"servers":{"local":{"type":"stdio","command":"run","args":["-q"]}}}),
        Kind::Prompt => json!({
            "content":"Hello {{name}}",
            "rules":{"operator":"AND","conditions":[{"field":"role","operator":"equals","value":"admin"}]}
        }),
        Kind::Scorer => {
            json!({"type":"llm-judge","instructions":"Judge it.","scoreRange":{"min":0,"max":1}})
        }
    };
    merged(json!({"name":name,"description":description}), &[specific])
}

pub(super) fn merged(mut base: Value, extra: &[Value]) -> Value {
    if let Some(object) = base.as_object_mut() {
        for value in extra.iter().filter_map(Value::as_object) {
            object.extend(value.clone());
        }
    }
    base
}

fn field_names(kind: Kind) -> Value {
    match kind {
        Kind::Mcp => json!(["name", "description", "servers"]),
        Kind::Prompt => json!([
            "name",
            "description",
            "content",
            "rules",
            "requestContextSchema"
        ]),
        Kind::Scorer => json!([
            "name",
            "description",
            "type",
            "model",
            "instructions",
            "scoreRange",
            "presetConfig",
            "defaultSampling"
        ]),
    }
}

fn is_utc(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| text.len() == 24 && text.as_bytes()[10] == b'T' && text.ends_with('Z'))
}

fn without(value: &Value, dynamic: &[&str]) -> Value {
    let mut value = value.clone();
    if let Some(object) = value.as_object_mut() {
        for key in dynamic {
            let removed = object.remove(*key);
            assert!(
                removed.as_ref().is_some_and(
                    |value| value.is_string() && (!key.ends_with("At") || is_utc(value))
                ),
                "{key}: {removed:?}"
            );
        }
    }
    value
}

fn parent(kind: Kind, status: &str, draft: bool) -> Value {
    let base = json!({"id":ITEM,"status":status});
    if kind == Kind::Prompt {
        merged(
            base,
            &[json!({"hasDraft":draft,"metadata":{"scarlett.resourceId":"local"}})],
        )
    } else {
        base
    }
}

#[tokio::test]
async fn every_operation_answers_its_literal_body() -> TestResult {
    let lab = Lab::start().await?;
    for kind in Kind::ALL {
        literal_bodies(&lab, kind).await?;
    }
    Ok(())
}

async fn literal_bodies(lab: &Lab, kind: Kind) -> TestResult {
    let root = kind.root();
    let item = format!("{root}/{ITEM}");
    let versions = format!("{item}/versions");
    let resolved = ["createdAt", "updatedAt", "resolvedVersionId"];
    let stored = ["id", "createdAt"];
    let first = config(kind, "Contract", "First");
    let second = config(kind, "Contract", "Second");

    let created = lab
        .ok(
            Method::POST,
            root,
            Some(merged(first.clone(), &[json!({"id":ITEM})])),
        )
        .await?;
    assert_eq!(
        without(&created, &resolved),
        merged(first.clone(), &[parent(kind, "draft", true)])
    );
    let first_id = created["resolvedVersionId"].as_str().ok_or("no version")?;

    let listed = lab
        .ok(Method::GET, &format!("{root}?status=draft"), None)
        .await?;
    assert_eq!(
        listed,
        json!({"total":1,"page":0,"perPage":100,"hasMore":false,(kind.collection_key()):[created]})
    );
    assert_eq!(lab.ok(Method::GET, &item, None).await?, created);

    let initial = merged(
        first.clone(),
        &[json!({
            "versionNumber":1,(kind.parent_column()):ITEM,
            "changedFields":field_names(kind),"changeMessage":"Initial version"
        })],
    );
    let history = lab.ok(Method::GET, &versions, None).await?;
    assert_eq!(
        without(&history["versions"][0], &stored),
        initial,
        "{history}"
    );
    assert_eq!(
        history,
        json!({"total":1,"page":0,"perPage":20,"hasMore":false,"versions":[history["versions"][0]]})
    );
    let first_version = lab
        .ok(Method::GET, &format!("{versions}/{first_id}"), None)
        .await?;
    assert_eq!(first_version, history["versions"][0]);

    let activated = lab
        .ok(
            Method::POST,
            &format!("{versions}/{first_id}/activate"),
            None,
        )
        .await?;
    assert_eq!(
        activated,
        json!({"success":true,"message":"Version 1 is now active","activeVersionId":first_id})
    );
    let published = lab.ok(Method::GET, root, None).await?;
    let records = &published[kind.collection_key()];
    assert_eq!(
        without(&records[0], &resolved),
        merged(
            first.clone(),
            &[
                parent(kind, "published", false),
                json!({"activeVersionId":first_id})
            ]
        )
    );
    assert_eq!(
        published,
        json!({"total":1,"page":0,"perPage":100,"hasMore":false,(kind.collection_key()):records})
    );

    let updated = lab.ok(Method::PATCH, &item, Some(second.clone())).await?;
    assert_eq!(
        without(&updated, &resolved),
        merged(
            second.clone(),
            &[
                parent(kind, "published", true),
                json!({"activeVersionId":first_id})
            ]
        )
    );
    let second_id = updated["resolvedVersionId"].as_str().ok_or("no version")?;
    assert_ne!(second_id, first_id);
    let second_version = lab
        .ok(Method::GET, &format!("{versions}/{second_id}"), None)
        .await?;
    assert_eq!(
        without(&second_version, &stored),
        merged(
            second.clone(),
            &[json!({
                "versionNumber":2,(kind.parent_column()):ITEM,
                "changedFields":["description"],"changeMessage":"Auto-saved after edit"
            })]
        )
    );

    let compared = lab
        .ok(
            Method::GET,
            &format!("{versions}/compare?from={first_id}&to={second_id}"),
            None,
        )
        .await?;
    assert_eq!(
        compared,
        json!({
            "diffs":[{"field":"description","previousValue":"First","currentValue":"Second"}],
            "fromVersion":first_version,"toVersion":second_version
        })
    );

    let snapshot = lab
        .ok(
            Method::POST,
            &versions,
            Some(json!({"changeMessage":"Before release"})),
        )
        .await?;
    assert_eq!(
        without(&snapshot, &stored),
        merged(
            first.clone(),
            &[json!({
                "versionNumber":3,(kind.parent_column()):ITEM,
                "changedFields":["description"],"changeMessage":"Before release"
            })]
        ),
        "a snapshot copies the active version"
    );

    let restored = lab
        .ok(
            Method::POST,
            &format!("{versions}/{second_id}/restore"),
            None,
        )
        .await?;
    assert_eq!(
        without(&restored, &stored),
        merged(
            second,
            &[json!({
                "versionNumber":4,(kind.parent_column()):ITEM,
                "changedFields":["description"],"changeMessage":"Restored from version 2"
            })]
        )
    );

    assert_eq!(
        lab.ok(Method::DELETE, &format!("{versions}/{second_id}"), None)
            .await?,
        json!({"success":true,"message":"Version 2 deleted successfully"})
    );
    lab.refused(
        Method::DELETE,
        &format!("{versions}/{first_id}"),
        None,
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"Cannot delete the active version. Activate a different version first."}),
        ),
    )
    .await?;
    let title = match kind {
        Kind::Mcp => "MCP client",
        Kind::Prompt => "Prompt block",
        Kind::Scorer => "Scorer definition",
    };
    assert_eq!(
        lab.ok(Method::DELETE, &item, None).await?,
        json!({"success":true,"message":format!("{title} {ITEM} deleted successfully")})
    );
    let left: i64 = sqlx::query_scalar(&format!(
        r#"SELECT count(*) FROM {} WHERE "{}"=$1"#,
        kind.versions(),
        kind.parent_column()
    ))
    .bind(ITEM)
    .fetch_one(&lab.fx.pool)
    .await?;
    assert_eq!(left, 0);
    Ok(())
}

fn operations(kind: Kind, first: &str, second: &str) -> Vec<(Method, String, Option<Value>)> {
    let root = kind.root();
    let item = format!("{root}/{ITEM}");
    let versions = format!("{item}/versions");
    vec![
        (Method::GET, item.clone(), None),
        (Method::PATCH, item.clone(), Some(json!({"name":"Taken"}))),
        (Method::DELETE, item, None),
        (Method::GET, versions.clone(), None),
        (Method::POST, versions.clone(), Some(json!({}))),
        (Method::GET, format!("{versions}/{first}"), None),
        (
            Method::GET,
            format!("{versions}/compare?from={first}&to={second}"),
            None,
        ),
        (Method::POST, format!("{versions}/{second}/activate"), None),
        (Method::POST, format!("{versions}/{first}/restore"), None),
        (Method::DELETE, format!("{versions}/{first}"), None),
    ]
}

async fn rows(lab: &Lab, kind: Kind) -> TestResult<Value> {
    Ok(sqlx::query_scalar(&format!(
        r#"SELECT jsonb_build_object(
             'parents',(SELECT jsonb_agg(to_jsonb(p) ORDER BY p.id) FROM {} p),
             'versions',(SELECT jsonb_agg(to_jsonb(v) ORDER BY v."versionNumber",v.id) FROM {} v))"#,
        kind.table(),
        kind.versions()
    ))
    .fetch_one(&lab.fx.pool)
    .await?)
}

#[tokio::test]
async fn no_operation_reaches_a_resource_of_another_project() -> TestResult {
    let lab = Lab::start().await?;
    let bare = router_for(&lab.fx).await?;
    for kind in Kind::ALL {
        let root = kind.root();
        let body = merged(config(kind, "Mine", "First"), &[json!({"id":ITEM})]);
        let created = lab.ok(Method::POST, root, Some(body.clone())).await?;
        let first = created["resolvedVersionId"].as_str().ok_or("no version")?;
        let updated = lab
            .ok(
                Method::PATCH,
                &format!("{root}/{ITEM}"),
                Some(config(kind, "Mine", "Second")),
            )
            .await?;
        let second = updated["resolvedVersionId"].as_str().ok_or("no version")?;
        let before = rows(&lab, kind).await?;
        let mut calls = operations(kind, first, second);
        calls.push((Method::GET, root.to_owned(), None));
        calls.push((Method::POST, root.to_owned(), Some(body.clone())));
        for (method, path, body) in calls {
            let text = body.map(|body| body.to_string()).unwrap_or_default();
            let call = async |project: Option<&str>| {
                raw(&bare, method.clone(), &path, project, text.clone()).await
            };
            assert_eq!(
                call(None).await?,
                (
                    StatusCode::BAD_REQUEST,
                    json!({"error":"Select a project with X-Scarlett-Project.","code":"project_required"})
                ),
                "{method} {path}"
            );
            for unknown in ["00000000-0000-4000-8000-00000000dead", "not-a-project"] {
                assert_eq!(
                    call(Some(unknown)).await?,
                    (
                        StatusCode::NOT_FOUND,
                        json!({"error":"Project not found.","code":"project_not_found"})
                    ),
                    "{method} {path}"
                );
            }
            let (status, answer) = call(Some(OTHER_PROJECT)).await?;
            if path == root {
                if method == Method::GET {
                    assert_eq!(status, StatusCode::OK);
                    assert_eq!(answer["total"], 0, "{answer}");
                    assert_eq!(answer[kind.collection_key()], json!([]));
                } else {
                    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
                }
            } else {
                assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}: {answer}");
            }
        }
        assert_eq!(rows(&lab, kind).await?, before, "{kind:?}");
    }
    Ok(())
}

#[tokio::test]
async fn scorer_operations_do_not_cross_organizations() -> TestResult {
    let lab = Lab::start().await?;
    let root = Kind::Scorer.root();
    let item = format!("{root}/{ITEM}");
    let created = lab
        .ok(
            Method::POST,
            root,
            Some(merged(
                config(Kind::Scorer, "Private", "First"),
                &[json!({"id":ITEM})],
            )),
        )
        .await?;
    let version = created["resolvedVersionId"].as_str().ok_or("no version")?;
    let foreign_project = Uuid::parse_str("15000000-0000-4000-8000-0000000000ff")?;
    sqlx::query(
        r#"INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
           VALUES ($1,'other-org','other-user','Foreign scorers',now(),now())"#,
    )
    .bind(foreign_project)
    .execute(&lab.fx.pool)
    .await?;
    let before = rows(&lab, Kind::Scorer).await?;

    for (method, path, body) in [
        (Method::GET, item.clone(), None),
        (Method::PATCH, item.clone(), Some(json!({"name":"Taken"}))),
        (Method::GET, format!("{item}/versions"), None),
        (Method::GET, format!("{item}/versions/{version}"), None),
    ] {
        let missing_path = path
            .replace(ITEM, "missing")
            .replace(version, "missing-version");
        let foreign = foreign_raw(
            &lab.router,
            method.clone(),
            &path,
            foreign_project,
            body.clone(),
        )
        .await?;
        let absent = foreign_raw(
            &lab.router,
            method.clone(),
            &missing_path,
            foreign_project,
            body,
        )
        .await?;
        assert_eq!(foreign, absent, "{method} {path}");
        assert_eq!(
            foreign.0,
            StatusCode::NOT_FOUND,
            "{method} {path}: {}",
            foreign.1
        );
    }

    let (status, listed) =
        foreign_raw(&lab.router, Method::GET, root, foreign_project, None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["total"], 0);
    assert_eq!(listed[Kind::Scorer.collection_key()], json!([]));
    assert_eq!(rows(&lab, Kind::Scorer).await?, before);
    Ok(())
}

#[tokio::test]
async fn a_project_of_another_organization_is_unknown() -> TestResult {
    let lab = Lab::start().await?;
    let foreign = "15000000-0000-4000-8000-0000000000ff";
    sqlx::query(
        r#"INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at)
           VALUES ($1::uuid,'other-org','someone','Foreign',now(),now())"#,
    )
    .bind(foreign)
    .execute(&lab.fx.pool)
    .await?;
    for kind in Kind::ALL {
        let (status, body) = raw(&lab.router, Method::GET, kind.root(), Some(foreign), "").await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["code"], "project_not_found");
    }
    Ok(())
}

#[tokio::test]
async fn versions_of_a_sibling_and_missing_resources_are_refused() -> TestResult {
    let lab = Lab::start().await?;
    for kind in Kind::ALL {
        let root = kind.root();
        let create = async |id: &str| {
            lab.ok(
                Method::POST,
                root,
                Some(merged(config(kind, id, "First"), &[json!({"id":id})])),
            )
            .await
        };
        create(ITEM).await?;
        let sibling = create("sibling").await?;
        let sibling = sibling["resolvedVersionId"].as_str().ok_or("no version")?;
        let (owner, stored) = match kind {
            Kind::Mcp => ("MCP client", "MCP client"),
            Kind::Prompt => ("prompt block", "prompt block"),
            Kind::Scorer => ("scorer", "scorer definition"),
        };
        let title = match kind {
            Kind::Mcp => "MCP client",
            Kind::Prompt => "Prompt block",
            Kind::Scorer => "Scorer",
        };
        let versions = format!("{root}/{ITEM}/versions");
        let not_found = |error: String| (StatusCode::NOT_FOUND, json!({"error":error}));
        let foreign = not_found(format!(
            "Version with id {sibling} not found for {owner} {ITEM}"
        ));
        for (method, tail) in [
            (Method::GET, sibling.to_owned()),
            (Method::GET, format!("compare?from={sibling}&to={sibling}")),
            (Method::POST, format!("{sibling}/activate")),
            (Method::POST, format!("{sibling}/restore")),
            (Method::DELETE, sibling.to_owned()),
        ] {
            lab.refused(method, &format!("{versions}/{tail}"), None, foreign.clone())
                .await?;
        }
        for alias in ["nope", "v1", "@latest"] {
            lab.refused(
                Method::POST,
                &format!("{versions}/{alias}/activate"),
                None,
                not_found(format!("Version with id {alias} not found")),
            )
            .await?;
        }
        let missing = format!("{root}/missing");
        let thin = not_found(format!("Stored {stored} with id missing not found"));
        for (method, body) in [
            (Method::GET, None),
            (Method::PATCH, Some(json!({"name":"New"}))),
            (Method::DELETE, None),
        ] {
            lab.refused(method, &missing, body, thin.clone()).await?;
        }
        let parent = not_found(format!("{title} with id missing not found"));
        for (method, tail) in [
            (Method::GET, String::new()),
            (Method::POST, String::new()),
            (Method::POST, format!("/{sibling}/activate")),
            (Method::POST, format!("/{sibling}/restore")),
            (Method::DELETE, format!("/{sibling}")),
        ] {
            lab.refused(
                method,
                &format!("{missing}/versions{tail}"),
                None,
                parent.clone(),
            )
            .await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn partial_edits_follow_the_version_rule() -> TestResult {
    let lab = Lab::start().await?;
    for kind in Kind::ALL {
        let item = format!("{}/{ITEM}", kind.root());
        let versions = format!("{item}/versions");
        lab.ok(
            Method::POST,
            kind.root(),
            Some(merged(
                config(kind, "Edited", "First"),
                &[json!({"id":ITEM,"metadata":{"keep":1}})],
            )),
        )
        .await?;
        let total = async || {
            let listed = lab.ok(Method::GET, &versions, None).await?;
            Ok::<_, Box<dyn Error>>(listed["total"].clone())
        };
        let same = config(kind, "Edited", "First");
        lab.ok(Method::PATCH, &item, Some(same)).await?;
        assert_eq!(total().await?, 1, "{kind:?} unchanged config");
        let owned = lab
            .ok(
                Method::PATCH,
                &item,
                Some(json!({"authorId":"ada","metadata":{"add":2},"unknown":true})),
            )
            .await?;
        assert_eq!(total().await?, 1, "{kind:?} parent fields only");
        assert_eq!(owned["authorId"], "ada");
        assert_eq!(owned["metadata"]["keep"], 1);
        assert_eq!(owned["metadata"]["add"], 2);
        assert!(owned.get("unknown").is_none());

        let partial = lab
            .ok(
                Method::PATCH,
                &item,
                Some(json!({"description":"Only this"})),
            )
            .await?;
        assert_eq!(total().await?, 2);
        assert_eq!(partial["name"], "Edited");
        assert_eq!(partial["description"], "Only this");
        let latest = lab.ok(Method::GET, &versions, None).await?["versions"][0].clone();
        let sent = config(kind, "Edited", "First");
        let expected = field_names(kind)
            .as_array()
            .into_iter()
            .flatten()
            .filter(|field| {
                field
                    .as_str()
                    .is_some_and(|field| sent.get(field).is_some())
            })
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(latest["changedFields"], Value::Array(expected));
        assert_eq!(latest["name"], "Edited");
    }
    Ok(())
}

#[tokio::test]
async fn history_prunes_oldest_versions_and_preserves_the_active_one() -> TestResult {
    let lab = Lab::start().await?;
    for kind in Kind::ALL {
        for active in [false, true] {
            let id = format!("{ITEM}-{active}");
            let item = format!("{}/{id}", kind.root());
            let created = lab
                .ok(
                    Method::POST,
                    kind.root(),
                    Some(merged(config(kind, "Kept", "First"), &[json!({"id":id})])),
                )
                .await?;
            let first = created["resolvedVersionId"].as_str().ok_or("no version")?;
            if active {
                lab.ok(
                    Method::POST,
                    &format!("{item}/versions/{first}/activate"),
                    None,
                )
                .await?;
            }
            for _ in 0..52 {
                lab.ok(Method::POST, &format!("{item}/versions"), None)
                    .await?;
            }
            let numbers: Vec<i32> = sqlx::query_scalar(&format!(
                r#"SELECT "versionNumber" FROM {} WHERE "{}"=$1 ORDER BY 1"#,
                kind.versions(),
                kind.parent_column()
            ))
            .bind(&id)
            .fetch_all(&lab.fx.pool)
            .await?;
            let expected = if active {
                std::iter::once(1).chain(5..=53).collect::<Vec<_>>()
            } else {
                (4..=53).collect::<Vec<_>>()
            };
            assert_eq!(numbers.len(), 50, "{kind:?} active={active}");
            assert_eq!(numbers, expected, "{kind:?} active={active}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn long_lists_stream_every_row_in_order() -> TestResult {
    let lab = Lab::start().await?;
    for kind in Kind::ALL {
        sqlx::query(&format!(
            r#"INSERT INTO {} (id,status,metadata,"organizationId","projectId","createdAt","updatedAt","createdAtZ","updatedAtZ")
               SELECT 'bulk-'||lpad(n::text,3,'0'),'draft','{{"scarlett.resourceId":"local"}}','local',
                 CASE WHEN n<=300 THEN $1 ELSE $2 END,now(),now(),now(),now() FROM generate_series(1,310) n"#,
            kind.table()
        ))
        .bind(PROJECT)
        .bind(OTHER_PROJECT)
        .execute(&lab.fx.pool)
        .await?;
        let listed = async |query: &str| {
            lab.ok(
                Method::GET,
                &format!("{}?status=draft&{query}", kind.root()),
                None,
            )
            .await
        };
        let ids = |page: &Value| {
            page[kind.collection_key()]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| row["id"].as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        };
        let all = listed("perPage=1000").await?;
        assert_eq!(all["total"], 300);
        assert_eq!(all["hasMore"], false);
        let expected = (1..=300)
            .map(|n| format!("bulk-{n:03}"))
            .collect::<Vec<_>>();
        assert_eq!(ids(&all), expected);
        for (query, range, more) in [
            ("perPage=128", 0..128, true),
            ("perPage=256&page=1", 256..300, false),
            ("perPage=100&page=2", 200..300, false),
        ] {
            let page = listed(query).await?;
            assert_eq!(ids(&page), expected[range], "{query}");
            assert_eq!(page["hasMore"], more, "{query}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn authorized_project_members_can_read_and_edit_scorers() -> TestResult {
    let lab = Lab::start().await?;
    let root = Kind::Scorer.root();
    let item = format!("{root}/{ITEM}");
    lab.ok(
        Method::POST,
        root,
        Some(merged(
            config(Kind::Scorer, "Shared", "First"),
            &[json!({"id":ITEM})],
        )),
    )
    .await?;
    let project = Uuid::parse_str(PROJECT)?;
    let permissions = vec![
        "stored-scorers:read".to_owned(),
        "stored-scorers:write".to_owned(),
    ];
    let (status, found) = scoped_raw(
        &lab.router,
        Method::GET,
        &item,
        "local",
        "second-member",
        project,
        Some(permissions.clone()),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found["name"], "Shared");
    let (status, updated) = scoped_raw(
        &lab.router,
        Method::PATCH,
        &item,
        "local",
        "second-member",
        project,
        Some(permissions),
        Some(config(Kind::Scorer, "Shared", "Second")),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["name"], "Shared");
    assert_eq!(updated["description"], "Second");
    Ok(())
}

#[tokio::test]
async fn project_member_without_scorer_permission_is_refused() -> TestResult {
    let lab = Lab::start().await?;
    let root = Kind::Scorer.root();
    lab.ok(
        Method::POST,
        root,
        Some(merged(
            config(Kind::Scorer, "Private", "First"),
            &[json!({"id":ITEM})],
        )),
    )
    .await?;
    let project = Uuid::parse_str(PROJECT)?;
    for (method, path) in [
        (Method::GET, format!("{root}/{ITEM}")),
        (Method::PATCH, format!("{root}/{ITEM}")),
        (Method::DELETE, format!("{root}/{ITEM}")),
    ] {
        let body = (method == Method::PATCH).then(|| config(Kind::Scorer, "Private", "Second"));
        let (status, answer) = scoped_raw(
            &lab.router,
            method.clone(),
            &path,
            "local",
            "limited-member",
            project,
            Some(Vec::new()),
            body,
        )
        .await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {answer}");
        assert_eq!(answer["error"], "Forbidden");
    }
    Ok(())
}

#[tokio::test]
async fn written_resources_survive_a_new_server() -> TestResult {
    let lab = Lab::start().await?;
    for kind in Kind::ALL {
        let item = format!("{}/{ITEM}", kind.root());
        let created = lab
            .ok(
                Method::POST,
                kind.root(),
                Some(merged(
                    config(kind, "Durable", "First"),
                    &[json!({"id":ITEM})],
                )),
            )
            .await?;
        crate::boot::initialize(&lab.fx.pool)
            .await
            .map_err(std::io::Error::other)?;
        let restarted = mount(&lab.fx.pool, router_for(&lab.fx).await?).await?;
        let (status, found) = raw(&restarted, Method::GET, &item, Some(PROJECT), "").await?;
        assert_eq!((status, found), (StatusCode::OK, created));
    }
    Ok(())
}
