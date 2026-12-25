use crate::contracts::js_whitespace;

pub fn resolve_model_id<'a>(
    candidates: impl IntoIterator<Item = Option<&'a str>>,
) -> Option<&'a str> {
    candidates
        .into_iter()
        .flatten()
        .find(|candidate| !candidate.trim_matches(js_whitespace).is_empty())
}

#[cfg(test)]
mod tests {
    use super::resolve_model_id;
    use serde_json::{Value, json};

    #[test]
    fn matches_pinned_model_identity_precedence() -> Result<(), Box<dyn std::error::Error>> {
        for line in
            include_str!("../../tests/contracts/fixtures/observability_model_id.jsonl").lines()
        {
            let case: Value = serde_json::from_str(line)?;
            let candidates = case["inputs"]
                .as_array()
                .ok_or_else(|| std::io::Error::other("invalid model identity fixture"))?;
            let actual = resolve_model_id(candidates.iter().map(Value::as_str));
            assert_eq!(json!(actual), case["output"], "{}", case["inputs"]);
        }
        Ok(())
    }
}
