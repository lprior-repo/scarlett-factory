//! Live check of the observation vector table against PostgreSQL with pgvector.
//!
//! The Rust DDL, metadata indexes, and upsert build the table the original left
//! behind (`parity/observation-index.json` `rows`), the index names match what
//! PostgreSQL reports, and the `updateVector` / `deleteVectors` statements run.
//!
//! Opt-in: needs `PG_URL` and the pgvector extension. Run it with
//! `PGVECTOR_PREFIX=<pgvector destdir> scripts/pg-lab-run.sh cargo test --test observation_index_live -- --ignored`.

use bytes::BytesMut;
use mastra_embed::observation_index::{
    create_statements, ivfflat_lists, metadata_index_name, metadata_index_statement,
    namespace_index_name,
};
use mastra_embed::pgvector::{
    DeleteTarget, Filter, Statement, UpdateTarget, UpsertRow, delete_statement, update_statement,
    upsert_statements,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use tokio_postgres::types::{Format, IsNull, Type, to_sql_checked};
use tokio_postgres::{Client, NoTls, types::ToSql};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NAME: &str = "memory_observations_384";
const TABLE: &str = "\"memory_observations_384\"";
const VECTOR_TYPE: &str = "public.vector";
const DIMENSION: u32 = 384;
const NAMESPACE: &str = "default";

#[derive(Debug, Clone, PartialEq)]
struct Row {
    id: String,
    namespace: String,
    metadata: Value,
    embedding: Vec<f32>,
}

fn oracle() -> Result<Value, Box<dyn std::error::Error>> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/parity/observation-index.json");
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

/// One recorded original row: `(vector_id, namespace, metadata, embedding)`.
type RecordedRow = (String, String, Value, Vec<f64>);

fn recorded_rows(record: &Value) -> Result<Vec<RecordedRow>, Box<dyn std::error::Error>> {
    let rows = record["rows"].as_array().ok_or("rows must be an array")?;
    rows.iter()
        .map(|row| {
            let id = row["vector_id"]
                .as_str()
                .ok_or("vector_id must be a string")?;
            let namespace = row["namespace"]
                .as_str()
                .ok_or("namespace must be a string")?;
            let embedding = row["embedding"]
                .as_array()
                .ok_or("embedding must be an array")?
                .iter()
                .map(|v| v.as_f64().ok_or("embedding element must be a number"))
                .collect::<Result<Vec<f64>, _>>()?;
            Ok((
                id.to_owned(),
                namespace.to_owned(),
                row["metadata"].clone(),
                embedding,
            ))
        })
        .collect()
}

fn parse_embedding(text: &str) -> Result<Vec<f32>, Box<dyn std::error::Error>> {
    let inner = text
        .strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
        .ok_or("embedding text must be bracketed")?;
    inner.split(',').map(|v| Ok(v.parse::<f32>()?)).collect()
}

/// A parameter sent in text format with the server-inferred type, as the original
/// `pg` driver sends bind values. Typed `&str` binds cannot bind to `vector`.
#[derive(Debug)]
struct TextParam<'a>(&'a str);

impl ToSql for TextParam<'_> {
    fn to_sql(
        &self,
        _ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        out.extend_from_slice(self.0.as_bytes());
        Ok(IsNull::No)
    }
    fn accepts(_ty: &Type) -> bool {
        true
    }
    fn encode_format(&self, _ty: &Type) -> Format {
        Format::Text
    }
    to_sql_checked!();
}

async fn run(client: &Client, statements: &[Statement]) -> TestResult {
    for statement in statements {
        if statement.values.is_empty() {
            client.batch_execute(&statement.text).await?;
            continue;
        }
        let params: Vec<TextParam<'_>> = statement
            .values
            .iter()
            .map(|v| {
                v.as_str()
                    .map(TextParam)
                    .ok_or("bind value must be a string")
            })
            .collect::<Result<_, _>>()?;
        let refs: Vec<&(dyn ToSql + Sync)> =
            params.iter().map(|p| p as &(dyn ToSql + Sync)).collect();
        client.execute(statement.text.as_str(), &refs).await?;
    }
    Ok(())
}

async fn fetch(client: &Client) -> Result<Vec<Row>, Box<dyn std::error::Error>> {
    let query =
        format!("SELECT vector_id, namespace, metadata::text, embedding::text FROM {TABLE}");
    let mut rows = client
        .query(query.as_str(), &[])
        .await?
        .iter()
        .map(|r| {
            let metadata: String = r.get(2);
            let embedding: String = r.get(3);
            Ok(Row {
                id: r.get(0),
                namespace: r.get(1),
                metadata: serde_json::from_str(&metadata)?,
                embedding: parse_embedding(&embedding)?,
            })
        })
        .collect::<Result<Vec<Row>, Box<dyn std::error::Error>>>()?;
    rows.sort_by(|a, b| (&a.id, &a.namespace).cmp(&(&b.id, &b.namespace)));
    Ok(rows)
}

fn row_by_id<'a>(rows: &'a [Row], id: &str) -> Result<&'a Row, Box<dyn std::error::Error>> {
    rows.iter()
        .find(|r| r.id == id)
        .ok_or_else(|| format!("row {id} missing").into())
}

/// The URL `scripts/pg-lab-run.sh` creates its throwaway database under. The test
/// drops and recreates a table, so it runs only against exactly this database.
const PG_LAB_TEST_URL: &str =
    "postgres://factory:factory@127.0.0.1:54339/scarlett_pg_workflow_test";

