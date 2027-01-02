use serde_json::Value;
use std::collections::BTreeSet;

pub(super) fn validate_manifest(baseline: &Value, candidate: &Value, manifest: &Value, digest: &str) -> Result<(), String> {
    let parse_time = |key: &str| {
        manifest[key].as_str().and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .ok_or_else(|| format!("invalid manifest {key}"))
    };
    let start = parse_time("observation_start")?;
    let end = parse_time("observation_end")?;
    let duration = end.signed_duration_since(start).num_milliseconds();
    if duration <= 0 {
        return Err("invalid manifest observation interval".into());
    }
    let hours = duration as f64 / 3_600_000.0;
    for report in [baseline, candidate] {
        if report["manifest_sha256"].as_str() != Some(digest)
            || report["workload"] != manifest["workload"]
            || report["observation_start"] != manifest["observation_start"]
            || report["observation_end"] != manifest["observation_end"]
            || report["window_hours"].as_f64().is_none_or(|value| (value - hours).abs() > 1e-9)
        {
            return Err("cohort differs from pinned trial manifest".into());
        }
    }
    Ok(())
}

pub(super) fn validate(baseline: &Value, candidate: &Value) -> Result<(), String> {
    let left = &baseline["workload"];
    let right = &candidate["workload"];
    if left != right || !left.is_object() {
        return Err("workload manifests missing or different".into());
    }
    let items = left["items"].as_array().ok_or("workload items missing")?;
    if items.is_empty() || items.len() > 10_000 {
        return Err("workload size invalid".into());
    }
    let mut ids = BTreeSet::new();
    let mut categories = BTreeSet::new();
    for item in items {
        let id = item["id"]
            .as_str()
            .filter(|v| !v.trim().is_empty())
            .ok_or("work item id missing")?;
        let category = item["category"].as_str().ok_or("work category missing")?;
        if !ids.insert(id)
            || !matches!(
                category,
                "maintenance" | "feature" | "defect" | "performance" | "verification"
            )
        {
            return Err("duplicate work item or invalid category".into());
        }
        categories.insert(category);
        for key in ["revision", "clauses", "gates"] {
            if item[key].as_str().is_none_or(|v| v.trim().is_empty()) {
                return Err(format!("work item {key} missing"));
            }
        }
        if item["weight"].as_u64().is_none_or(|weight| weight == 0) {
            return Err("work item weight missing".into());
        }
    }
    if categories.len() != 5 {
        return Err("workload categories incomplete".into());
    }
    for report in [baseline, candidate] {
        let quality = &report["quality"];
        for key in ["accepted", "escaped_defects", "rollbacks", "unresolved"] {
            if quality[key].as_u64().is_none() {
                return Err(format!("quality evidence {key} missing"));
            }
        }
        if quality["independent_acceptance"] != true {
            return Err("independent acceptance evidence missing".into());
        }
    }
    if baseline["quality"] != candidate["quality"] {
        return Err("quality outcomes differ".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{validate, validate_manifest};
    use serde_json::json;

    fn report() -> serde_json::Value {
        let items: Vec<_> = ["maintenance", "feature", "defect", "performance", "verification"]
            .into_iter().map(|category| json!({"id":category,"category":category,"revision":"abc","clauses":"c","gates":"g","weight":1})).collect();
        json!({"workload":{"items":items},"quality":{"accepted":5,"escaped_defects":0,"rollbacks":0,"unresolved":0,"independent_acceptance":true}})
    }

    #[test]
    fn comparison_rejects_matching_reports_that_drift_from_pinned_manifest() {
        let manifest = json!({"observation_start":"2030-01-01T00:00:00Z", "observation_end":"2030-01-02T00:00:00Z", "workload": report()["workload"]});
        let mut cohort = report();
        cohort["manifest_sha256"] = json!("digest");
        cohort["observation_start"] = manifest["observation_start"].clone();
        cohort["observation_end"] = manifest["observation_end"].clone();
        cohort["window_hours"] = json!(24.0);
        assert!(validate_manifest(&cohort, &cohort, &manifest, "digest").is_ok());
        for key in ["revision", "clauses", "weight", "gates"] {
            let mut changed = cohort.clone();
            changed["workload"]["items"][0][key] = json!("changed");
            assert!(validate_manifest(&changed, &changed, &manifest, "digest").is_err());
        }
        let mut changed = cohort.clone();
        changed["observation_end"] = json!("2030-01-03T00:00:00Z");
        assert!(validate_manifest(&changed, &changed, &manifest, "digest").is_err());
        changed = cohort.clone();
        changed["window_hours"] = json!(25.0);
        assert!(validate_manifest(&changed, &changed, &manifest, "digest").is_err());
    }

    #[test]
    fn comparison_requires_matching_work_and_quality() {
        let base = report();
        assert!(validate(&base, &base).is_ok());
        let mut changed = base.clone();
        changed["workload"]["items"][0]["revision"] = json!("other");
        assert!(validate(&base, &changed).is_err());
        changed = base.clone();
        changed["quality"]["escaped_defects"] = json!(1);
        assert!(validate(&base, &changed).is_err());
        changed = base.clone();
        changed["quality"]["independent_acceptance"] = json!(false);
        assert!(validate(&changed, &changed).is_err());
        changed = base.clone();
        changed["workload"]["items"][0]["category"] = json!("feature");
        assert!(validate(&changed, &changed).is_err());
    }
}
