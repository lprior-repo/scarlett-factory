use super::{BTreeSet, Failure, Value, json, store::digest_valid};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Outcome {
    model: String,
    controls_digest: String,
    first_useful_edit_ms: Option<u64>,
    independently_accepted: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Trial {
    decision_id: String,
    held_out_change: String,
    critical_paths: BTreeSet<String>,
    relevant_paths: BTreeSet<String>,
    plain: Outcome,
    package: Outcome,
    stronger_plain: Outcome,
}

impl Trial {
    pub(super) fn id(&self) -> Result<&str, Failure> {
        if !digest_valid(&self.decision_id) || !digest_valid(&self.plain.controls_digest)
            || self.held_out_change.trim().is_empty() || self.held_out_change.len() > 160
            || self.package.model != self.plain.model || self.stronger_plain.model == self.plain.model
            || self.critical_paths.is_empty() || !self.critical_paths.is_subset(&self.relevant_paths)
            || self.relevant_paths.len() > 128 || self.relevant_paths.iter().any(|path| {
                path.len() > 1024 || !super::Checkout::search_path_allowed(path)
                    || !super::WorkspacePath::parse(path).is_ok_and(|p| p.as_str() == path)
            })
            || [&self.plain, &self.package, &self.stronger_plain].iter().any(|arm| {
                arm.model.trim().is_empty() || arm.model.len() > 160
                    || arm.controls_digest != self.plain.controls_digest
                    || arm.first_useful_edit_ms.is_some_and(|ms| ms > 604_800_000)
                    || (arm.independently_accepted && arm.first_useful_edit_ms.is_none())
            })
        { return Err(Failure::Bad("Expected a held-out change with fixed controls, two retrieval arms on one model and a different model on plain text")); }
        Ok(&self.decision_id)
    }

    fn score(&self, rows: &[Value], outcome: &Outcome) -> Result<Value, Failure> {
        let mut missed = self.critical_paths.clone();
        let mut irrelevant = 0_u64;
        for row in rows {
            let path = row["source"].as_str().ok_or(Failure::Missing)?;
            missed.remove(path);
            if !self.relevant_paths.contains(path) {
                irrelevant = irrelevant.saturating_add(row["tokens"].as_u64().ok_or(Failure::Missing)?);
            }
        }
        Ok(json!({"model":scarlett_scrub::line(&outcome.model), "missedCriticalDependencies":missed.len(),
            "estimatedIrrelevantTokens":irrelevant, "firstUsefulEditMs":outcome.first_useful_edit_ms,
            "independentlyAccepted":outcome.independently_accepted}))
    }

    pub(super) fn report(&self, metrics: &Value) -> Result<Value, Failure> {
        let plain = metrics["plain"].as_array().ok_or(Failure::Missing)?;
        let package = metrics["sources"].as_array().ok_or(Failure::Missing)?;
        Ok(json!({"heldOutChange":scarlett_scrub::line(&self.held_out_change), "controlsDigest":self.plain.controls_digest,
            "plain":self.score(plain, &self.plain)?, "package":self.score(package, &self.package)?,
            "strongerPlain":self.score(plain, &self.stronger_plain)?,
            "measurement":"Literal and package excerpts from the same scan. Timing, model identity, fixed controls and independent verdicts supplied by the evaluator."}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_comparison_distinguishes_misses_from_extra_context() -> Result<(), Box<dyn std::error::Error>> {
        let outcome = json!({"model":"base","controlsDigest":"a".repeat(64),"firstUsefulEditMs":280,"independentlyAccepted":false});
        let mut stronger = outcome.clone();
        stronger["model"] = json!("larger");
        let mut trial: Trial = serde_json::from_value(json!({"decisionId":"b".repeat(64),"heldOutChange":"retry",
            "criticalPaths":["ledger.rs"],"relevantPaths":["ledger.rs"],"plain":outcome,"package":outcome,"strongerPlain":stronger}))?;
        trial.id()?;
        let report = trial.report(&json!({"plain":[{"source":"other.rs","tokens":42}], "sources":[{"source":"ledger.rs","tokens":123}]}))?;
        assert_eq!(report["plain"]["missedCriticalDependencies"], 1);
        assert_eq!(report["package"]["missedCriticalDependencies"], 0);
        assert_eq!(report["strongerPlain"]["estimatedIrrelevantTokens"], 42);
        trial.package.controls_digest = "c".repeat(64);
        assert!(trial.id().is_err());
        Ok(())
    }
}