#[tokio::test(flavor = "current_thread")]
#[ignore = "needs PG_URL and pgvector; run via scripts/pg-lab-run.sh"]
async fn observation_table_matches_recorded_rows_and_mutations() -> TestResult {
    let url = std::env::var("PG_URL")?;
    if std::env::var("SCARLETT_PG_WORKFLOW_DISPOSABLE_DB").as_deref() != Ok("yes") {
        return Err("refusing to drop tables: set SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes (scripts/pg-lab-run.sh does)".into());
    }
    if url != PG_LAB_TEST_URL {
        return Err(format!("refusing to drop tables: PG_URL must be {PG_LAB_TEST_URL} (scripts/pg-lab-run.sh sets it)").into());
    }
    let (client, connection) = tokio_postgres::connect(&url, NoTls).await?;
    let connection_task = tokio::spawn(connection);

    client
        .batch_execute(&format!(
            "DROP TABLE IF EXISTS {TABLE}; CREATE EXTENSION IF NOT EXISTS vector;"
        ))
        .await?;
    for sql in create_statements(NAME, VECTOR_TYPE, DIMENSION, ivfflat_lists(0)) {
        client.batch_execute(&sql).await?;
    }
    for field in ["resource_id", "thread_id"] {
        client
            .batch_execute(&metadata_index_statement(NAME, field)?)
            .await?;
    }

    let record = oracle()?;
    let recorded = recorded_rows(&record)?;
    let namespaces: BTreeSet<&str> = recorded.iter().map(|r| r.1.as_str()).collect();
    for namespace in namespaces {
        let subset: Vec<&RecordedRow> = recorded.iter().filter(|r| r.1 == namespace).collect();
        let rows: Vec<UpsertRow<'_>> = subset
            .iter()
            .map(|r| UpsertRow {
                id: &r.0,
                vector: &r.3,
                metadata: &r.2,
            })
            .collect();
        run(
            &client,
            &upsert_statements(TABLE, VECTOR_TYPE, namespace, &rows),
        )
        .await?;
    }

    let live = fetch(&client).await?;
    let mut expected: Vec<Row> = recorded
        .iter()
        .map(|r| Row {
            id: r.0.clone(),
            namespace: r.1.clone(),
            metadata: r.2.clone(),
            embedding: r.3.iter().map(|x| *x as f32).collect(),
        })
        .collect();
    expected.sort_by(|a, b| (&a.id, &a.namespace).cmp(&(&b.id, &b.namespace)));
    assert_eq!(
        live, expected,
        "live rows must match the recorded original rows"
    );

    let index_rows = client
        .query(
            "SELECT indexname FROM pg_indexes WHERE tablename = $1",
            &[&NAME],
        )
        .await?;
    let mut indexes: Vec<String> = index_rows.iter().map(|r| r.get(0)).collect();
    indexes.sort();
    let mut expected_indexes = vec![
        format!("{NAME}_vector_idx"),
        format!("{NAME}_pkey"),
        namespace_index_name(NAME),
        metadata_index_name(NAME, "resource_id")?,
        metadata_index_name(NAME, "thread_id")?,
    ];
    expected_indexes.sort();
    assert_eq!(
        indexes, expected_indexes,
        "index names as PostgreSQL reports them"
    );

    let first = expected[0].clone();
    let updated_vector = vec![0.5_f64; DIMENSION as usize];
    let updated_metadata = json!({"resource_id": "res-updated", "thread_id": "thread-a"});
    let update = update_statement(
        TABLE,
        VECTOR_TYPE,
        NAMESPACE,
        UpdateTarget::Id(&first.id),
        Some(&updated_vector),
        Some(&updated_metadata),
    )?;
    run(&client, std::slice::from_ref(&update)).await?;
    let after_update = fetch(&client).await?;
    let changed = row_by_id(&after_update, &first.id)?;
    assert_eq!(
        changed.metadata, updated_metadata,
        "updateVector sets metadata"
    );
    assert_eq!(
        changed.embedding,
        vec![0.5_f32; DIMENSION as usize],
        "updateVector sets vector"
    );

    let filter = [Filter::Eq {
        key: "thread_id".to_owned(),
        value: json!("thread-a"),
    }];
    let by_filter = update_statement(
        TABLE,
        VECTOR_TYPE,
        NAMESPACE,
        UpdateTarget::Filter(&filter),
        None,
        Some(&json!({"resource_id": "res-by-filter", "thread_id": "thread-a"})),
    )?;
    run(&client, std::slice::from_ref(&by_filter)).await?;
    let after_filter = fetch(&client).await?;
    for row in after_filter
        .iter()
        .filter(|r| r.metadata["thread_id"] == "thread-a")
    {
        assert_eq!(
            row.metadata["resource_id"], "res-by-filter",
            "filter update reaches {}",
            row.id
        );
    }

    let second = expected[1].clone();
    let delete_one = delete_statement(TABLE, NAMESPACE, DeleteTarget::Ids(&[second.id.as_str()]))?;
    run(&client, std::slice::from_ref(&delete_one)).await?;
    let after_delete = fetch(&client).await?;
    assert_eq!(
        after_delete.len(),
        expected.len() - 1,
        "deleteVectors by id removes one row"
    );
    assert!(
        after_delete.iter().all(|r| r.id != second.id),
        "deleted id is gone"
    );

    let delete_all = delete_statement(TABLE, NAMESPACE, DeleteTarget::Namespace)?;
    run(&client, std::slice::from_ref(&delete_all)).await?;
    assert!(
        fetch(&client).await?.is_empty(),
        "namespace delete clears the namespace"
    );

    drop(client);
    connection_task.await??;
    Ok(())
}
