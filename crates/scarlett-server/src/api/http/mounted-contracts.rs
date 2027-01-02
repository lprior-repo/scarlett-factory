use super::observability_traces::delta_tests::{
    Fixture, fixture, router_for, router_without_local_store,
};
use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    http::{HeaderMap, Method, Request, StatusCode, header},
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt as _;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const MCP_TEST_PROJECT: &str = "a7100000-0000-4000-8000-000000000001";

fn mcp_credential_id(project: &str) -> TestResult<uuid::Uuid> {
    let project = uuid::Uuid::parse_str(project)?;
    let mut bytes = *project.as_bytes();
    bytes[0] ^= 0x5a;
    Ok(uuid::Uuid::from_bytes(bytes))
}

fn mcp_credential_token(project: &str) -> String {
    format!("mcp-contract-token-{project}")
}

async fn seed_mcp_credential(
    fx: &Fixture,
    project: &str,
    default_project_id: Option<uuid::Uuid>,
) -> TestResult<uuid::Uuid> {
    seed_mcp_identity_credential(fx, project, project, default_project_id).await
}

async fn seed_mcp_identity_credential(
    fx: &Fixture,
    identity: &str,
    project: &str,
    default_project_id: Option<uuid::Uuid>,
) -> TestResult<uuid::Uuid> {
    use super::contract::principal::{CredentialKind, CredentialStore, NewCredential};

    let id = mcp_credential_id(identity)?;
    let existing = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM scarlett_api_credentials WHERE id = $1)",
    )
    .bind(id)
    .fetch_one(&fx.pool)
    .await?;
    if existing {
        return Ok(id);
    }
    let projects = [uuid::Uuid::parse_str(project)?];
    let token = mcp_credential_token(identity);
    let now = jiff::Timestamp::now();
    CredentialStore::new(fx.pool.clone())
        .insert(NewCredential {
            id,
            token: &token,
            kind: CredentialKind::Token,
            org_id: "local",
            user_id: "local",
            project_ids: &projects,
            default_project_id,
            run_id: None,
            sandbox_inventory: false,
            run_tools: false,
            expires_at: now + jiff::Span::new().hours(1),
            created_at: now,
        })
        .await?;
    Ok(id)
}

fn with_mcp_credential(router: Router, project: &str) -> TestResult<Router> {
    let token =
        axum::http::HeaderValue::from_str(&format!("Bearer {}", mcp_credential_token(project)))?;
    Ok(router.layer(axum::middleware::map_request(
        move |mut request: Request<Body>| {
            let token = token.clone();
            async move {
                request.headers_mut().insert(header::AUTHORIZATION, token);
                request
            }
        },
    )))
}

async fn seed_mcp_project(fx: &Fixture, org_id: &str, project: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, $2, 'local', 'MCP contract project', now(), now()) \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(project)
    .bind(org_id)
    .execute(&fx.pool)
    .await?;
    Ok(())
}

async fn mcp_authenticated(fx: &Fixture, router: Router, project: &str) -> TestResult<Router> {
    seed_mcp_project(fx, "local", project).await?;
    seed_mcp_credential(fx, project, None).await?;
    with_mcp_credential(router, project)
}

fn mcp_identity(project: &str) -> TestResult<String> {
    Ok(format!("credential:{}", mcp_credential_id(project)?))
}

fn mcp_owner(project: &str) -> TestResult<String> {
    Ok(crate::units::builtin_mcp::tasks::hash(&mcp_identity(
        project,
    )?))
}

const MEMORY_TEST_ORG: &str = "mounted-memory-org";
const MEMORY_TEST_PROJECT: &str = "11111111-1111-1111-1111-111111111111";

async fn scope_memory_fixture_rows(
    axum::extract::State(pool): axum::extract::State<sqlx::PgPool>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    for table in [
        "scarlett_threads",
        "scarlett_messages",
        "scarlett_resources",
        "scarlett_observational_memory",
        "scarlett_thread_state",
    ] {
        sqlx::query(&format!(
            "UPDATE {table} SET org_id=$1, project_id=$2 WHERE org_id IS NULL OR project_id IS NULL"
        ))
        .bind(MEMORY_TEST_ORG)
        .bind(uuid::Uuid::parse_str(MEMORY_TEST_PROJECT).expect("valid test project id"))
        .execute(&pool)
        .await
        .expect("scoped memory fixture update");
    }
    next.run(request).await
}

async fn memory_router(fx: &Fixture) -> TestResult<Router> {
    Ok(router_for(fx)
        .await?
        .layer(axum::Extension(super::memory::scope_testing::principal(
            MEMORY_TEST_ORG,
            MEMORY_TEST_PROJECT,
        )))
        .layer(axum::middleware::from_fn_with_state(
            fx.pool.clone(),
            scope_memory_fixture_rows,
        )))
}

