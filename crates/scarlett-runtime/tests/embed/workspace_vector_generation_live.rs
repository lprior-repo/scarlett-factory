use std::{
    error::Error,
    time::{SystemTime, UNIX_EPOCH},
};

#[path = "workspace_vector_generation.rs"]
mod workspace_vector_generation;
use workspace_vector_generation::{
    Document, Error as GenerationError, PublishOutcome, StageOutcome, begin_generation,
    ensure_schema, publish_generation, published_documents, published_head, stage_documents,
};
use serde_json::json;
use tokio_postgres::{Client, NoTls};

type TestResult = Result<(), Box<dyn Error>>;

async fn connect() -> Result<Client, Box<dyn Error>> {
    if std::env::var("MASTRA_WORKSPACE_VECTOR_DISPOSABLE_DB").as_deref() != Ok("yes") {
        return Err(
            "workspace-vector test requires MASTRA_WORKSPACE_VECTOR_DISPOSABLE_DB=yes".into(),
        );
    }
    let url = std::env::var("MASTRA_WORKSPACE_VECTOR_TEST_URL")?;
    let (_, target) = url
        .split_once("://")
        .ok_or("workspace-vector test URL must be a PostgreSQL URL")?;
    let (authority, path) = target
        .split_once('/')
        .ok_or("workspace-vector test URL must include a database name")?;
    let authority_host = authority
        .rsplit('@')
        .next()
        .ok_or("database host is missing")?;
    let local_host = authority_host == "localhost"
        || authority_host.starts_with("localhost:")
        || authority_host == "127.0.0.1"
        || authority_host.starts_with("127.0.0.1:")
        || authority_host == "[::1]"
        || authority_host.starts_with("[::1]:");
    let database = path
        .split(['?', '/'])
        .next()
        .ok_or("database name is missing")?;
    if !local_host || !database.starts_with("scratch_") {
        return Err("workspace-vector test URL must target a local scratch_* database".into());
    }
    let (client, connection) = tokio_postgres::connect(&url, NoTls).await?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    Ok(client)
}

fn workspace_id() -> Result<String, Box<dyn Error>> {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    Ok(format!(
        "workspace-vector-test-{}-{nanos}",
        std::process::id()
    ))
}

#[tokio::test]
#[ignore = "requires an explicitly disposable PostgreSQL database"]
async fn staged_generation_survives_reopen_is_invisible_then_publishes_with_cas() -> TestResult {
    let workspace = workspace_id()?;
    let first_vector = [0.25_f32, 0.75_f32];
    let stale_vector = [0.5_f32, 0.5_f32];
    let first_metadata = json!({"path":"first.txt"});
    let stale_metadata = json!({"path":"stale.txt"});

    let mut client = connect().await?;
    ensure_schema(&client).await?;
    begin_generation(&mut client, &workspace, "generation-1", None, 1).await?;
    begin_generation(&mut client, &workspace, "generation-stale", None, 1).await?;
    assert_eq!(
        stage_documents(
            &mut client,
            &workspace,
            "generation-1",
            &[Document {
                id: "first",
                embedding: &first_vector,
                metadata: &first_metadata
            }],
        )
        .await?,
        StageOutcome::Staged,
    );
    assert_eq!(
        stage_documents(
            &mut client,
            &workspace,
            "generation-stale",
            &[Document {
                id: "stale",
                embedding: &stale_vector,
                metadata: &stale_metadata
            }],
        )
        .await?,
        StageOutcome::Staged,
    );
    assert!(published_head(&client, &workspace).await?.is_none());
    drop(client);

    let mut reopened = connect().await?;
    assert!(published_head(&reopened, &workspace).await?.is_none());
    assert_eq!(
        stage_documents(
            &mut reopened,
            &workspace,
            "generation-1",
            &[Document {
                id: "first",
                embedding: &first_vector,
                metadata: &first_metadata
            }],
        )
        .await?,
        StageOutcome::AlreadyStaged,
    );
    assert_eq!(
        publish_generation(&mut reopened, &workspace, "generation-1").await?,
        PublishOutcome::Published,
    );
    assert_eq!(
        publish_generation(&mut reopened, &workspace, "generation-1").await?,
        PublishOutcome::AlreadyPublished,
    );
    let published = published_documents(&reopened, &workspace).await?;
    assert_eq!(published.len(), 1);
    assert_eq!(published[0].id, "first");
    assert_eq!(published[0].embedding, first_vector);
    assert_eq!(published[0].metadata, first_metadata);

    let stale = publish_generation(&mut reopened, &workspace, "generation-stale").await;
    assert!(matches!(
        &stale,
        Err(GenerationError::StaleHead { expected: None, actual: Some(actual) }) if actual == "generation-1"
    ));
    assert_eq!(
        published_head(&reopened, &workspace).await?.as_deref(),
        Some("generation-1")
    );
    let changed_contents = stage_documents(
        &mut reopened,
        &workspace,
        "generation-1",
        &[Document {
            id: "first",
            embedding: &stale_vector,
            metadata: &first_metadata,
        }],
    )
    .await;
    assert!(matches!(
        &changed_contents,
        Err(GenerationError::DocumentConflict { document_id }) if document_id == "first"
    ));

    let second_vector = [0.125_f32, 0.875_f32];
    let second_metadata = json!({"path":"second.txt"});
    begin_generation(
        &mut reopened,
        &workspace,
        "generation-2",
        Some("generation-1"),
        1,
    )
    .await?;
    begin_generation(&mut reopened, &workspace, "generation-conflict", None, 1).await?;
    stage_documents(
        &mut reopened,
        &workspace,
        "generation-conflict",
        &[Document {
            id: "conflict",
            embedding: &stale_vector,
            metadata: &stale_metadata,
        }],
    )
    .await?;
    let stale_cas = publish_generation(&mut reopened, &workspace, "generation-conflict").await;
    assert!(matches!(
        &stale_cas,
        Err(GenerationError::StaleHead { expected: None, actual: Some(actual) }) if actual == "generation-1"
    ));
    assert_eq!(
        published_head(&reopened, &workspace).await?.as_deref(),
        Some("generation-1")
    );
    assert_eq!(
        stage_documents(
            &mut reopened,
            &workspace,
            "generation-2",
            &[Document {
                id: "second",
                embedding: &second_vector,
                metadata: &second_metadata
            }],
        )
        .await?,
        StageOutcome::Staged,
    );
    assert_eq!(
        publish_generation(&mut reopened, &workspace, "generation-2").await?,
        PublishOutcome::Published,
    );
    assert_eq!(
        published_head(&reopened, &workspace).await?.as_deref(),
        Some("generation-2")
    );
    let latest = published_documents(&reopened, &workspace).await?;
    assert_eq!(latest.len(), 1);
    assert_eq!(latest[0].id, "second");

    reopened
        .execute(
            "DELETE FROM public.mastra_workspace_vector_heads WHERE workspace_id = $1",
            &[&workspace],
        )
        .await?;
    reopened
        .execute(
            "DELETE FROM public.mastra_workspace_vector_generations WHERE workspace_id = $1",
            &[&workspace],
        )
        .await?;
    Ok(())
}
