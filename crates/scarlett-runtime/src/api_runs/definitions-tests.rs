use super::*;
use crate::api_runs::versions::WorkflowVersion;
use uuid::Uuid;

fn principal() -> Principal {
    Principal::System {
        system_kind: SystemActorKind::Engine,
    }
}

// `set` lowers to a noop node whose config is the wrapped expression
// `${{ <value> }}`. A bare `hello` would be parsed as an identifier, which
// the expression validator rejects; quote it so the value is a string
// literal and the two-node set/finish graph stays valid.
const YAML: &str = "version: scarlett/v1\nname: Test Workflow\nwhen:\n  manual: {}\nsteps:\n  - id: start\n    set:\n      output: result\n      value: \"'hello'\"\n  - id: finish\n    needs: [start]\n    finish:\n      result: $result\n";

fn scope(project: Uuid) -> ProjectScope {
    ProjectScope::new("org", project)
}

static MIGRATION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn pool() -> PgPool {
    let migration = MIGRATION.lock().await;
    let url = std::env::var("SCARLETT_PG_TEST_URL").expect("SCARLETT_PG_TEST_URL is required");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
        .connect(&url)
        .await
        .unwrap();
    crate::flow::owner::install(&pool).await.unwrap();
    sqlx::raw_sql(include_str!("../../../../migrations/0100-api-runs.sql"))
        .execute(&pool)
        .await
        .unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../migrations/0120-api-workflow-versions.sql"
    ))
    .execute(&pool)
    .await
    .unwrap();
    drop(migration);
    pool
}

fn intent(version: WorkflowVersionId) -> RunIntent {
    RunIntent {
        workflow_version_id: version,
        target: RunTarget::None {},
        args: RunIntentArgs::default(),
        environment_id: None,
        parent_id: None,
        title: Some("  Explicit server title  ".to_owned()),
        goal: Some("Ship the workflow".to_owned()),
    }
}

#[tokio::test]
async fn freezes_exact_source_and_isolates_projects() {
    let pool = pool().await;
    let first = scope(Uuid::new_v4());
    let second = scope(Uuid::new_v4());
    let version = WorkflowVersion {
        entrypoint: "workflow.yaml".to_owned(),
        files: BTreeMap::from([("workflow.yaml".to_owned(), YAML.to_owned())]),
        workflow_dependencies: BTreeMap::new(),
    };
    let stored = super::super::versions::create(&pool, &first, &version)
        .await
        .unwrap();
    let definition = freeze(
        &pool,
        &first,
        Ulid(ulid::Ulid::new()),
        &intent(stored.id),
        &stored,
        "Explicit server title".to_owned(),
        principal(),
    )
    .await
    .unwrap();
    assert_eq!(definition.source, YAML);
    assert_eq!(definition.title, "Explicit server title");
    assert_eq!(definition.goal, "Ship the workflow");
    assert_eq!(definition.workflow_slug, "test-workflow");
    assert_eq!(definition.graph_name, "Test Workflow");
    assert_eq!(definition.node_count, 2);
    assert_eq!(definition.edge_count, 1);
    assert_eq!(definition.environment_id, "default");
    assert!(matches!(
        get(&pool, &second, definition.run_id).await,
        Err(DefinitionError::NotFound(_))
    ));
    let run_scope = crate::api_runs::Scope::new("org", first.project().to_string()).unwrap();
    let native = crate::api_runs::get(
        &pool,
        &run_scope,
        crate::api_runs::ulid_to_uuid(definition.run_id.0),
    )
    .await
    .unwrap();
    assert_eq!(
        native.id,
        crate::api_runs::ulid_to_uuid(definition.run_id.0)
    );
    assert_eq!(native.title, "Explicit server title");
    assert!(native.workflow.is_some());
    assert_eq!(native.settings["workflow_slug"], "test-workflow");
    assert_eq!(
        native.settings["workflow_version_id"],
        serde_json::Value::String(stored.id.to_string())
    );
    let context = native.context.clone().unwrap();
    assert_eq!(context["goal"], "Ship the workflow");
    assert_eq!(context["environment_id"], "default");
    assert_eq!(context["target"]["kind"], "none");
    let frozen = crate::api_runs::source(&pool, &run_scope, native.id)
        .await
        .unwrap();
    assert_eq!(frozen.source, YAML);
    let foreign_scope = crate::api_runs::Scope::new("org", second.project().to_string()).unwrap();
    assert!(matches!(
        crate::api_runs::get(&pool, &foreign_scope, native.id).await,
        Err(crate::api_runs::ApiRunError::NotFound)
    ));
    assert!(matches!(
        freeze(
            &pool,
            &first,
            definition.run_id,
            &intent(stored.id),
            &stored,
            "Explicit server title".to_owned(),
            principal(),
        )
        .await,
        Err(DefinitionError::AlreadyExists(_))
    ));
}

