use scarlett_core::contracts::open_decisions::{self, OpenDecision, SettledDecision};
use scarlett_runtime::turn::{controller_chat::CancelFlag, controller_turn::InteractiveTool};
use serde_json::{Value, json};

#[path = "controller-contract-draft.rs"]
mod contract_draft;

#[cfg(all(test, target_os = "linux"))]
#[path = "controller-contract-draft-tests.rs"]
mod contract_draft_tests;

#[cfg(target_os = "linux")]
use scarlett_runtime::session_runtime::workspace_fs::{
    PLAN_LIMIT, WorkspacePath, read_checkout_file, write_checkout_plan,
};
#[cfg(target_os = "linux")]
use scarlett_runtime::session_runtime::workspace_scope::WorkspaceScope;

#[cfg(target_os = "linux")]
#[allow(
    clippy::large_enum_variant,
    reason = "moved once per call; boxing would add an allocation"
)]
pub(super) enum PlanWorkspace {
    Root(std::path::PathBuf),
    Draft(std::sync::Arc<tempfile::TempDir>),
    Registered {
        storage: super::ProjectReads,
        entry: std::sync::Arc<
            scarlett_runtime::session_runtime::workspace_registration::WorkspaceRegistration,
        >,
        user: String,
        scope: WorkspaceScope,
    },
}

#[cfg(not(target_os = "linux"))]
pub(super) enum PlanWorkspace {}

#[cfg(target_os = "linux")]
impl PlanWorkspace {
    pub(super) fn registered(
        storage: super::ProjectReads,
        entry: std::sync::Arc<
            scarlett_runtime::session_runtime::workspace_registration::WorkspaceRegistration,
        >,
        user: String,
    ) -> Self {
        let scope = WorkspaceScope::new(
            entry.binding().org_id.clone(),
            entry.binding().project_id,
            &user,
        );
        Self::Registered {
            storage,
            entry,
            user,
            scope,
        }
    }

    pub(super) fn resume_scope(&self) -> Value {
        match self {
            Self::Root(root) => json!({"root":root}),
            Self::Draft(_) => Value::Null,
            Self::Registered { entry, user, .. } => {
                super::super::super::session_workspace::registered_scope(
                    entry.binding(),
                    user,
                )
            }
        }
    }

    fn root(&self) -> Option<std::path::PathBuf> {
        match self {
            Self::Root(root) => Some(root.clone()),
            Self::Draft(root) => Some(root.path().to_owned()),
            Self::Registered { .. } => None,
        }
    }

    fn writable(&self) -> bool {
        match self {
            Self::Registered { entry, user, .. } => entry.can_write(user),
            _ => true,
        }
    }

    async fn capture(&self, relative: WorkspacePath, limit: usize) -> Option<String> {
        let bytes = if let Self::Registered {
            storage,
            entry,
            scope,
            ..
        } = self
        {
            let checkout = std::sync::Arc::clone(entry)
                .try_read(&storage.pool, storage.integrations, scope)
                .ok()??;
            checkout
                .run(move |checkout| checkout.read_bounded(&relative, limit))
                .await
                .ok()??
                .ok()?
        } else {
            let root = self.root()?;
            tokio::task::spawn_blocking(move || read_checkout_file(&root, &relative, limit))
                .await
                .ok()?
                .ok()?
        };
        String::from_utf8(bytes).ok()
    }

    async fn write(&self, path: String, content: String, cancel: CancelFlag) -> Option<()> {
        let stopped = move || cancel.load(std::sync::atomic::Ordering::Relaxed);
        if let Self::Registered {
            storage,
            entry,
            scope,
            ..
        } = self
        {
            std::sync::Arc::clone(entry)
                .run_mutation(&storage.pool, storage.integrations, scope, move |writer| {
                    writer.write_plan(&path, content.as_bytes(), stopped)
                })
                .await
                .ok()??
                .ok()
        } else {
            let root = self.root()?;
            tokio::task::spawn_blocking(move || {
                write_checkout_plan(&root, &path, content.as_bytes(), stopped)
            })
            .await
            .ok()?
            .ok()
        }
    }
}

pub(super) struct InteractiveTools {
    offered: Vec<&'static str>,
    workspace: Option<PlanWorkspace>,
}

impl InteractiveTools {
    pub(super) fn new(
        workspace: Option<PlanWorkspace>,
        role: Option<&std::collections::BTreeSet<String>>,
        unattended: bool,
    ) -> Self {
        let allowed = |name: &str| role.is_none_or(|role| role.contains(name));
        let mut offered: Vec<_> = ["ask_user", "submit_plan"]
            .into_iter()
            .filter(|name| allowed(name) && !(unattended && *name == "ask_user"))
            .collect();
        #[cfg(target_os = "linux")]
        if offered.contains(&"submit_plan")
            && allowed("factory_write_plan")
            && workspace.as_ref().is_some_and(PlanWorkspace::writable)
        {
            offered.push("factory_write_plan");
        }
        #[cfg(target_os = "linux")]
        if matches!(workspace, Some(PlanWorkspace::Registered { .. }))
            && allowed(super::repository::READ)
        {
            offered.push(super::repository::READ);
        }
        Self { offered, workspace }
    }