async fn stored_router(fx: &Fixture) -> TestResult<Router> {
    Ok(
        crate::units::stored_resources::test_support::mount(&fx.pool, router_for(fx).await?)
            .await?,
    )
}

const V1_PROJECT: &str = "00000000-0000-4000-8000-000000000001";

fn catalog_router(fx: &Fixture) -> Router {
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.native_features = true;
    storage.catalog_state = crate::catalog_environment::CatalogState::Uncredentialed;
    storage.pool = fx.pool.clone();
    let providers = std::sync::Arc::new(crate::units::CustomProviders::new(
        fx.pool.clone(),
        storage.sandbox_env_key.clone(),
        false,
    ));
    crate::units::test_app(storage).layer(axum::Extension(providers))
}

fn integration_router(fx: &Fixture, integrations: &'static [&'static str]) -> Router {
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    storage.integrations = integrations;
    storage.native_features = true;
    let (shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
    crate::units::router(
        storage,
        std::sync::Arc::default(),
        std::sync::Arc::new(tokio::sync::Notify::new()),
        crate::units::Original::Disabled,
        crate::units::DispatchRuntime::new(fx.pool.clone(), shutdown_rx),
    )
    .layer(axum::Extension(shutdown))
}

async fn raw(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, HeaderMap, Bytes)> {
    let project = if path.starts_with("/api/vector/") {
        Some("a1000000-0000-4000-8000-000000000001")
    } else if path.starts_with("/api/") {
        Some(V1_PROJECT)
    } else {
        None
    };
    raw_project(router, method, path, project, body).await
}

async fn raw_project(
    router: &Router,
    method: Method,
    path: &str,
    project: Option<&str>,
    body: Option<Value>,
) -> TestResult<(StatusCode, HeaderMap, Bytes)> {
    let host = if path == "/web/telemetry/activity" {
        "localhost:4111"
    } else {
        "localhost"
    };
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, host)
        .header(header::ORIGIN, format!("http://{host}"));
    if let Some(project) = project {
        builder = builder.header(super::observability_scope::PROJECT_HEADER, project);
    }
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&value)?)
        }
        None => Body::empty(),
    };
    let request = builder.body(body)?;
    let (parts, bytes) = timeout(Duration::from_secs(30), async {
        let (parts, body) = router.clone().oneshot(request).await?.into_parts();
        Ok::<_, Box<dyn std::error::Error>>((parts, to_bytes(body, 16 * 1024 * 1024).await?))
    })
    .await
    .map_err(|error| format!("{path}: request timed out: {error}"))??;
    Ok((parts.status, parts.headers, bytes))
}

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let (status, _, bytes) = raw(router, method, path, body).await?;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).map_err(|error| {
            format!(
                "{path} ({status}): {error}; {}",
                String::from_utf8_lossy(&bytes[..bytes.len().min(512)])
            )
        })?
    };
    Ok((status, body))
}

