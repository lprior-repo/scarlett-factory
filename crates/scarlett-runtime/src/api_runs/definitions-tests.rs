use super::*;
use crate::api_runs::versions::WorkflowVersion;
use crate::api_runs::{ApiRunError, PgRunDefinitions, Scope};
use uuid::Uuid;

// `set` lowers to a noop node whose config is the wrapped expression
// `${{ <value> }}`. A bare `hello` would be parsed as an identifier, which
// the expression validator rejects; quote it so the value is a string
// literal and the two-node set/finish graph stays valid.
const YAML: &str = "version: scarlett/v1\nname: Test Workflow\nwhen:\n  manual: {}\nsteps:\n  - id: start\n    set:\n      output: result\n      value: \"'hello'\"\n  - id: finish\n    needs: [start]\n    finish:\n      result: $result\n";

fn scope(project: Uuid) -> ProjectScope {
    ProjectScope::new("org", project)
}

static MIGRATION: tokio::sync::Mutex<bool> = tokio::sync::Mutex::const_new(false);

async fn pool() -> PgPool {
    pool_with(8).await
}

async fn pool_with(connections: u32) -> PgPool {
    let url = std::env::var("SCARLETT_PG_TEST_URL").expect("SCARLETT_PG_TEST_URL is required");
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(connections)
        .connect(&url)
        .await
        .unwrap();
    let mut migrated = MIGRATION.lock().await;
    if !*migrated {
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
        sqlx::raw_sql(include_str!("../../../../migrations/0537-run-definition-models.sql"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!(
            "../../../../migrations/0456-run-admission.sql"
        ))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::raw_sql(include_str!("../../../../migrations/0130-api-blobs.sql"))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::raw_sql(include_str!(
            "../../../../migrations/0255-api-run-changes.sql"
        ))
        .execute(&pool)
        .await
        .unwrap();
        sqlx::raw_sql(include_str!(
            "../../../../migrations/0486-fb07-capture-coverage.sql"
        ))
        .execute(&pool)
        .await
        .unwrap();
        *migrated = true;
    }
    drop(migrated);
    pool
}

fn intent(version: WorkflowVersionId) -> RunIntent {
    RunIntent {
        workflow_version_id: version,
        target: RunTarget::None {},
        args: RunIntentArgs::default(),
        environment_id: None,
        manifest_settings: None,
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
    let mut request = intent(stored.id);
    request.target = RunTarget::Git {
        repo: "example/service".to_owned(),
        branch: "main".to_owned(),
        tag: None,
        sha: Some("a".repeat(40)),
    };
    let definition = freeze(
        &pool,
        &first,
        Ulid(ulid::Ulid::new()),
        &request,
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
    assert_eq!(native.settings["title"], "Explicit server title");
    assert_eq!(native.settings["target"]["kind"], "git");
    assert_eq!(native.settings["target"]["repo"], "example/service");
    assert_eq!(native.settings["target"]["branch"], "main");
    assert_eq!(native.settings["target"]["sha"], "a".repeat(40));
    assert_eq!(
        native.settings["workflow_version_id"],
        serde_json::Value::String(stored.id.to_string())
    );
    let context = native.context.clone().unwrap();
    assert_eq!(context["goal"], "Ship the workflow");
    assert_eq!(context["environment_id"], "default");
    assert_eq!(context["target"]["kind"], "git");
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
async fn admitted_workflow_drops_disabled_pull_request_and_keeps_goal_absent() {
    let pool = pool().await;
    let project = scope(Uuid::new_v4());
    let source = "name: No goal\npull_request:\n  enabled: false\nfinish: done\nnodes:\n  done:\n    step: noop\n    config: {}\n";
    let workflow = WorkflowVersion {
        entrypoint: "workflow.yaml".to_owned(),
        files: BTreeMap::from([("workflow.yaml".to_owned(), source.to_owned())]),
        workflow_dependencies: BTreeMap::new(),
    };
    let version = super::super::versions::create(&pool, &project, &workflow).await.unwrap();
    let mut request = intent(version.id);
    request.goal = None;
    let definition = freeze(&pool, &project, Ulid(ulid::Ulid::new()), &request, &version,
        "No goal".to_owned(), principal()).await.unwrap();
    let scope = crate::api_runs::Scope::new("org", project.project().to_string()).unwrap();
    let run = crate::api_runs::get(&pool, &scope, crate::api_runs::ulid_to_uuid(definition.run_id.0)).await.unwrap();
    let context = run.context.unwrap();
    assert!(context["goal"].is_null());
    assert!(context["pull_request"].is_null());
    let enabled_source = source.replace("enabled: false", "enabled: true").replace("name: No goal", "name: With goal\ngoal: Ship it");
    let enabled = WorkflowVersion {
        entrypoint: "workflow.yaml".to_owned(),
        files: BTreeMap::from([("workflow.yaml".to_owned(), enabled_source)]),
        workflow_dependencies: BTreeMap::new(),
    };
    let version = super::super::versions::create(&pool, &project, &enabled).await.unwrap();
    let mut request = intent(version.id);
    request.goal = None;
    let definition = freeze(&pool, &project, Ulid(ulid::Ulid::new()), &request, &version,
        "With goal".to_owned(), principal()).await.unwrap();
    let run = crate::api_runs::get(&pool, &scope, crate::api_runs::ulid_to_uuid(definition.run_id.0)).await.unwrap();
    let context = run.context.unwrap();
    assert_eq!(context["goal"], "Ship it");
    assert_eq!(context["pull_request"]["enabled"], true);
}

#[tokio::test]
async fn prepared_run_admits_with_the_callers_transaction() {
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
    let prepared = prepare_run(intent(stored.id), &stored).unwrap();
    let run_id = prepared.run_id();
    let mut transaction = pool.begin().await.unwrap();
    let created = create_prepared_run_in(&mut transaction, &project, prepared, principal())
        .await
        .unwrap();
    assert_eq!(created.id, run_id);
    transaction.rollback().await.unwrap();
    assert!(matches!(
        get(&pool, &project, run_id).await,
        Err(DefinitionError::NotFound(_))
    ));

    let prepared = prepare_run(intent(stored.id), &stored).unwrap();
    let committed_id = prepared.run_id();
    let mut transaction = pool.begin().await.unwrap();
    create_prepared_run_in(&mut transaction, &project, prepared, principal())
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    let native_scope = crate::api_runs::Scope::new("org", project.project().to_string()).unwrap();
    let native = crate::api_runs::get(
        &pool,
        &native_scope,
        crate::api_runs::ulid_to_uuid(committed_id.0),
    )
    .await
    .unwrap();
    assert_eq!(native.id, crate::api_runs::ulid_to_uuid(committed_id.0));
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
async fn admission_rejects_altered_frozen_workflow_before_run_creation() {
    let pool = pool().await;
    let project = scope(Uuid::new_v4());
    let mut stored = version(&pool, &project).await;
    let run_id = Ulid(ulid::Ulid::new());
    let mut workflow: WorkflowVersion = serde_json::from_slice(&stored.canonical_bytes).unwrap();
    workflow.files.insert("workflow.yaml".to_owned(), YAML.replace("hello", "changed"));
    stored.canonical_bytes = serde_json::to_vec(&workflow).unwrap();
    assert!(matches!(
        freeze(&pool, &project, run_id, &intent(stored.id), &stored, "title".to_owned(), principal()).await,
        Err(DefinitionError::UnusableVersion(_, _))
    ));
    assert!(matches!(get(&pool, &project, run_id).await, Err(DefinitionError::NotFound(_))));
}

fn principal() -> Principal {
    Principal::user(
        "https://issuer.example".to_owned(),
        "subject".to_owned(),
        "octocat".to_owned(),
        AuthMethod::Github,
    )
}

async fn version(pool: &PgPool, project: &ProjectScope) -> StoredVersion {
    super::super::versions::create(
        pool,
        project,
        &WorkflowVersion {
            entrypoint: "workflow.yaml".to_owned(),
            files: BTreeMap::from([("workflow.yaml".to_owned(), YAML.to_owned())]),
            workflow_dependencies: BTreeMap::new(),
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn recovers_a_native_run_after_metadata_creation_is_interrupted() {
    let pool = pool().await;
    let project = scope(Uuid::new_v4());
    let stored = version(&pool, &project).await;
    let run_id = Ulid(ulid::Ulid::new());
    let request = intent(stored.id);
    let definition = prepare(
        run_id,
        &request,
        &stored,
        "Explicit server title".to_owned(),
    )
    .unwrap();
    let digest = super::super::definitions_pg::digest_of(&definition, &request);
    store_definition(
        &mut pool.acquire().await.unwrap(),
        &project,
        &definition,
        &principal(),
        &digest,
    )
    .await
    .unwrap();
    assert!(matches!(
        get(&pool, &project, run_id).await,
        Err(DefinitionError::NotFound(_))
    ));
    let run_scope = Scope::new("org", project.project().to_string()).unwrap();
    super::super::start(
        &pool,
        &run_scope,
        super::super::definitions_pg::start_of(&definition, &request),
    )
    .await
    .unwrap();
    let recovered = freeze(
        &pool,
        &project,
        run_id,
        &request,
        &stored,
        "Explicit server title".to_owned(),
        principal(),
    )
    .await
    .unwrap();
    assert_eq!(recovered.run_id, run_id);
    let runs = PgRunDefinitions::new(pool.clone())
        .runs(project.clone(), "test-workflow".to_owned(), 20, 0)
        .await
        .unwrap();
    assert_eq!(runs.0.len(), 1);
    assert_eq!(runs.0[0].id, run_id);
}

#[tokio::test]
async fn retries_replace_only_unstarted_pending_metadata() {
    let pool = pool().await;
    let project = scope(Uuid::new_v4());
    let stored = version(&pool, &project).await;
    let run_id = Ulid(ulid::Ulid::new());
    let first = intent(stored.id);
    let definition = prepare(run_id, &first, &stored, "First title".to_owned()).unwrap();
    let digest = super::super::definitions_pg::digest_of(&definition, &first);
    store_definition(
        &mut pool.acquire().await.unwrap(),
        &project,
        &definition,
        &principal(),
        &digest,
    )
    .await
    .unwrap();
    let second = RunIntent {
        goal: Some("Replacement request".to_owned()),
        ..first
    };
    let replacement = freeze(
        &pool,
        &project,
        run_id,
        &second,
        &stored,
        "Replacement title".to_owned(),
        principal(),
    )
    .await
    .unwrap();
    assert_eq!(replacement.title, "Replacement title");
    assert_eq!(replacement.goal, "Replacement request");
    assert!(matches!(
        freeze(
            &pool,
            &project,
            run_id,
            &second,
            &stored,
            "Changed completed title".to_owned(),
            principal(),
        )
        .await,
        Err(DefinitionError::AlreadyExists(_))
    ));
    assert_eq!(
        get(&pool, &project, run_id).await.unwrap().title,
        "Replacement title"
    );
}

#[tokio::test]
async fn metadata_failure_happens_before_native_creation() {
    let pool = pool().await;
    let project = scope(Uuid::new_v4());
    let stored = version(&pool, &project).await;
    let run_id = Ulid(ulid::Ulid::new());
    let request = intent(stored.id);
    let mut definition = prepare(
        run_id,
        &request,
        &stored,
        "Explicit server title".to_owned(),
    )
    .unwrap();
    definition.workflow_version_id = WorkflowVersionId::from_bytes(b"missing-version");
    assert!(matches!(
        super::super::definitions_pg::start_native_run(
            &pool,
            &project,
            &definition,
            &request,
            &principal(),
        )
        .await,
        Err(DefinitionError::Database(_))
    ));
    let run_scope = Scope::new("org", project.project().to_string()).unwrap();
    assert!(matches!(
        super::super::get(&pool, &run_scope, super::super::ulid_to_uuid(run_id.0)).await,
        Err(ApiRunError::NotFound)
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
        repo: "example-org/engine".to_owned(),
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
    )
    .unwrap();
    assert_eq!(prepared.graph_name, "Test Workflow");
    assert_eq!(prepared.node_count, 2);
    assert_eq!(prepared.edge_count, 1);
    assert_eq!(prepared.environment_id, "default");
    assert_eq!(prepared.goal, "Ship the workflow");
    assert_eq!(prepared.source, YAML);
    let mut without_goal = intent(version.id);
    without_goal.goal = None;
    let no_goal = prepare(
        Ulid(ulid::Ulid::new()),
        &without_goal,
        &version,
        "Untitled".to_owned(),
    ).unwrap();
    let start = super::super::definitions_pg::start_of(&no_goal, &without_goal);
    assert!(start.context["goal"].is_null());
    let start = super::super::definitions_pg::start_of(&prepared, &intent(version.id));
    assert_eq!(start.context["goal"], "Ship the workflow");
    let mut self_parent = intent(version.id);
    self_parent.parent_id = Some(prepared.run_id);
    assert!(matches!(
        prepare(
            prepared.run_id,
            &self_parent,
            &version,
            "Explicit server title".to_owned(),
        ),
        Err(DefinitionError::InvalidParent(detail))
            if detail == "A run cannot be its own parent."
    ));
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

#[tokio::test]
async fn a_single_connection_pool_still_creates_a_run() {
    let pool = pool_with(1).await;
    let project = scope(Uuid::new_v4());
    let stored = version(&pool, &project).await;
    let run_id = Ulid(ulid::Ulid::new());
    let request = intent(stored.id);
    let created = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        freeze(
            &pool,
            &project,
            run_id,
            &request,
            &stored,
            "Explicit server title".to_owned(),
            principal(),
        ),
    )
    .await
    .expect("run creation deadlocked on a single connection")
    .unwrap();
    assert_eq!(created.run_id, run_id);
    assert_eq!(get(&pool, &project, run_id).await.unwrap().run_id, run_id);
}

#[tokio::test]
async fn ten_simultaneous_requests_finish_on_two_connections() {
    let pool = pool_with(2).await;
    let project = scope(Uuid::new_v4());
    let stored = version(&pool, &project).await;
    let run_id = Ulid(ulid::Ulid::new());
    let requests = (0..10).map(|_| {
        let pool = pool.clone();
        let project = project.clone();
        let stored = stored.clone();
        async move {
            let request = intent(stored.id);
            freeze(
                &pool,
                &project,
                run_id,
                &request,
                &stored,
                "Explicit server title".to_owned(),
                principal(),
            )
            .await
        }
    });
    let results = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        futures::future::join_all(requests),
    )
    .await
    .expect("simultaneous run creation deadlocked on two connections");
    for result in results {
        assert_eq!(result.unwrap().run_id, run_id);
    }
    let definitions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_api_run_definitions
         WHERE org = $1 AND project_id = $2",
    )
    .bind(project.org())
    .bind(project.project())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(definitions, 1);
    let native: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_api_runs
         WHERE org = $1 AND project_id = $2",
    )
    .bind(project.org())
    .bind(project.project().to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(native, 1);
}

#[tokio::test]
async fn a_crash_at_each_admission_step_leaves_nothing() {
    let pool = pool().await;
    let project = scope(Uuid::new_v4());
    let stored = version(&pool, &project).await;
    let run_scope = Scope::new("org", project.project().to_string()).unwrap();
    for step in 1..=3 {
        let run_id = Ulid(ulid::Ulid::new());
        let request = intent(stored.id);
        let definition = prepare(
            run_id,
            &request,
            &stored,
            "Explicit server title".to_owned(),
        )
        .unwrap();
        let digest = super::super::definitions_pg::digest_of(&definition, &request);
        let mut transaction = pool.begin().await.unwrap();
        store_definition(
            &mut transaction,
            &project,
            &definition,
            &principal(),
            &digest,
        )
        .await
        .unwrap();
        if step >= 2 {
            crate::api_runs::accept_in(
                &mut transaction,
                &run_scope,
                super::super::definitions_pg::start_of(&definition, &request),
                Some(&principal()),
            )
            .await
            .unwrap();
        }
        if step >= 3 {
            sqlx::query(
                "UPDATE public.scarlett_api_run_definitions
                 SET started_at = now(), native_run_id = $3
                 WHERE org = $1 AND project_id = $2 AND run_id = $4",
            )
            .bind(project.org())
            .bind(project.project())
            .bind(super::super::ulid_to_uuid(run_id.0))
            .bind(run_id.to_string())
            .execute(&mut *transaction)
            .await
            .unwrap();
        }
        transaction.rollback().await.unwrap();
        assert!(
            matches!(
                get(&pool, &project, run_id).await,
                Err(DefinitionError::NotFound(_))
            ),
            "step {step} left definition metadata behind"
        );
        assert!(
            matches!(
                super::super::get(&pool, &run_scope, super::super::ulid_to_uuid(run_id.0)).await,
                Err(ApiRunError::NotFound)
            ),
            "step {step} left a native run behind"
        );
    }
}

fn pending_definition(
    stored: &StoredVersion,
    title: &str,
) -> (PreparedDefinition, RunIntent, [u8; 32]) {
    let request = intent(stored.id);
    let definition = prepare(Ulid(ulid::Ulid::new()), &request, stored, title.to_owned()).unwrap();
    let digest = super::super::definitions_pg::digest_of(&definition, &request);
    (definition, request, digest)
}

async fn store_pending(
    pool: &PgPool,
    project: &ProjectScope,
    definition: &PreparedDefinition,
    request: &RunIntent,
) {
    let digest = super::super::definitions_pg::digest_of(definition, request);
    store_definition(
        &mut pool.acquire().await.unwrap(),
        project,
        definition,
        &principal(),
        &digest,
    )
    .await
    .unwrap();
}

async fn store_interrupted(
    pool: &PgPool,
    project: &ProjectScope,
    definition: &PreparedDefinition,
    request: &RunIntent,
    native_request: &RunIntent,
) {
    let digest = super::super::definitions_pg::digest_of(definition, request);
    let run_scope = Scope::new(project.org(), project.project().to_string()).unwrap();
    let mut transaction = pool.begin().await.unwrap();
    store_definition(&mut transaction, project, definition, &principal(), &digest)
        .await
        .unwrap();
    crate::api_runs::accept_in(
        &mut transaction,
        &run_scope,
        super::super::definitions_pg::start_of(definition, native_request),
        Some(&principal()),
    )
    .await
    .unwrap();
    transaction.commit().await.unwrap();
}

async fn definition_row(
    pool: &PgPool,
    project: &ProjectScope,
    run_id: Ulid,
) -> Option<(Option<Uuid>, bool, Option<Vec<u8>>)> {
    sqlx::query_as(
        "SELECT native_run_id, started_at IS NOT NULL AS started, request_digest
         FROM public.scarlett_api_run_definitions
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project())
    .bind(run_id.to_string())
    .fetch_optional(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn startup_reconciliation_preserves_native_runs_and_grace_period_orphans() {
    let pool = pool().await;
    let org = format!("reconcile-{}", Uuid::new_v4());
    let project = ProjectScope::new(org.as_str(), Uuid::new_v4());
    let stored = version(&pool, &project).await;

    let (null_definition, null_request, null_digest) = pending_definition(&stored, "Null digest");
    store_interrupted(
        &pool,
        &project,
        &null_definition,
        &null_request,
        &null_request,
    )
    .await;
    sqlx::query(
        "UPDATE public.scarlett_api_run_definitions SET request_digest = NULL
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project())
    .bind(null_definition.run_id.to_string())
    .execute(&pool)
    .await
    .unwrap();

    let (mismatch_definition, mismatch_request, mismatch_digest) =
        pending_definition(&stored, "Mismatched digest");
    let mut native_request = mismatch_request.clone();
    native_request.goal = Some("Changed native request".to_owned());
    let native_mismatch_digest =
        super::super::definitions_pg::digest_of(&mismatch_definition, &native_request);
    assert_ne!(mismatch_digest, native_mismatch_digest);
    store_interrupted(
        &pool,
        &project,
        &mismatch_definition,
        &mismatch_request,
        &native_request,
    )
    .await;

    let (live_definition, live_request, live_digest) =
        pending_definition(&stored, "Matching digest");
    store_interrupted(
        &pool,
        &project,
        &live_definition,
        &live_request,
        &live_request,
    )
    .await;

    let (young_definition, young_request, young_digest) =
        pending_definition(&stored, "Young orphan");
    store_pending(&pool, &project, &young_definition, &young_request).await;
    let (old_definition, old_request, _) = pending_definition(&stored, "Old orphan");
    store_pending(&pool, &project, &old_definition, &old_request).await;
    sqlx::query(
        "UPDATE public.scarlett_api_run_definitions
         SET created_at = now() - interval '2 hours'
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project())
    .bind(old_definition.run_id.to_string())
    .execute(&pool)
    .await
    .unwrap();

    let resolved = super::super::definitions_pg::reconcile_scoped(&pool, Some(org.as_str()))
        .await
        .unwrap();
    assert_eq!(resolved, 4);

    let (native_id, started, digest) = definition_row(&pool, &project, null_definition.run_id)
        .await
        .unwrap();
    assert_eq!(
        native_id,
        Some(super::super::ulid_to_uuid(null_definition.run_id.0))
    );
    assert!(started);
    assert_eq!(digest.as_deref(), Some(null_digest.as_slice()));
    assert_eq!(
        get(&pool, &project, null_definition.run_id)
            .await
            .unwrap()
            .run_id,
        null_definition.run_id
    );

    let (native_id, started, digest) = definition_row(&pool, &project, mismatch_definition.run_id)
        .await
        .unwrap();
    assert_eq!(
        native_id,
        Some(super::super::ulid_to_uuid(mismatch_definition.run_id.0))
    );
    assert!(started);
    assert_eq!(digest.as_deref(), Some(mismatch_digest.as_slice()));
    assert!(matches!(
        get(&pool, &project, mismatch_definition.run_id).await,
        Err(DefinitionError::NotFound(_))
    ));
    let run_scope = Scope::new(project.org(), project.project().to_string()).unwrap();
    let native = super::super::get(
        &pool,
        &run_scope,
        super::super::ulid_to_uuid(mismatch_definition.run_id.0),
    )
    .await
    .unwrap();
    assert_eq!(native.context.unwrap()["goal"], "Changed native request");
    let stored_native_digest: Vec<u8> = sqlx::query_scalar(
        "SELECT request_digest FROM public.scarlett_api_runs
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(project.org())
    .bind(project.project().to_string())
    .bind(super::super::ulid_to_uuid(mismatch_definition.run_id.0))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored_native_digest, native_mismatch_digest);

    let (native_id, started, digest) = definition_row(&pool, &project, live_definition.run_id)
        .await
        .unwrap();
    assert_eq!(
        native_id,
        Some(super::super::ulid_to_uuid(live_definition.run_id.0))
    );
    assert!(started);
    assert_eq!(digest.as_deref(), Some(live_digest.as_slice()));
    assert_eq!(
        get(&pool, &project, live_definition.run_id)
            .await
            .unwrap()
            .run_id,
        live_definition.run_id
    );

    let (native_id, started, digest) = definition_row(&pool, &project, young_definition.run_id)
        .await
        .unwrap();
    assert_eq!(native_id, None);
    assert!(!started);
    assert_eq!(digest.as_deref(), Some(young_digest.as_slice()));
    assert!(
        definition_row(&pool, &project, old_definition.run_id)
            .await
            .is_none()
    );
    assert_eq!(
        super::super::definitions_pg::reconcile_scoped(&pool, Some(org.as_str()))
            .await
            .unwrap(),
        0
    );
}

include!("definitions-reconcile-extra-tests.rs");
