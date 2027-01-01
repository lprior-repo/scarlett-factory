use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeAuditFinding {
    pub file: String,
    pub line: usize,
    pub operation: String,
    pub caller_constraint: String,
}

const API_TARGETS: &[(&str, &[&str], &str)] = &[
    (
        "factory-scarlett-api-workflows.rs",
        &["run_status", "cancel_workflow_run"],
        "Unscoped run store call; no caller project constraint.",
    ),
    (
        "factory-scarlett-api-builder.rs",
        &["builder_cancel_run"],
        "Run cancel uses Unscoped after template-owner check only.",
    ),
    (
        "factory-observability-traces.rs",
        &["get_trace", "get_span"],
        "Organization scope only; no selected project constraint.",
    ),
    (
        "factory-project-source-control.rs",
        &["update_link"],
        "HTTP patch first uses project-qualified find_link, then ID-only update.",
    ),
    (
        "factory-scarlett-api-schedules.rs",
        &["fetch_schedule", "lock_schedule"],
        "Callers check schedule_agent::accessible, not selected project scope.",
    ),
    (
        "factory-scarlett-api-responses/storage.rs",
        &["get", "delete"],
        "Lookup enforces caller resource and visible agent, not project scope.",
    ),
    (
        "factory-scarlett-api-stored-extra.rs",
        &["get_record"],
        "Workflow definition GET passes raw ID without project constraint.",
    ),
    (
        "factory-scarlett-api-stored-agents-mutations.rs",
        &["update_agent", "delete_agent"],
        "ID-only mutation helpers; route entry checks local mutation only.",
    ),
    (
        "factory-stored-mcp.rs",
        &["update_mcp", "delete_mcp"],
        "ID-only mutation helpers; no project constraint in route entry.",
    ),
    (
        "factory-stored-skills.rs",
        &["update_skill", "delete_skill"],
        "Mutation route checks local author or legacy null author, not project scope.",
    ),
    (
        "factory-stored-workspaces.rs",
        &["update_workspace", "delete_workspace"],
        "ID-only mutation helpers; no project constraint in route entry.",
    ),
    (
        "factory-scarlett-api-datasets.rs",
        &[
            "dataset_exists",
            "update_dataset",
            "get_item",
            "update_item",
            "batch_delete_items",
        ],
        "Dataset/item ID lookups; selected project constraint must be checked by callers.",
    ),
    (
        "factory-scarlett-api-stored-resources.rs",
        &[
            "latest_version",
            "get_version",
            "get_resolved",
            "list_versions",
            "count_versions",
            "update",
            "delete_resource",
        ],
        "Prompt metadata scope is optional; scorer mutations constrain organization rather than selected project.",
    ),
];

pub fn unscoped_id_operations(root: &Path) -> io::Result<Vec<ScopeAuditFinding>> {
    let sources = rust_sources(root)?;
    let mut findings = Vec::new();
    for &(relative, operations, constraint) in API_TARGETS {
        for operation in operations {
            let mut matched = false;
            for (path, source) in &sources {
                if !path.ends_with(relative) {
                    continue;
                }
                if let Some(line) = find_function_line(source, operation) {
                    matched = true;
                    findings.push(ScopeAuditFinding {
                        file: display_path(root, path),
                        line,
                        operation: (*operation).to_owned(),
                        caller_constraint: constraint.to_owned(),
                    });
                }
            }
            if !matched {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("audit target not found: {relative}:{operation}"),
                ));
            }
        }
    }
    Ok(findings)
}

pub fn unscoped_scope_calls(root: &Path) -> io::Result<Vec<ScopeAuditFinding>> {
    let sources = rust_sources(root)?;
    let mut findings = Vec::new();
    for (path, source) in sources {
        if !matches!(
            path.file_name().and_then(|name| name.to_str()),
            Some("factory-scarlett-api-workflows.rs" | "factory-scarlett-api-builder.rs")
        ) {
            continue;
        }
        for line in find_unscoped_scope_markers(&source) {
            findings.push(ScopeAuditFinding {
                file: display_path(root, &path),
                line,
                operation: "WorkflowRunResourceScope::Unscoped".to_owned(),
                caller_constraint: "No selected project constraint at this store call.".to_owned(),
            });
        }
    }
    Ok(findings)
}

pub fn runtime_unscoped_id_operations(root: &Path) -> io::Result<Vec<ScopeAuditFinding>> {
    let targets = [
        (
            "adapters/oauth_sessions.rs",
            &["get", "fail_start", "delete"][..],
            "Raw session ID operations; caller project constraint must be checked at integration.",
        ),
        (
            "pg/memory_threads.rs",
            &[
                "get_thread_by_id",
                "update_thread",
                "delete_thread",
                "delete_thread_locked",
            ],
            "Raw thread ID operations; caller project constraint must be checked at integration.",
        ),
    ];
    let sources = rust_sources(root)?;
    let mut findings = Vec::new();
    for (relative, operations, constraint) in targets {
        for operation in operations {
            let mut matched = false;
            for (path, source) in &sources {
                if !path.ends_with(relative) {
                    continue;
                }
                if let Some(line) = find_function_line(source, operation) {
                    matched = true;
                    findings.push(ScopeAuditFinding {
                        file: display_path(root, &path),
                        line,
                        operation: (*operation).to_owned(),
                        caller_constraint: constraint.to_owned(),
                    });
                }
            }
            if !matched {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("audit target not found: {relative}:{operation}"),
                ));
            }
        }
    }
    Ok(findings)
}

