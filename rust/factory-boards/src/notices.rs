//! The console warning `warnDeprecatedFields()` prints for a board that uses deprecated or ignored
//! fields. The original deduplicates per board id for the process lifetime; that is not ported.

use crate::decl::{BoardDecl, PhaseDecl};

/// The warning for `decl`, or `None` when it uses no deprecated or ignored field.
pub(crate) fn deprecation_notice(decl: &BoardDecl) -> Option<String> {
    let deprecated = deprecated_fields(decl);
    let ignored = ignored_fields(decl);
    let mut parts = Vec::with_capacity(2);
    if !deprecated.is_empty() {
        parts.push(format!(
            "uses deprecated fields: {}. They still work but will be removed in a future release.",
            deprecated.join(", ")
        ));
    }
    if !ignored.is_empty() {
        parts.push(format!(
            "declares {}, which are ignored; use runner.skill to start a phase's run.",
            ignored.join(", ")
        ));
    }
    if parts.is_empty() {
        return None;
    }
    Some(format!(
        "[Mastra Factory] Board \"{}\" {}",
        decl.id,
        parts.join(" It also ")
    ))
}

fn deprecated_fields(decl: &BoardDecl) -> Vec<String> {
    let mut found = Vec::new();
    if decl.title.is_some() && decl.name.is_none() {
        found.push("title → name".to_owned());
    }
    if decl.transition_policy.is_some() {
        found.push("transitionPolicy → phases.*.nextPhases and exitTool".to_owned());
    }
    for (key, phase) in &decl.phases {
        found.extend(phase_deprecations(key, phase));
    }
    found
}

fn phase_deprecations(key: &str, phase: &PhaseDecl) -> Vec<String> {
    let mut found = Vec::new();
    if phase.title.is_some() && phase.name.is_none() {
        found.push(format!("phases.{key}.title → name"));
    }
    if let Some(next) = &phase.next
        && !phase.next_phases.contains(next)
    {
        found.push(format!("phases.{key}.next → nextPhases"));
    }
    let context_declared = phase
        .runner
        .as_ref()
        .is_some_and(|runner| runner.context.is_some());
    if phase.role.is_some() && !context_declared {
        found.push(format!("phases.{key}.role → runner.context"));
    }
    found
}

fn ignored_fields(decl: &BoardDecl) -> Vec<String> {
    let mut found = Vec::new();
    for (key, phase) in &decl.phases {
        if phase.on_enter {
            found.push(format!("phases.{key}.onEnter"));
        }
        if phase.on_exit {
            found.push(format!("phases.{key}.onExit"));
        }
    }
    found
}
