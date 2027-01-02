use super::{ReviewTools, SOURCE};
use scarlett_runtime::turn::thread_history::WIRE_TOOL_RESULT_MAX_BYTES;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    #[serde(default)]
    offset: usize,
}

impl ReviewTools {
    // Progress belongs to one prepared checkout, never to a card across pushes.
    // Replays may overlap the prefix already served, but cannot skip a byte.
    pub(super) fn source_page(&self, args: &Value) -> Result<Value, String> {
        let Page { offset } = Page::deserialize(args).map_err(|e| e.to_string())?;
        let mut progress = self.progress.lock().map_err(|e| e.to_string())?;
        let through = progress.unwrap_or_default();
        let contract = self.contract.as_ref().map(|contract| json!({
            "version":contract.version, "clause":contract.clause, "hypothesis":contract.hypothesis,
            "clauses":contract.draft["contract"]["clauses"],
            "verification":contract.draft.get("verification"),
        }));
        let diff = &self.change.diff;
        if offset > through || !diff.is_char_boundary(offset) {
            return Err(format!(
                "Read factory_review_source at offset {through} next"
            ));
        }
        // JSON escaping can expand a single byte up to sixfold. Check the
        // actual serialized result against the controller's wire limit.
        for shift in 0..=4 {
            let end = diff.floor_char_boundary(
                (offset + (WIRE_TOOL_RESULT_MAX_BYTES >> shift)).min(diff.len()),
            );
            let next = (end < diff.len()).then_some(end);
            let page = json!({"base":self.change.base,"head":self.change.head,
                "offset":offset,"nextOffset":next,"diff":&diff[offset..end],
                "truncated":next.is_some() || self.change.truncated,
                "mutationRequired":self.needs_mutation,"changedTests":self.test_diff.changed,"contract":contract});
            if page.to_string().len() <= WIRE_TOOL_RESULT_MAX_BYTES {
                *progress = Some(through.max(end));
                return Ok(page);
            }
        }
        Err("Review metadata exceeds the tool result budget".into())
    }

    pub(super) fn require_complete_source(&self) -> Result<(), String> {
        if self.change.truncated {
            return Err("Cannot record a verdict on an incomplete diff".into());
        }
        let progress = *self.progress.lock().map_err(|e| e.to_string())?;
        if self.offers(SOURCE) && progress != Some(self.change.diff.len()) {
            return Err(format!(
                "Read the entire diff before recording a verdict. Call factory_review_source at offset {} next",
                progress.unwrap_or_default()
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::turn_review::tests::review_tools;
    use scarlett_runtime::turn::thread_history::truncate_wire_tool_result;

    #[tokio::test]
    async fn review_source_requires_contiguous_wire_pages_for_this_head() -> Result<(), String> {
        let mut tools = review_tools("first");
        tools.offered.push(SOURCE.into());
        tools.change.diff = "\"\\\n\t💜".repeat(20_000);
        let mut read = String::new();
        let first = tools.source_page(&json!({}))?;
        assert!(tools.source_page(&json!({"offset":100000})).is_err());
        let verdict = json!({"verdict":"approve","findings":"checked","reviewedHeadSha":"first",
            "acceptanceTests":{"weakened":"clear","skipped":"clear","specialCased":"clear"},
            "rubric":super::super::rubric::fixture(true)});
        assert!(matches!(tools.record(&verdict).await,Err(e) if e.contains("entire diff")));
        let mut newer = review_tools("second");
        newer.offered.push(SOURCE.into());
        newer.change.diff = tools.change.diff.clone();
        assert!(
            newer
                .source_page(&json!({"offset":first["nextOffset"]}))
                .is_err()
        );
        assert!(matches!(newer.record(&verdict).await,Err(e) if e.contains("second")));
        for _ in 0..32 {
            let page = tools.source_page(&json!({"offset":read.len()}))?;
            let wire = truncate_wire_tool_result(&page, WIRE_TOOL_RESULT_MAX_BYTES);
            let actual: Value = serde_json::from_str(&wire).map_err(|e| e.to_string())?;
            assert_eq!(actual["head"], "first");
            read.push_str(actual["diff"].as_str().ok_or("missing diff")?);
            if actual["nextOffset"].is_null() {
                break;
            }
            assert_eq!(actual["nextOffset"], read.len());
        }
        assert_eq!(read, tools.change.diff);
        assert_eq!(tools.source_page(&json!({}))?, first);
        tools.require_complete_source()?;
        assert!(newer.require_complete_source().is_err());
        Ok(())
    }
}