#[tokio::test]
async fn duplicate_definition_is_rejected_before_native_replay() {
    let pool = pool().await;
    let project = scope(Uuid::new_v4());
    let version = WorkflowVersion {
        entrypoint: "workflow.yaml".to_owned(),
        files: BTreeMap::from([("workflow.yaml".to_owned(), YAML.to_owned())]),
        workflow_dependencies: BTreeMap::new(),
    };
    let stored = super::super::versions::create(&pool, &project, &version)
        .await
        .unwrap();
    let run_id = Ulid(ulid::Ulid::new());
    let first = freeze(
        &pool,
        &project,
        run_id,
        &intent(stored.id),
        &stored,
        "Explicit server title".to_owned(),
        principal(),
    )
    .await
    .unwrap();
    let mut changed = intent(stored.id);
    changed.goal = Some("A different request".to_owned());
    assert!(matches!(
        freeze(
            &pool,
            &project,
            run_id,
            &changed,
            &stored,
            "Explicit server title".to_owned(),
            principal(),
        )
        .await,
        Err(DefinitionError::AlreadyExists(_))
    ));
    let run_scope = crate::api_runs::Scope::new("org", project.project().to_string()).unwrap();
    let native = crate::api_runs::get(
        &pool,
        &run_scope,
        crate::api_runs::ulid_to_uuid(first.run_id.0),
    )
    .await
    .unwrap();
    assert_eq!(native.context.unwrap()["goal"], "Ship the workflow");
}

#[tokio::test]
async fn invalid_native_workflow_does_not_persist_a_definition() {
    let pool = pool().await;
    let project = scope(Uuid::new_v4());
    let version = WorkflowVersion {
            entrypoint: "workflow.yaml".to_owned(),
            files: BTreeMap::from([(
                "workflow.yaml".to_owned(),
                "version: scarlett/v1\nname: Missing finish\nwhen:\n  manual: {}\nsteps:\n  - id: start\n    step: noop\n".to_owned(),
            )]),
            workflow_dependencies: BTreeMap::new(),
        };
    let stored = super::super::versions::create(&pool, &project, &version)
        .await
        .unwrap();
    let run_id = Ulid(ulid::Ulid::new());
    assert!(matches!(
        freeze(
            &pool,
            &project,
            run_id,
            &intent(stored.id),
            &stored,
            "Explicit server title".to_owned(),
            principal(),
        )
        .await,
        Err(DefinitionError::UnusableVersion(_, _))
    ));
    assert!(matches!(
        get(&pool, &project, run_id).await,
        Err(DefinitionError::NotFound(_))
    ));
}

#[tokio::test]
async fn catalogs_workflows_and_rejects_unknown_names() {
    let pool = pool().await;
    let project = scope(Uuid::new_v4());
    let version = WorkflowVersion {
        entrypoint: "workflow.yaml".to_owned(),
        files: BTreeMap::from([("workflow.yaml".to_owned(), YAML.to_owned())]),
        workflow_dependencies: BTreeMap::new(),
    };
    super::super::versions::create(&pool, &project, &version)
        .await
        .unwrap();
    let (items, has_more) = workflows(&pool, &project, 20, 0).await.unwrap();
    assert!(!has_more);
    assert!(items.iter().any(|item| item.name == "Test Workflow"
        && item.slug == "test-workflow"
        && item.filename == "workflow.yaml"
        && item.graph == YAML));
    assert_eq!(
        workflow(&pool, &project, "Test Workflow")
            .await
            .unwrap()
            .slug,
        "test-workflow"
    );
    assert!(matches!(
        workflow(&pool, &project, "does-not-exist").await,
        Err(DefinitionError::WorkflowNotFound(_))
    ));
}

