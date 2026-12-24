use super::*;
use crate::units::factory_json_schema::schema_issues;

/// The schemas a dataset asks its items to follow. Without one, anything goes.
pub(super) struct ItemSchemas {
    input: Option<Value>,
    ground_truth: Option<Value>,
}

impl ItemSchemas {
    /// Read under the dataset lock, so an item cannot slip in while the schema changes.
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

    /// Checks the fields `item` carries, so an update is judged only on what it changes.
    pub(super) fn check(&self, item: &Value) -> Result<(), String> {
        self.check_at(item, "")
    }

    /// Names the items by position; one bad item refuses the whole batch.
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
