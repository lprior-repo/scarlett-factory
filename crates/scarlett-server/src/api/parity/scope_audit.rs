use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeAuditFinding {
    pub file: String,
    pub line: usize,
    pub operation: String,
    pub caller_constraint: String,
}

#[must_use]
pub fn unscoped_id_operations(root: &Path) -> Vec<ScopeAuditFinding> {
    let targets = [
        ("factory-scarlett-api-workflows.rs", &["run_status", "cancel_workflow_run"][..], "Unscoped run store call; no caller project constraint."),
        ("factory-scarlett-api-builder.rs", &["builder_cancel_run"][..], "Run cancel uses Unscoped after template-owner check only."),
        ("factory-observability-traces.rs", &["get_trace", "get_span"][..], "Organization scope only; no selected project constraint."),
        ("factory-project-source-control.rs", &["update_link"][..], "HTTP patch first uses project-qualified find_link, then ID-only update."),
        ("factory-scarlett-api-schedules.rs", &["fetch_schedule", "lock_schedule"][..], "Callers check schedule_agent::accessible, not selected project scope."),
        ("factory-scarlett-api-responses/storage.rs", &["get", "delete"][..], "Lookup enforces caller resource and visible agent, not project scope."),
        ("factory-scarlett-api-stored-extra.rs", &["get_record"][..], "Workflow definition GET passes raw ID without project constraint."),
        ("factory-scarlett-api-stored-agents-mutations.rs", &["update_agent", "delete_agent"][..], "ID-only mutation helpers; route entry checks local mutation only."),
        ("factory-stored-mcp.rs", &["update_mcp", "delete_mcp"][..], "ID-only mutation helpers; no project constraint in route entry."),
        ("factory-stored-skills.rs", &["update_skill", "delete_skill"][..], "Mutation route checks local author or legacy null author, not project scope."),
        ("factory-stored-workspaces.rs", &["update_workspace", "delete_workspace"][..], "ID-only mutation helpers; no project constraint in route entry."),
        ("factory-scarlett-api-datasets.rs", &["dataset_exists", "update_dataset", "get_item", "update_item", "batch_delete_items"][..], "Dataset/item ID lookups; selected project constraint must be checked by callers."),
    ];
    let mut findings = Vec::new();
    for (relative, operations, constraint) in targets {
        let path = root.join(relative);
        let Ok(source) = std::fs::read_to_string(path) else {
            continue;
        };
        for operation in operations {
            if let Some(line) = find_function_line(&source, operation) {
                findings.push(ScopeAuditFinding {
                    file: relative.to_owned(),
                    line,
                    operation: (*operation).to_owned(),
                    caller_constraint: constraint.to_owned(),
                });
            }
        }
    }
    findings
}

#[must_use]
pub fn unscoped_scope_calls(root: &Path) -> Vec<ScopeAuditFinding> {
    let mut findings = Vec::new();
    for file in ["factory-scarlett-api-workflows.rs", "factory-scarlett-api-builder.rs"] {
        let Ok(source) = std::fs::read_to_string(root.join(file)) else {
            continue;
        };
        for line in find_unscoped_scope_markers(&source) {
            findings.push(ScopeAuditFinding {
                file: file.to_owned(),
                line,
                operation: "WorkflowRunResourceScope::Unscoped".to_owned(),
                caller_constraint: "No selected project constraint at this store call.".to_owned(),
            });
        }
    }
    findings
}

#[must_use]
pub fn runtime_unscoped_id_operations(root: &Path) -> Vec<ScopeAuditFinding> {
    let targets = [
        ("adapters/oauth_sessions.rs", "delete", "Raw session ID deletion; caller project constraint must be checked at integration."),
        ("pg/memory_threads.rs", "delete_thread", "Raw thread ID deletion; caller project constraint must be checked at integration."),
    ];
    let mut findings = Vec::new();
    for (relative, operation, constraint) in targets {
        let path = root.join(relative);
        let Ok(source) = std::fs::read_to_string(path) else {
            continue;
        };
        if let Some(line) = find_function_line(&source, operation) {
            findings.push(ScopeAuditFinding {
                file: relative.to_owned(),
                line,
                operation: operation.to_owned(),
                caller_constraint: constraint.to_owned(),
            });
        }
    }
    findings
}

fn find_function_line(source: &str, operation: &str) -> Option<usize> {
    source.lines().position(|line| {
        line.contains(&format!("fn {operation}("))
            && (line.contains("async fn") || line.contains(" fn "))
    }).map(|line| line + 1)
}

#[must_use]
pub fn find_unscoped_scope_markers(source: &str) -> Vec<usize> {
    source
        .lines()
        .enumerate()
        .filter_map(|(index, line)| {
            line.contains("WorkflowRunResourceScope::Unscoped")
                .then_some(index + 1)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_search_finds_real_unscoped_markers() {
        let source = include_str!("../factory-scarlett-api-workflows.rs");
        let lines = find_unscoped_scope_markers(source);
        assert!(lines.contains(&23));
        assert!(lines.len() >= 3);
    }

    #[test]
    fn audit_scans_existing_sources_without_editing_them() {
        let api = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api");
        let findings = unscoped_id_operations(&api);
        assert!(findings.iter().any(|finding| finding.operation == "run_status" && finding.line == 18));
        assert!(findings.iter().any(|finding| finding.operation == "builder_cancel_run"));
        assert!(findings.iter().all(|finding| !finding.file.is_empty()));
        assert_eq!(unscoped_scope_calls(&api).len(), 4);
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scarlett-runtime/src");
        assert!(runtime_unscoped_id_operations(&runtime).len() >= 2);
    }
}