#[test]
fn validates_titles_and_targets() {
    assert_eq!(
        normalize_title("  Explicit server title  ").unwrap(),
        "Explicit server title"
    );
    for title in ["   ", "First\nSecond", &"x".repeat(101)] {
        assert!(matches!(
            normalize_title(title),
            Err(DefinitionError::InvalidTitle)
        ));
    }
    let target = RunTarget::Git {
        repo: "fabro-sh/fabro".to_owned(),
        branch: "heads/main".to_owned(),
        tag: None,
        sha: None,
    };
    assert!(matches!(
        target.validate(),
        Err(DefinitionError::InvalidTarget)
    ));
    assert!(serde_json::from_str::<RunTarget>(r#"{"kind":"none","path":"/tmp"}"#).is_err());
    assert!(matches!(
        serde_json::from_str::<RunTarget>(r#"{"kind":"none"}"#).unwrap(),
        RunTarget::None {}
    ));
}

#[test]
fn prepares_graph_counts_and_default_environment() {
    let version = StoredVersion {
        id: WorkflowVersionId::from_bytes(b"test"),
        entrypoint: "workflow.yaml".to_owned(),
        name: "Test Workflow".to_owned(),
        slug: "test-workflow".to_owned(),
        canonical_bytes: serde_json::to_vec(&WorkflowVersion {
            entrypoint: "workflow.yaml".to_owned(),
            files: BTreeMap::from([("workflow.yaml".to_owned(), YAML.to_owned())]),
            workflow_dependencies: BTreeMap::new(),
        })
        .unwrap(),
        dependencies: BTreeMap::new(),
        created_at: 0,
    };
    let prepared = prepare(
        Ulid(ulid::Ulid::new()),
        &intent(version.id),
        &version,
        "Explicit server title".to_owned(),
        principal(),
    )
    .unwrap();
    assert_eq!(prepared.graph_name, "Test Workflow");
    assert_eq!(prepared.node_count, 2);
    assert_eq!(prepared.edge_count, 1);
    assert_eq!(prepared.environment_id, "default");
    assert_eq!(prepared.goal, "Ship the workflow");
    assert_eq!(prepared.source, YAML);
}

#[test]
fn status_and_principal_serialise_like_the_public_contract() {
    let principal = Principal::user(
        "https://issuer.example".to_owned(),
        "subject".to_owned(),
        "octocat".to_owned(),
        AuthMethod::Github,
    );
    let encoded = serde_json::to_value(&principal).unwrap();
    assert_eq!(encoded["kind"], "user");
    assert_eq!(encoded["identity"]["issuer"], "https://issuer.example");
    assert_eq!(encoded["auth_method"], "github");
    assert_eq!(
        serde_json::to_value(RunStatus::Failed {
            reason: FailureReason::WorkflowError,
        })
        .unwrap(),
        serde_json::json!({"kind": "failed", "reason": "workflow_error"})
    );
    assert_eq!(
        serde_json::to_value(RunStatus::Submitted).unwrap(),
        serde_json::json!({"kind": "submitted"})
    );
    assert_eq!(
        serde_json::to_value(RunSize::Xs).unwrap(),
        serde_json::json!("XS")
    );
    assert_eq!(
        serde_json::to_value(RunControlAction::Unpause).unwrap(),
        serde_json::json!("unpause")
    );
    assert_eq!(
        serde_json::to_value(Principal::System {
            system_kind: SystemActorKind::Engine,
        })
        .unwrap(),
        serde_json::json!({"kind": "system", "system_kind": "engine"})
    );
    assert_eq!(
        serde_json::to_value(RunTiming::new(100, 60, 40)).unwrap(),
        serde_json::json!({
            "wall_time_ms": 100,
            "inference_time_ms": 60,
            "tool_time_ms": 40,
            "active_time_ms": 100
        })
    );
}
