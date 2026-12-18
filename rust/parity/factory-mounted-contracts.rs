use super::observability_traces::delta_tests::{fixture, router_for};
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

async fn raw(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, HeaderMap, Bytes)> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost");
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&value)?)
        }
        None => Body::empty(),
    };
    let request = builder.body(body)?;
    let (parts, bytes) = timeout(Duration::from_secs(10), async {
        let (parts, body) = router.clone().oneshot(request).await?.into_parts();
        Ok::<_, Box<dyn std::error::Error>>((parts, to_bytes(body, 16 * 1024 * 1024).await?))
    })
    .await??;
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

#[path = "factory-mounted-contracts/agentabort.rs"]
mod agentabort;
#[path = "factory-mounted-contracts/agentapproval.rs"]
mod agentapproval;
#[path = "factory-mounted-contracts/agentbrowser.rs"]
mod agentbrowser;
#[path = "factory-mounted-contracts/agentcards.rs"]
mod agentcards;
#[path = "factory-mounted-contracts/agentclone.rs"]
mod agentclone;
#[path = "factory-mounted-contracts/agentidle.rs"]
mod agentidle;
#[path = "factory-mounted-contracts/agentlifecycle.rs"]
mod agentlifecycle;
#[path = "factory-mounted-contracts/agentmodels.rs"]
mod agentmodels;
#[path = "factory-mounted-contracts/agentnetwork.rs"]
mod agentnetwork;
#[path = "factory-mounted-contracts/agentobjective.rs"]
mod agentobjective;
#[path = "factory-mounted-contracts/agentstreamformats.rs"]
mod agentstreamformats;
#[path = "factory-mounted-contracts/agentvoice.rs"]
mod agentvoice;
#[path = "factory-mounted-contracts/agentworkflowmanagement.rs"]
mod agentworkflowmanagement;
#[path = "factory-mounted-contracts/apidiscovery.rs"]
mod apidiscovery;
#[path = "factory-mounted-contracts/authpolicies.rs"]
mod authpolicies;
#[path = "factory-mounted-contracts/authsurface.rs"]
mod authsurface;
#[path = "factory-mounted-contracts/channelplatforms.rs"]
mod channelplatforms;
#[path = "factory-mounted-contracts/controllergoals.rs"]
mod controllergoals;
#[path = "factory-mounted-contracts/controllernotifications.rs"]
mod controllernotifications;
#[path = "factory-mounted-contracts/controllerresources.rs"]
mod controllerresources;
#[path = "factory-mounted-contracts/controllersettings.rs"]
mod controllersettings;
#[path = "factory-mounted-contracts/controllerthreads.rs"]
mod controllerthreads;
#[path = "factory-mounted-contracts/directinbox.rs"]
mod directinbox;
#[path = "factory-mounted-contracts/editorregistries.rs"]
mod editorregistries;
#[path = "factory-mounted-contracts/editorsettings.rs"]
mod editorsettings;
#[path = "factory-mounted-contracts/globaltools.rs"]
mod globaltools;
#[path = "factory-mounted-contracts/logs.rs"]
mod logs;
#[path = "factory-mounted-contracts/mcpdiscovery.rs"]
mod mcpdiscovery;
#[path = "factory-mounted-contracts/mcpevents.rs"]
mod mcpevents;
#[path = "factory-mounted-contracts/mcptasks.rs"]
mod mcptasks;
#[path = "factory-mounted-contracts/mcptools.rs"]
mod mcptools;
#[path = "factory-mounted-contracts/memoryclone.rs"]
mod memoryclone;
#[path = "factory-mounted-contracts/memorymessages.rs"]
mod memorymessages;
#[path = "factory-mounted-contracts/memorynetwork.rs"]
mod memorynetwork;
#[path = "factory-mounted-contracts/memoryobservation.rs"]
mod memoryobservation;
#[path = "factory-mounted-contracts/memorythreads.rs"]
mod memorythreads;
#[path = "factory-mounted-contracts/memoryworking.rs"]
mod memoryworking;
#[path = "factory-mounted-contracts/modeldiscovery.rs"]
mod modeldiscovery;
#[path = "factory-mounted-contracts/observabilitydisabled.rs"]
mod observabilitydisabled;
#[path = "factory-mounted-contracts/processors.rs"]
mod processors;
#[path = "factory-mounted-contracts/providerwrites.rs"]
mod providerwrites;
#[path = "factory-mounted-contracts/storedagentextras.rs"]
mod storedagentextras;
#[path = "factory-mounted-contracts/storedagentversions.rs"]
mod storedagentversions;
#[path = "factory-mounted-contracts/storedmcp.rs"]
mod storedmcp;
#[path = "factory-mounted-contracts/storedmcpversions.rs"]
mod storedmcpversions;
#[path = "factory-mounted-contracts/storedprompt.rs"]
mod storedprompt;
#[path = "factory-mounted-contracts/storedpromptversions.rs"]
mod storedpromptversions;
#[path = "factory-mounted-contracts/storedscorer.rs"]
mod storedscorer;
#[path = "factory-mounted-contracts/storedscorerversions.rs"]
mod storedscorerversions;
#[path = "factory-mounted-contracts/storedskills.rs"]
mod storedskills;
#[path = "factory-mounted-contracts/storedworkflows.rs"]
mod storedworkflows;
#[path = "factory-mounted-contracts/storedworkspaces.rs"]
mod storedworkspaces;
#[path = "factory-mounted-contracts/workflowbuilder.rs"]
mod workflowbuilder;
#[path = "factory-mounted-contracts/workflowcatalog.rs"]
mod workflowcatalog;
#[path = "factory-mounted-contracts/workflowdynamicrun.rs"]
mod workflowdynamicrun;
#[path = "factory-mounted-contracts/workflowpreflight.rs"]
mod workflowpreflight;
