//! A working phase's `exitTool`, validated as `resolveExitTool` in `dist/boards/define-board.js`.
//! Its `autoApproveWhen` condition shares the phase rule-group validator.

use crate::board::{BoardResult, is_identifier, refuse};
use crate::decl::{ExitToolDecl, Flag};
use crate::phase::resolve_rule_group;
use serde_json::Value;

/// The Factory tools that already end a phase; a working phase cannot exit with them.
const MOVE_TOOLS: [&str; 2] = ["factory_transition_work_item", "factory_report_outcome"];
const MAX_TOOL_ID_LENGTH: usize = 128;

/// A resolved exit tool. `auto_approve` is `false` when the declaration omits it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitTool {
    pub id: String,
    pub auto_approve: bool,
    pub auto_approve_when: Option<Value>,
}

/// Validates an exit tool in the original's order; `label` is the `Phase "…"` prefix.
pub fn resolve_exit_tool(label: &str, decl: &ExitToolDecl) -> BoardResult<ExitTool> {
    if decl.unknown_keys {
        return refuse(format!(
            "{label} exitTool must be a tool name or {{ id, autoApprove, autoApproveWhen }}."
        ));
    }
    let id = decl.id.as_str();
    if id.is_empty() || id.len() > MAX_TOOL_ID_LENGTH || !is_identifier(id) {
        return refuse(format!("{label} exitTool has an invalid tool name."));
    }
    if MOVE_TOOLS.contains(&id) {
        return refuse(format!(
            "{label} cannot end with {id}: that tool already ends the phase."
        ));
    }
    let auto_approve = match decl.auto_approve {
        None => false,
        Some(Flag::Bool(on)) => on,
        Some(Flag::Other) => {
            return refuse(format!("{label} exitTool.autoApprove must be a boolean."));
        }
    };
    let auto_approve_when = resolve_rule_group(
        label,
        "exitTool.autoApproveWhen",
        decl.auto_approve_when.as_ref(),
    )?;
    if auto_approve_when.is_some() && !auto_approve {
        return refuse(format!(
            "{label} exitTool.autoApproveWhen needs autoApprove."
        ));
    }
    Ok(ExitTool {
        id: decl.id.clone(),
        auto_approve,
        auto_approve_when,
    })
}