    pub(super) fn can_plan(&self) -> bool {
        self.offered.contains(&"factory_write_plan")
    }

    pub(super) fn schemas(&self) -> impl Iterator<Item = Value> + '_ {
        self.offered.iter().filter_map(|name| match *name {
            super::repository::READ => Some(super::repository::read_schema()),
            "factory_write_plan" => Some(json!({"type":"function","function":{
                "name":"factory_write_plan", "description":"Write a private Markdown plan or a JSON contract draft. Pass their paths to submit_plan. For a contract provide contract, types, invariants, acceptance_test and verification. verification requires editablePaths (1–32 relative file names), effects (array, empty for pure code), limits, and clauses in order. Each has number, example, counterexample, assumptions, bounds, rust (qualified symbol), check and model. For stateful work model has kind temporal, definition, action, progress, failures and gaps; otherwise supply kind gap with reason for independent review. Use strings up to 512 bytes; 16 KiB total for verification. Never include private holdouts.",
                "parameters":{"type":"object","required":["name","content"],"additionalProperties":false,
                    "properties":{"name":{"type":"string","description":"Filename stem; add .contract.json for a contract draft"},"content":{"type":"string","minLength":1}}}
            }})),
            "submit_plan" => scarlett_runtime::turn::builtin_tools::controller_tool_schema(name).map(|mut schema| {
                schema["function"]["parameters"]["properties"]["contractPath"] = json!({"type":"string","description":"Path to the contract JSON draft alongside the plan. Each numbered clause needs enabled Rust #[test] functions named spec_NNN_example_* and spec_NNN_property_*."});
                let child_fields = json!({"estimatedChangedLines":{"type":"integer","minimum":1},"estimatedModules":{"type":"integer","minimum":1}});
                schema["function"]["parameters"]["properties"]["scope"] = json!({
                    "type":"object","description":"Implementation scope. If above 300 lines and one module, break the work into 2–16 bounded child work items.",
                    "required":["estimatedChangedLines","estimatedModules"],"additionalProperties":false,
                    "properties":{"estimatedChangedLines":child_fields["estimatedChangedLines"],"estimatedModules":child_fields["estimatedModules"],
                        "children":{"type":"array","maxItems":16,"items":{"type":"object","additionalProperties":false,
                            "required":["title","description","estimatedChangedLines","estimatedModules"],"properties":{
                                "title":{"type":"string","maxLength":256},"description":{"type":"string","maxLength":8192},
                                "estimatedChangedLines":child_fields["estimatedChangedLines"],"estimatedModules":child_fields["estimatedModules"]}}}}
                });
                schema
            }),
            name => scarlett_runtime::turn::builtin_tools::controller_tool_schema(name),
        })
    }

    pub(super) async fn prepare(
        &self,
        name: &str,
        args: &Value,
        contract: Option<(&str, &Value)>,
    ) -> Option<InteractiveTool> {
        if !matches!(name, "ask_user" | "submit_plan" | "factory_write_plan") {
            return None;
        }
        if !self.offered.contains(&name) {
            return Some(reject(
                "This interactive tool is unavailable in the current session.",
            ));
        }
        Some(match name {
            "ask_user"
                if args["question"]
                    .as_str()
                    .is_some_and(|value| !value.trim().is_empty()) =>
            {
                InteractiveTool::Suspend(args.clone())
            }
            "submit_plan" => self.plan(args, contract).await,
            "factory_write_plan" => return None,
            _ => reject("The tool arguments are invalid."),
        })
    }

    #[cfg(target_os = "linux")]
    pub(super) async fn read(&self, args: &Value) -> Value {
        if self.offered.contains(&super::repository::READ)
            && let Some(workspace @ PlanWorkspace::Registered { entry, .. }) = &self.workspace
            && args.as_object().is_some_and(|fields| fields.len() == 1)
            && let Some(path) = args["path"].as_str()
            && let Some(relative) = super::repository::read_path(path)
            && let Some(text) = workspace.capture(relative, 65536).await
            && !text.contains('\0')
        {
            return json!({"path":path,"content":text,"revision":entry.binding().pinned_revision});
        }
        json!({"isError":true,"content":"Expected a readable UTF-8 repository file up to 64 KiB"})
    }

    pub(super) async fn write(&self, args: &Value, cancel: &CancelFlag) -> Value {
        #[cfg(target_os = "linux")]
        if let (Some(workspace), Some(name), Some(content)) = (
            &self.workspace,
            args["name"].as_str(),
            args["content"].as_str(),
        ) && !name.trim().is_empty()
            && !matches!(name, "." | "..")
            && !name.ends_with(".md")
            && name.len() <= 240
            && !name.contains(['/', '\\', '\0'])
            && !content.trim().is_empty()
            && content.len() <= PLAN_LIMIT
        {
            let path = if name.ends_with(".contract.json") {
                if let Err(message) = contract_draft::ContractDraft::parse(content) {
                    return json!({"isError":true,"content":message});
                }
                format!(".artifacts/plans/{name}")
            } else {
                format!(".artifacts/plans/{name}.md")
            };
            if workspace
                .write(
                    path.clone(),
                    content.to_owned(),
                    std::sync::Arc::clone(cancel),
                )
                .await
                .is_some()
            {
                return json!({"path":path,"isError":false});
            }
        }
        let _ = (args, cancel);
        json!({"isError":true,"content":"Could not write the Markdown plan. Use a single filename stem and nonempty content up to 1 MiB in a writable session workspace."})
    }

    async fn plan(&self, args: &Value, contract: Option<(&str, &Value)>) -> InteractiveTool {
        let decisions = match open_decisions::parse_submission(&args["openDecisions"])
            .and_then(|decisions| open_decisions::pending_records(&decisions, contract))
        {
            Ok(decisions) => decisions,
            Err(message) => return reject(&message),
        };
        #[cfg(target_os = "linux")]
        if let Some(workspace) = &self.workspace
            && let Some(path) = args["path"].as_str()
            && let Some(name) = path.strip_prefix(".artifacts/plans/")
            && name.ends_with(".md")
            && !name.contains(['/', '\\', '\0'])
            && let Ok(relative) = WorkspacePath::parse(path)
            && let Some(plan) = workspace.capture(relative, PLAN_LIMIT).await
            && !plan.trim().is_empty()
        {
            let mut payload = json!({"path":path,"plan":plan,"openDecisions":decisions});
            if let Some(scope) = args.get("scope") {
                match crate::units::run_outcome::plan_scope::Scope::parse(scope) {
                    Ok(scope) => payload["scope"] = json!(scope),
                    Err(message) => return reject(&message),
                }
            }
            if let Some(contract_path) = args.get("contractPath") {
                let Some(contract_path) = contract_path.as_str() else {
                    return reject("Contract path must be a string.");
                };
                let Some(name) = contract_path.strip_prefix(".artifacts/plans/") else {
                    return reject("Contract must be in the plans directory.");
                };
                if !name.ends_with(".contract.json") || name.contains(['/', '\\', '\0']) {
                    return reject("Contract must be a JSON draft in the plans directory.");
                }
                let Ok(relative) = WorkspacePath::parse(contract_path) else {
                    return reject("Invalid contract path.");
                };
                let Some(content) = workspace.capture(relative, PLAN_LIMIT).await else {
                    return reject("Contract draft cannot be read.");
                };
                let draft = match contract_draft::ContractDraft::parse(&content) {
                    Ok(draft) => draft,
                    Err(message) => return reject(&message),
                };
                payload["contractPath"] = json!(contract_path);
                payload["contractDraft"] = json!(draft);
            }
            return InteractiveTool::Suspend(payload);
        }
        let _ = decisions;
        reject(
            "Submit a nonempty UTF-8 Markdown file directly under .artifacts/plans/ in the session workspace.",
        )
    }
}

fn reject(message: &str) -> InteractiveTool {
    InteractiveTool::Result(json!({"content":message,"isError":true}))
}

pub(super) fn plan_decisions(payload: &Value) -> Result<Vec<OpenDecision>, String> {
    match &payload["openDecisions"] {
        Value::Null => Ok(Vec::new()),
        decisions => open_decisions::parse_pending(decisions),
    }
}

pub(super) fn result(
    name: &str,
    payload: Value,
    answer: Value,
    settled: &[SettledDecision],
) -> Value {
    if name != "submit_plan" {
        return json!({"answer":answer});
    }
    let approved = answer["action"] == "approved";
    let content = if !approved {
        "Plan not approved. Revise the plan according to the user's feedback before resubmitting."
    } else if settled.is_empty() {
        "Plan approved. Proceed with the reviewed plan."
    } else {
        "Plan approved. Proceed with the reviewed plan. Where an answer in settledDecisions differs from the plan, the answer wins."
    };
    json!({"toolId":name,"content":content,"isError":false,"planApproved":approved,"settledDecisions":settled,
        "submittedPlan":{"path":payload["path"],"plan":payload["plan"],"action":answer["action"],
            "feedback":answer["feedback"],"answers":answer["answers"]}})
}
