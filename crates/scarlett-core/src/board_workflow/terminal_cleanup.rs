use std::pin::Pin;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactoryRunBindingRecord {
    pub id: String,
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub role: String,
    pub thread_id: String,
    pub resource_id: String,
    pub session_id: String,
    pub branch: String,
    pub status: String,
    pub created_at: String,
    pub revoked_at: Option<String>,
    #[serde(default, flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalCleanupArgs {
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initiating_binding_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunBindingSessionAddress<'a> {
    #[serde(borrow)]
    pub factory_project_id: &'a str,
    #[serde(borrow)]
    pub thread_id: &'a str,
    #[serde(borrow)]
    pub resource_id: &'a str,
    #[serde(borrow)]
    pub session_id: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunBindingListRequest<'a> {
    #[serde(borrow)]
    pub org_id: &'a str,
    #[serde(borrow)]
    pub factory_project_id: &'a str,
    #[serde(borrow)]
    pub work_item_id: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkItemLookup<'a> {
    #[serde(borrow)]
    pub org_id: &'a str,
    #[serde(borrow)]
    pub id: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunBindingRevocation<'a> {
    #[serde(borrow)]
    pub org_id: &'a str,
    #[serde(borrow)]
    pub factory_project_id: &'a str,
    #[serde(borrow)]
    pub work_item_id: &'a str,
    pub revoked_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalDecisionSupersession<'a> {
    #[serde(borrow)]
    pub org_id: &'a str,
    #[serde(borrow)]
    pub factory_project_id: &'a str,
    #[serde(borrow)]
    pub work_item_id: &'a str,
    pub superseded_at: String,
}

pub trait TerminalCleanupWorkItems: Send + Sync {
    fn list_run_bindings<'a>(
        &'a self,
        request: RunBindingListRequest<'a>,
    ) -> impl Future<Output = Result<Vec<FactoryRunBindingRecord>, String>> + Send + 'a;

    fn get<'a>(
        &'a self,
        request: WorkItemLookup<'a>,
    ) -> impl Future<Output = Result<Option<Value>, String>> + Send + 'a;

    fn find_run_binding_by_session<'a>(
        &'a self,
        address: RunBindingSessionAddress<'a>,
    ) -> impl Future<Output = Result<Option<FactoryRunBindingRecord>, String>> + Send + 'a;

    fn revoke_run_bindings_for_work_item<'a>(
        &'a self,
        input: RunBindingRevocation<'a>,
    ) -> impl Future<Output = Result<u64, String>> + Send + 'a;

    fn supersede_terminal_decisions_for_work_item<'a>(
        &'a self,
        input: TerminalDecisionSupersession<'a>,
    ) -> impl Future<Output = Result<(), String>> + Send + 'a;
}

pub type CleanupFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait BindingCleanupEffect: Send + Sync {
    fn call<'a>(
        &'a self,
        binding: &'a FactoryRunBindingRecord,
    ) -> CleanupFuture<'a, Result<(), String>>;
}

pub trait SandboxReleaseEffect: Send + Sync {
    fn call<'a>(
        &'a self,
        args: &'a TerminalCleanupArgs,
    ) -> CleanupFuture<'a, Result<Value, String>>;
}

pub struct TerminalCleanupPorts<'a, W> {
    pub work_items: &'a W,
    pub reconcile_binding: Option<&'a dyn BindingCleanupEffect>,
    pub abort_session: Option<&'a dyn BindingCleanupEffect>,
    pub release_sandboxes: Option<&'a dyn SandboxReleaseEffect>,
    pub now: &'a (dyn Fn() -> String + Send + Sync),
}

pub struct TerminalStageCleanup<'a, W> {
    ports: TerminalCleanupPorts<'a, W>,
}

pub fn create_terminal_stage_cleanup<'a, W: TerminalCleanupWorkItems>(
    ports: TerminalCleanupPorts<'a, W>,
) -> TerminalStageCleanup<'a, W> {
    TerminalStageCleanup { ports }
}

impl<'a, W: TerminalCleanupWorkItems> TerminalStageCleanup<'a, W> {
    pub fn run<'b>(
        &'b self,
        args: &'b TerminalCleanupArgs,
    ) -> impl Future<Output = ()> + Send + 'b {
        cleanup_terminal_stage(&self.ports, args)
    }
}

async fn cleanup_terminal_stage<W: TerminalCleanupWorkItems>(
    ports: &TerminalCleanupPorts<'_, W>,
    args: &TerminalCleanupArgs,
) {
    reconcile_bindings(ports, args).await;
    let item = get_work_item(ports, args).await;
    if !revision_matches(item.as_ref(), args.revision.as_ref()) {
        return;
    }
    finish_terminal_cleanup(ports, args).await;
}

