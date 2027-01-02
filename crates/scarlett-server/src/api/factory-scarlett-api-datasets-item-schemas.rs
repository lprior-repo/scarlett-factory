use super::*;
use crate::units::factory_json_schema::schema_issues;

pub(super) struct ItemSchemas {
    input: Option<Value>,
    ground_truth: Option<Value>,
}

impl ItemSchemas {
    pub(super) async fn load(
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        dataset_id: &str,
    ) -> sqlx::Result<Self> {
        let (input, ground_truth) = sqlx::query_as::<_, (Option<Value>, Option<Value>)>(
            r#"SELECT NULLIF("inputSchema",'null'::jsonb),NULLIF("groundTruthSchema",'null'::jsonb) FROM scarlett_datasets WHERE id=$1"#,
        )
        .bind(dataset_id)
        .fetch_one(&mut **tx)
        .await?;
        Ok(Self {
            input,
            ground_truth,
        })
    }

    pub(super) fn changed_by(&self, patch: &Value) -> Option<Self> {
        let changed = |field: &str, stored: &Option<Value>| {
            patch
                .get(field)
                .map(|next| (!next.is_null()).then(|| next.clone()))
                .filter(|next| next != stored)
        };
        let input = changed("inputSchema", &self.input);
        let ground_truth = changed("groundTruthSchema", &self.ground_truth);
        if input.is_none() && ground_truth.is_none() {
            return None;
        }
        Some(Self {
            input: input.unwrap_or_else(|| self.input.clone()),
            ground_truth: ground_truth.unwrap_or_else(|| self.ground_truth.clone()),
        })
    }

    pub(super) fn errors(
        &self,
        input: &Value,
        ground_truth: Option<&Value>,
    ) -> Option<(&'static str, Vec<Value>)> {
        [
            ("input", &self.input, Some(input)),
            ("groundTruth", &self.ground_truth, ground_truth),
        ]
        .into_iter()
        .find_map(|(field, schema, value)| {
            let issues = schema_issues(value?, schema.as_ref()?, "");
            (!issues.is_empty()).then(|| {
                (
                    field,
                    issues
                        .iter()
                        .take(5)
                        .map(|issue| pointer_issue(issue))
                        .collect(),
                )
            })
        })
    }

    pub(super) fn check(&self, item: &Value) -> Result<(), String> {
        self.check_at(item, "")
    }

    pub(super) fn check_batch(&self, items: &[Value]) -> Result<(), String> {
        items
            .iter()
            .enumerate()
            .try_for_each(|(index, item)| self.check_at(item, &format!("items[{index}].")))
    }

    fn check_at(&self, item: &Value, prefix: &str) -> Result<(), String> {
        let mut issues = Vec::new();
        for (field, schema) in [("input", &self.input), ("groundTruth", &self.ground_truth)] {
            if let (Some(schema), Some(value)) = (schema, item.get(field)) {
                issues.extend(schema_issues(value, schema, &format!("{prefix}{field}")));
            }
        }
        if issues.is_empty() {
            return Ok(());
        }
        Err(format!(
            "Dataset item does not match the dataset schema: {}",
            issues.join("; ")
        ))
    }
}

fn pointer_issue(issue: &str) -> Value {
    let (path, message) = issue.split_once(": ").unwrap_or(("", issue));
    let pointer = path
        .trim_start_matches('.')
        .replace(['.', '['], "/")
        .replace(']', "");
    json!({"path":format!("/{}", pointer.trim_start_matches('/')),"code":"custom","message":message})
}