#[path = "mounted-contracts/agentbrowser.rs"]
mod agentbrowser;
#[path = "mounted-contracts/agentclone.rs"]
mod agentclone;
#[path = "mounted-contracts/agentidle.rs"]
mod agentidle;
#[path = "mounted-contracts/agentlifecycle.rs"]
mod agentlifecycle;
#[path = "mounted-contracts/agentmodels.rs"]
mod agentmodels;
#[path = "mounted-contracts/agentnetwork.rs"]
mod agentnetwork;
#[path = "mounted-contracts/agentobjective.rs"]
mod agentobjective;
#[path = "mounted-contracts/agentstreamformats.rs"]
mod agentstreamformats;
#[path = "mounted-contracts/agenttasktools.rs"]
mod agenttasktools;
#[path = "mounted-contracts/agentvoice.rs"]
mod agentvoice;
#[path = "../contract/agent_api/voice-tests.rs"]
mod agentvoiceparity;
#[path = "mounted-contracts/agent-live-voice.rs"]
mod agent_live_voice;
#[path = "mounted-contracts/agentworkflowmanagement.rs"]
mod agentworkflowmanagement;
#[path = "mounted-contracts/apidiscovery.rs"]
mod apidiscovery;
#[path = "mounted-contracts/authpolicies.rs"]
mod authpolicies;
#[path = "mounted-contracts/authsurface.rs"]
mod authsurface;
#[path = "mounted-contracts/browserreads.rs"]
mod browserreads;
#[path = "mounted-contracts/browserstream.rs"]
mod browserstream;
#[path = "mounted-contracts/controllergoals.rs"]
mod controllergoals;
#[path = "mounted-contracts/controllergrants.rs"]
mod controllergrants;
#[path = "mounted-contracts/controllernotifications.rs"]
mod controllernotifications;
#[path = "mounted-contracts/controllerresources.rs"]
mod controllerresources;
#[path = "mounted-contracts/controllersettings.rs"]
mod controllersettings;
#[path = "mounted-contracts/controllerthreads.rs"]
mod controllerthreads;
#[path = "mounted-contracts/directinbox.rs"]
mod directinbox;
#[path = "mounted-contracts/documentchunking.rs"]
mod documentchunking;
#[path = "mounted-contracts/editorregistries.rs"]
mod editorregistries;
#[path = "mounted-contracts/editorsettings.rs"]
mod editorsettings;
#[path = "mounted-contracts/enhanceprompt.rs"]
mod enhanceprompt;
#[path = "mounted-contracts/globaltools.rs"]
mod globaltools;
#[path = "mounted-contracts/tool_catalog.rs"]
mod tool_catalog;
#[path = "mounted-contracts/logs.rs"]
mod logs;
#[path = "mounted-contracts/mcpbuiltin.rs"]
mod mcpbuiltin;
#[path = "mounted-contracts/mcpdiscovery.rs"]
mod mcpdiscovery;
#[path = "mounted-contracts/mcpevents.rs"]
mod mcpevents;
#[path = "mounted-contracts/mcptasks.rs"]
mod mcptasks;
#[path = "mounted-contracts/mcptools.rs"]
mod mcptools;
#[path = "mounted-contracts/memory_catalogue.rs"]
mod memory_catalogue;
#[path = "mounted-contracts/memory_contract.rs"]
mod memory_contract;
#[path = "mounted-contracts/memoryclone.rs"]
mod memoryclone;
#[path = "mounted-contracts/memorymessages.rs"]
mod memorymessages;
#[path = "mounted-contracts/memoryobservation.rs"]
mod memoryobservation;
#[path = "mounted-contracts/memoryreview.rs"]
mod memoryreview;
#[path = "mounted-contracts/memorythreads.rs"]
mod memorythreads;
#[path = "mounted-contracts/memoryworking.rs"]
mod memoryworking;
#[path = "mounted-contracts/modeldiscovery.rs"]
mod modeldiscovery;
#[path = "mounted-contracts/observabilitydisabled.rs"]
mod observabilitydisabled;
#[path = "mounted-contracts/processors.rs"]
mod processors;
#[path = "mounted-contracts/providerwrites.rs"]
mod providerwrites;
#[path = "mounted-contracts/storedagentextras.rs"]
mod storedagentextras;
#[path = "mounted-contracts/storedagentremoval.rs"]
mod storedagentremoval;
#[path = "mounted-contracts/storedagentversions.rs"]
mod storedagentversions;
#[path = "mounted-contracts/storedmcp.rs"]
mod storedmcp;
#[path = "mounted-contracts/storedmcpdetail.rs"]
mod storedmcpdetail;
#[path = "mounted-contracts/storedmcpversions.rs"]
mod storedmcpversions;
#[path = "mounted-contracts/storedprompt.rs"]
mod storedprompt;
#[path = "mounted-contracts/storedpromptversions.rs"]
mod storedpromptversions;
#[path = "mounted-contracts/storedscorer.rs"]
mod storedscorer;
#[path = "mounted-contracts/storedscorerversions.rs"]
mod storedscorerversions;
#[path = "mounted-contracts/storedskills.rs"]
mod storedskills;
#[path = "mounted-contracts/storedworkflows.rs"]
mod storedworkflows;
#[path = "mounted-contracts/storedworkspaces.rs"]
mod storedworkspaces;
#[path = "mounted-contracts/workflowbuilder.rs"]
mod workflowbuilder;
#[path = "mounted-contracts/workflowcatalog.rs"]
mod workflowcatalog;
#[path = "mounted-contracts/workflowdynamicrun.rs"]
mod workflowdynamicrun;
#[path = "mounted-contracts/workflowpreflight.rs"]
mod workflowpreflight;
#[path = "mounted-contracts/workflowremote.rs"]
mod workflowremote;
#[path = "mounted-contracts/workflowrestart.rs"]
mod workflowrestart;