fn rust_sources(root: &Path) -> io::Result<Vec<(PathBuf, String)>> {
    let mut sources = Vec::new();
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            let path = entry.path();
            if file_type.is_dir() {
                directories.push(path);
            } else if file_type.is_file()
                && path.extension().is_some_and(|extension| extension == "rs")
            {
                sources.push((path.clone(), std::fs::read_to_string(path)?));
            }
        }
    }
    sources.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(sources)
}

fn display_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

fn find_function_line(source: &str, operation: &str) -> Option<usize> {
    let signature = format!("fn {operation}(");
    let declaration = format!("fn {operation} ");
    source.lines().enumerate().find_map(|(index, line)| {
        let trimmed = line.trim_start();
        let is_function = trimmed.starts_with("fn ")
            || trimmed.starts_with("async fn ")
            || trimmed.starts_with("pub fn ")
            || trimmed.starts_with("pub async fn ")
            || trimmed.starts_with("pub(super) fn ")
            || trimmed.starts_with("pub(super) async fn ")
            || trimmed.starts_with("pub(crate) fn ")
            || trimmed.starts_with("pub(crate) async fn ");
        (is_function && (trimmed.contains(&signature) || trimmed.contains(&declaration)))
            .then_some(index + 1)
    })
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
        assert_eq!(lines, [23, 205, 924]);
    }

    #[test]
    fn audit_recurses_and_propagates_missing_or_unreadable_sources() {
        let root = std::env::temp_dir().join(format!("f2-audit-{}", uuid::Uuid::new_v4()));
        for &(relative, operations, _) in API_TARGETS {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let source = operations
                .iter()
                .map(|operation| format!("async fn {operation}() {{}}\n"))
                .collect::<String>();
            std::fs::write(path, source).unwrap();
        }
        let findings = unscoped_id_operations(&root).unwrap();
        let expected = API_TARGETS
            .iter()
            .map(|(_, operations, _)| operations.len())
            .sum::<usize>();
        assert_eq!(findings.len(), expected);
        assert!(findings.iter().any(|finding| finding.file
            == "factory-scarlett-api-stored-agents-mutations.rs"
            && finding.operation == "update_agent"));
        assert!(findings.iter().any(|finding| finding.file
            == "factory-scarlett-api-responses/storage.rs"
            && finding.operation == "delete"));
        std::fs::remove_file(root.join("factory-scarlett-api-workflows.rs")).unwrap();
        let error = unscoped_id_operations(&root).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains("run_status"));
        assert!(unscoped_id_operations(&root.join("missing")).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn audit_recurses_through_nested_source_directories() {
        let root = std::env::temp_dir().join(format!("f2-audit-{}", uuid::Uuid::new_v4()));
        for &(relative, operations, _) in API_TARGETS {
            let path = root.join("nested").join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let source = operations
                .iter()
                .map(|operation| format!("async fn {operation}() {{}}\n"))
                .collect::<String>();
            std::fs::write(path, source).unwrap();
        }
        let findings = unscoped_id_operations(&root).unwrap();
        assert!(
            findings
                .iter()
                .all(|finding| finding.file.starts_with("nested/"))
        );
        assert!(
            findings
                .iter()
                .any(|finding| finding.file == "nested/factory-scarlett-api-responses/storage.rs")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn audit_propagates_unreadable_source_errors() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("f2-audit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("factory-scarlett-api-workflows.rs");
        std::fs::write(&path, "async fn run_status() {}\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0)).unwrap();
        let result = rust_sources(&root);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(result.is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn declaration_search_spans_multiline_signatures_without_matching_calls() {
        let source =
            "async fn run_status(\n    pool: &PgPool,\n) {}\nlet value = run_status(pool);\n";
        assert_eq!(find_function_line(source, "run_status"), Some(1));
        assert_eq!(
            find_function_line("let value = run_status(pool);", "run_status"),
            None
        );
        assert_eq!(
            find_function_line("pub(super) async fn delete(\n", "delete"),
            Some(1)
        );
    }

    #[test]
    fn runtime_audit_propagates_missing_targets() {
        let root = std::env::temp_dir().join(format!("f2-runtime-audit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let error = runtime_unscoped_id_operations(&root).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains("adapters/oauth_sessions.rs:get"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn audit_scans_existing_sources_without_editing_them() {
        let api = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api");
        let findings = unscoped_id_operations(&api).unwrap();
        assert!(
            findings
                .iter()
                .any(|finding| finding.operation == "run_status")
        );
        assert!(
            findings
                .iter()
                .any(|finding| finding.operation == "builder_cancel_run")
        );
        assert!(
            findings
                .iter()
                .any(|finding| finding.operation == "update_agent")
        );
        assert!(
            findings
                .iter()
                .any(|finding| finding.operation == "get_version")
        );
        assert!(
            findings
                .iter()
                .any(|finding| finding.operation == "delete_resource")
        );
        assert!(findings.iter().all(|finding| !finding.file.is_empty()));
        let markers = unscoped_scope_calls(&api).unwrap();
        assert!(markers.iter().any(|finding| {
            finding.file.ends_with("factory-scarlett-api-workflows.rs") && finding.line == 924
        }));
        assert!(markers.iter().any(|finding| {
            finding.file.ends_with("factory-scarlett-api-builder.rs") && finding.line == 664
        }));
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scarlett-runtime/src");
        let runtime_findings = runtime_unscoped_id_operations(&runtime).unwrap();
        assert_eq!(runtime_findings.len(), 7);
        assert!(
            runtime_findings
                .iter()
                .any(|finding| finding.operation == "get_thread_by_id")
        );
    }
}
