//! A working phase's `exitTool`, validated as `resolveExitTool` in `dist/boards/define-board.js`.
//! `autoApproveWhen` rule groups are not evaluated, so declaring one is refused (see rust/MAP.md).

use crate::board::{BoardResult, is_identifier, refuse};
use crate::decl::{ExitToolDecl, Flag};

/// The Factory tools that already end a phase; a working phase cannot exit with them.
const MOVE_TOOLS: [&str; 2] = ["factory_transition_work_item", "factory_report_outcome"];
const MAX_TOOL_ID_LENGTH: usize = 128;

/// A resolved exit tool. `auto_approve` is `false` when the declaration omits it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExitTool {
    pub id: String,
    pub auto_approve: bool,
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
    if decl.auto_approve_when && !auto_approve {
        return refuse(format!(
            "{label} exitTool.autoApproveWhen needs autoApprove."
        ));
    }
    if decl.auto_approve_when {
        return refuse(format!(
            "{label} exitTool.autoApproveWhen is not ported: its rule is not evaluated (see rust/MAP.md)."
        ));
    }
    Ok(ExitTool {
        id: decl.id.clone(),
        auto_approve,
    })
}