#[path = "mounted-contracts/agentreads.rs"]
mod agentreads;
#[path = "mounted-contracts/agentresource.rs"]
mod agentresource;
#[path = "mounted-contracts/apishapes.rs"]
mod apishapes;
#[path = "mounted-contracts/boardlifecycle.rs"]
mod boardlifecycle;
#[path = "mounted-contracts/builderactions.rs"]
mod builderactions;
#[path = "mounted-contracts/builder_editor_stream.rs"]
mod builder_editor_stream;
#[path = "mounted-contracts/vault_submission.rs"]
mod vault_submission;
#[path = "mounted-contracts/builderdiscover.rs"]
mod builderdiscover;
#[path = "mounted-contracts/controllerrun.rs"]
mod controllerrun;
#[path = "mounted-contracts/controllerstate.rs"]
mod controllerstate;
#[path = "mounted-contracts/clarity.rs"]
mod clarity;
#[path = "mounted-contracts/costreads.rs"]
mod costreads;
#[path = "mounted-contracts/datasetgenerate.rs"]
mod datasetgenerate;
#[path = "mounted-contracts/datasetlife.rs"]
mod datasetlife;
#[path = "mounted-contracts/decisionactions.rs"]
mod decisionactions;
#[path = "mounted-contracts/environmentbuild.rs"]
mod environmentbuild;
#[path = "mounted-contracts/experimentedits.rs"]
mod experimentedits;
#[path = "mounted-contracts/experimentlists.rs"]
mod experimentlists;
#[path = "mounted-contracts/githubactions.rs"]
mod githubactions;
#[path = "mounted-contracts/githubdelivery.rs"]
mod githubdelivery;
#[path = "mounted-contracts/githubreads.rs"]
mod githubreads;
#[path = "mounted-contracts/gitlabconfigured.rs"]
mod gitlabconfigured;
#[path = "mounted-contracts/globalworkflow.rs"]
mod globalworkflow;
#[path = "mounted-contracts/intakecatalog.rs"]
mod intakecatalog;
#[path = "mounted-contracts/intakepreview.rs"]
mod intakepreview;
#[path = "mounted-contracts/observerprefs.rs"]
mod observerprefs;
#[path = "mounted-contracts/pgvector.rs"]
mod pgvector;
#[path = "mounted-contracts/platformstatus.rs"]
mod platformstatus;
#[path = "mounted-contracts/projectcrud.rs"]
mod projectcrud;
#[path = "mounted-contracts/projectintake.rs"]
mod projectintake;
#[path = "mounted-contracts/projectsignals.rs"]
mod projectsignals;
#[path = "mounted-contracts/lane_capacity.rs"]
mod lane_capacity;
#[path = "mounted-contracts/projectskills.rs"]
mod projectskills;
#[path = "mounted-contracts/projectsources.rs"]
mod projectsources;
#[path = "mounted-contracts/providerauthui.rs"]
mod providerauthui;
#[path = "mounted-contracts/providerchild.rs"]
mod providerchild;
#[path = "mounted-contracts/providermodels.rs"]
mod providermodels;
#[path = "mounted-contracts/responsestore.rs"]
mod responsestore;
#[path = "mounted-contracts/sandboxvars.rs"]
mod sandboxvars;
#[path = "mounted-contracts/servicediscovery.rs"]
mod servicediscovery;
#[path = "mounted-contracts/sessionedits.rs"]
mod sessionedits;
#[path = "mounted-contracts/sessionflows.rs"]
mod sessionflows;
#[path = "mounted-contracts/skillcatalog.rs"]
mod skillcatalog;
#[path = "mounted-contracts/sourcesessions.rs"]
mod sourcesessions;
#[path = "mounted-contracts/storedschedule.rs"]
mod storedschedule;
#[path = "mounted-contracts/schedule_agents.rs"]
mod schedule_agents;
#[path = "mounted-contracts/schedule_workflows.rs"]
mod schedule_workflows;
#[path = "mounted-contracts/upgradedrows.rs"]
mod upgradedrows;
#[path = "mounted-contracts/voiceroutes.rs"]
mod voiceroutes;
#[path = "mounted-contracts/workflowcontrol.rs"]
mod workflowcontrol;
#[path = "mounted-contracts/workflowevents.rs"]
mod workflowevents;
use providerchild::run_with_provider;
#[path = "mounted-contracts/datasetmodel.rs"]
mod datasetmodel;
#[path = "mounted-contracts/manualrunstart.rs"]
mod manualrunstart;
#[path = "mounted-contracts/signedaccess.rs"]
mod signedaccess;
#[path = "mounted-contracts/providerprobe.rs"]
mod providerprobe;
#[path = "mounted-contracts/workflowhistory.rs"]
mod workflowhistory;
#[path = "mounted-contracts/workpanels.rs"]
mod workpanels;
#[path = "mounted-contracts/workspacefiles.rs"]
mod workspacefiles;

#[path = "mounted-contracts/retired.rs"]
mod retired;

#[path = "mounted-contracts/httpsecurity.rs"]
mod httpsecurity;
#[path = "mounted-contracts/run_apimodels.rs"]
mod run_apimodels;
#[path = "mounted-contracts/run_artifacts.rs"]
mod run_artifacts;