async fn reconcile_bindings<W: TerminalCleanupWorkItems>(
    ports: &TerminalCleanupPorts<'_, W>,
    args: &TerminalCleanupArgs,
) {
    let bindings = match ports
        .work_items
        .list_run_bindings(run_binding_list_request(args))
        .await
    {
        Ok(bindings) => bindings,
        Err(_) => return,
    };
    if let Some(effect) = ports.reconcile_binding {
        for binding in bindings.iter().filter(|binding| binding.status == "active") {
            drop(effect.call(binding).await);
        }
    }
}

async fn get_work_item<W: TerminalCleanupWorkItems>(
    ports: &TerminalCleanupPorts<'_, W>,
    args: &TerminalCleanupArgs,
) -> Option<Value> {
    ports
        .work_items
        .get(WorkItemLookup {
            org_id: &args.org_id,
            id: &args.work_item_id,
        })
        .await
        .ok()
        .flatten()
}

fn revision_matches(item: Option<&Value>, revision: Option<&Number>) -> bool {
    match revision {
        Some(revision) => {
            item.and_then(|item| item.get("revision"))
                .and_then(Value::as_f64)
                == revision.as_f64()
        }
        None => true,
    }
}

async fn finish_terminal_cleanup<W: TerminalCleanupWorkItems>(
    ports: &TerminalCleanupPorts<'_, W>,
    args: &TerminalCleanupArgs,
) {
    abort_other_sessions(ports, args).await;
    revoke_records(ports, args).await;
    release_sandboxes(ports, args).await;
}

async fn abort_other_sessions<W: TerminalCleanupWorkItems>(
    ports: &TerminalCleanupPorts<'_, W>,
    args: &TerminalCleanupArgs,
) {
    let Some(effect) = ports.abort_session else {
        return;
    };
    let bindings = match ports
        .work_items
        .list_run_bindings(run_binding_list_request(args))
        .await
    {
        Ok(bindings) => bindings,
        Err(_) => return,
    };
    for binding in bindings
        .iter()
        .filter(|binding| binding.status == "active")
        .filter(|binding| args.initiating_binding_id.as_deref() != Some(binding.id.as_str()))
    {
        abort_if_unclaimed(ports, args, effect, binding).await;
    }
}

async fn abort_if_unclaimed<W: TerminalCleanupWorkItems>(
    ports: &TerminalCleanupPorts<'_, W>,
    args: &TerminalCleanupArgs,
    effect: &dyn BindingCleanupEffect,
    binding: &FactoryRunBindingRecord,
) {
    let address = RunBindingSessionAddress {
        factory_project_id: &binding.factory_project_id,
        thread_id: &binding.thread_id,
        resource_id: &binding.resource_id,
        session_id: &binding.session_id,
    };
    match ports.work_items.find_run_binding_by_session(address).await {
        Ok(Some(current))
            if current.status == "active" && current.work_item_id != args.work_item_id => {}
        Ok(_) => drop(effect.call(binding).await),
        Err(_) => {}
    }
}

async fn revoke_records<W: TerminalCleanupWorkItems>(
    ports: &TerminalCleanupPorts<'_, W>,
    args: &TerminalCleanupArgs,
) {
    drop(
        ports
            .work_items
            .revoke_run_bindings_for_work_item(RunBindingRevocation {
                org_id: &args.org_id,
                factory_project_id: &args.factory_project_id,
                work_item_id: &args.work_item_id,
                revoked_at: (ports.now)(),
            })
            .await,
    );
    drop(
        ports
            .work_items
            .supersede_terminal_decisions_for_work_item(TerminalDecisionSupersession {
                org_id: &args.org_id,
                factory_project_id: &args.factory_project_id,
                work_item_id: &args.work_item_id,
                superseded_at: (ports.now)(),
            })
            .await,
    );
}

async fn release_sandboxes<W: TerminalCleanupWorkItems>(
    ports: &TerminalCleanupPorts<'_, W>,
    args: &TerminalCleanupArgs,
) {
    if let Some(effect) = ports.release_sandboxes {
        drop(effect.call(args).await);
    }
}

fn run_binding_list_request(args: &TerminalCleanupArgs) -> RunBindingListRequest<'_> {
    RunBindingListRequest {
        org_id: &args.org_id,
        factory_project_id: &args.factory_project_id,
        work_item_id: &args.work_item_id,
    }
}
