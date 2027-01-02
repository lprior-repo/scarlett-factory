use serde_json::Value;
use std::collections::BTreeSet;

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
    use super::validate;
    use serde_json::json;

    fn report() -> serde_json::Value {
        let items: Vec<_> = ["maintenance", "feature", "defect", "performance", "verification"]
            .into_iter().map(|category| json!({"id":category,"category":category,"revision":"abc","clauses":"c","gates":"g","weight":1})).collect();
        json!({"workload":{"items":items},"quality":{"accepted":5,"escaped_defects":0,"rollbacks":0,"unresolved":0,"independent_acceptance":true}})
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
