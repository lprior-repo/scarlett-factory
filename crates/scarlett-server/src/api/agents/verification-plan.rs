use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct VerificationPlan {
    editable_paths: Vec<String>,
    effects: Vec<String>,
    limits: String,
    clauses: Vec<Obligation>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Obligation {
    number: u32,
    example: String,
    counterexample: String,
    assumptions: String,
    bounds: String,
    rust: String,
    check: String,
    model: Model,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", deny_unknown_fields, rename_all = "snake_case")]
enum Model {
    Temporal { definition: String, action: String, progress: String, failures: String, gaps: String },
    Gap { reason: String },
}

fn text(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
}

impl VerificationPlan {
    pub(super) fn validate(&self, clauses: usize) -> Result<(), &'static str> {
        if !(1..=32).contains(&self.editable_paths.len()) || self.editable_paths.iter().any(|path| {
            !text(path) || path.contains(['\\', ':', '*', '?']) || path.split('/').any(|part| {
                matches!(part, "" | "." | ".." | ".git" | ".artifacts")
            })
        }) {
            return Err("editablePaths requires 1–32 concrete relative repository paths");
        }
        if self.effects.len() > 16 || !self.effects.iter().all(|s| text(s)) || !text(&self.limits) {
            return Err("declare bounded effects and resource limits");
        }
        if self.clauses.len() != clauses {
            return Err("each clause needs a verification obligation");
        }
        for (index, item) in self.clauses.iter().enumerate() {
            let covered = match &item.model {
                Model::Temporal { definition, action, progress, failures, gaps } => {
                    [definition, action, progress, failures, gaps].into_iter().all(|s| text(s))
                }
                Model::Gap { reason } => text(reason),
            };
            if usize::try_from(item.number).ok() != Some(index + 1) || !covered
                || ![&item.example, &item.counterexample, &item.assumptions, &item.bounds, &item.rust, &item.check]
                    .into_iter().all(|s| text(s))
                || syn::parse_str::<syn::Path>(&item.rust).is_err()
            {
                return Err("number obligations in clause order and supply a Rust path, check, model or explained gap and bounded evidence");
            }
        }
        if serde_json::to_vec(self).map_err(|_| "invalid verification plan")?.len() > 16384 {
            return Err("verification plan exceeds 16 KiB");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_omitted_clause_or_escaping_path_or_unexplained_gap() -> Result<(), Box<dyn std::error::Error>> {
        let mut plan: VerificationPlan = serde_json::from_value(json!({
            "editablePaths":["src/guards.rs"], "effects":[], "limits":"two assignments",
            "clauses":[{"number":1,"example":"accept current", "counterexample":"old completion",
                "assumptions":"monotonic generation", "bounds":"two workers", "rust":"guards::current",
                "check":"reassignment_control", "model":{"kind":"gap","reason":"no liveness claim"}}]
        }))?;
        plan.validate(1)?;
        assert!(plan.validate(2).is_err());
        plan.editable_paths = vec!["src/../policy".into()];
        assert!(plan.validate(1).is_err());
        plan.editable_paths = vec!["src/lib.rs".into()];
        let first = plan.clauses.first_mut().ok_or("missing obligation")?;
        first.model = Model::Gap { reason: " ".into() };
        assert!(plan.validate(1).is_err());
        Ok(())
    }
}
