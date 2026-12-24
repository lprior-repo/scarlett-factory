use std::collections::BTreeSet;

use serde_json::{Value, json};
use tokio_postgres::{Client, Transaction, types::{Json, ToSql}};

const MAX_GENERATION_COMPONENTS: usize = 8_388_608;
const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS public.mastra_workspace_vector_generations (
    workspace_id TEXT NOT NULL,
    generation_id TEXT NOT NULL,
    expected_head_id TEXT,
    expected_document_count INTEGER NOT NULL CHECK (expected_document_count BETWEEN 0 AND 10000),
    dimension INTEGER,
    state TEXT NOT NULL CHECK (state IN ('staging', 'published')),
    PRIMARY KEY (workspace_id, generation_id)
);
CREATE TABLE IF NOT EXISTS public.mastra_workspace_vector_generation_documents (
    workspace_id TEXT NOT NULL,
    generation_id TEXT NOT NULL,
    document_id TEXT NOT NULL,
    embedding JSONB NOT NULL CHECK (jsonb_typeof(embedding) = 'array'),
    metadata JSONB NOT NULL,
    PRIMARY KEY (workspace_id, generation_id, document_id),
    FOREIGN KEY (workspace_id, generation_id)
        REFERENCES public.mastra_workspace_vector_generations (workspace_id, generation_id)
        ON DELETE CASCADE
);
CREATE TABLE IF NOT EXISTS public.mastra_workspace_vector_heads (
    workspace_id TEXT PRIMARY KEY,
    generation_id TEXT NOT NULL,
    FOREIGN KEY (workspace_id, generation_id)
        REFERENCES public.mastra_workspace_vector_generations (workspace_id, generation_id)
);
"#;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("PostgreSQL workspace-vector operation failed")]
    Database(#[from] tokio_postgres::Error),
    #[error("Workspace, generation, and document IDs must be non-empty and at most 1024 bytes")]
    InvalidIdentity,
    #[error("Vector must contain between 1 and 65536 finite values")]
    InvalidVector,
    #[error("Generation may contain at most 10000 documents")]
    TooManyDocuments,
    #[error("Generation embeddings exceed the 8388608-component limit")]
    TooManyComponents,
    #[error("Document IDs must be unique within a stage batch")]
    DuplicateDocumentId,
    #[error("Vectors in a generation must have the same dimension")]
    DimensionMismatch,
    #[error("Generation identity was reused with a different expected published head")]
    GenerationIdentityConflict,
    #[error("Generation {generation_id:?} was not created for workspace {workspace_id:?}")]
    GenerationNotFound {
        workspace_id: String,
        generation_id: String,
    },
    #[error("Generation is already published and cannot be staged")]
    GenerationClosed,
    #[error("Generation document {document_id:?} was staged with different contents")]
    DocumentConflict { document_id: String },
    #[error("Published workspace head changed; expected {expected:?}, found {actual:?}")]
    StaleHead {
        expected: Option<String>,
        actual: Option<String>,
    },
    #[error("Stored vector document was invalid")]
    InvalidStoredDocument,
}

#[derive(Clone, Copy, Debug)]
pub struct Document<'a> {
    pub id: &'a str,
    pub embedding: &'a [f32],
    pub metadata: &'a Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PublishedDocument {
    pub id: String,
    pub embedding: Vec<f32>,
    pub metadata: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageOutcome {
    Staged,
    AlreadyStaged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublishOutcome {
    Published,
    AlreadyPublished,
}

pub async fn ensure_schema(client: &Client) -> Result<(), Error> {
    client.batch_execute(SCHEMA).await?;
    Ok(())
}

pub async fn begin_generation(
    client: &mut Client,
    workspace_id: &str,
    generation_id: &str,
    expected_head_id: Option<&str>,
    expected_document_count: usize,
) -> Result<(), Error> {
    validate_identity(workspace_id, generation_id)?;
    validate_optional_id(expected_head_id)?;
    let expected_document_count = i32::try_from(expected_document_count)
        .ok()
        .filter(|count| (0..=10_000).contains(count))
        .ok_or(Error::TooManyDocuments)?;
    let tx = client.transaction().await?;
    tx.execute(
        "INSERT INTO public.mastra_workspace_vector_generations (workspace_id, generation_id, expected_head_id, expected_document_count, state) VALUES ($1, $2, $3, $4, 'staging') ON CONFLICT (workspace_id, generation_id) DO NOTHING",
        &[&workspace_id as &(dyn ToSql + Sync), &generation_id as &(dyn ToSql + Sync), &expected_head_id as &(dyn ToSql + Sync), &expected_document_count as &(dyn ToSql + Sync)],
    )
    .await?;
    let row = tx
        .query_one(
            "SELECT expected_head_id, expected_document_count, state FROM public.mastra_workspace_vector_generations WHERE workspace_id = $1 AND generation_id = $2 FOR UPDATE",
            &[&workspace_id as &(dyn ToSql + Sync), &generation_id as &(dyn ToSql + Sync)],
        )
        .await?;
    let stored_head: Option<String> = row.try_get("expected_head_id")?;
    let stored_count: i32 = row.try_get("expected_document_count")?;
    let state: String = row.try_get("state")?;
    if stored_head.as_deref() != expected_head_id
        || stored_count != expected_document_count
        || !matches!(state.as_str(), "staging" | "published")
    {
        return Err(Error::GenerationIdentityConflict);
    }
    tx.commit().await?;
    Ok(())
}

async fn check_document_count(
    tx: &Transaction<'_>,
    workspace_id: &str,
    generation_id: &str,
    incoming_count: usize,
) -> Result<(), Error> {
    let expected: i32 = tx
        .query_one(
            "SELECT expected_document_count FROM public.mastra_workspace_vector_generations WHERE workspace_id = $1 AND generation_id = $2",
            &[&workspace_id as &(dyn ToSql + Sync), &generation_id as &(dyn ToSql + Sync)],
        )
        .await?
        .get("expected_document_count");
    let expected = usize::try_from(expected).map_err(|_| Error::GenerationIdentityConflict)?;
    if incoming_count > expected {
        return Err(Error::GenerationIdentityConflict);
    }
    Ok(())
}

pub async fn stage_documents(
    client: &mut Client,
    workspace_id: &str,
    generation_id: &str,
    documents: &[Document<'_>],
) -> Result<StageOutcome, Error> {
    validate_identity(workspace_id, generation_id)?;
    let dimension = validate_documents(documents)?;
    let tx = client.transaction().await?;
    let current_dimension = lock_staging_generation(&tx, workspace_id, generation_id).await?;
    check_document_count(&tx, workspace_id, generation_id, documents.len()).await?;
    let outcome = check_or_set_dimension(
        &tx,
        workspace_id,
        generation_id,
        current_dimension,
        dimension,
    )
    .await?;
    insert_documents(&tx, workspace_id, generation_id, documents).await?;
    verify_document_dimension(&tx, workspace_id, generation_id, dimension).await?;
    ensure_staged_count(&tx, workspace_id, generation_id).await?;
    tx.commit().await?;
    Ok(outcome)
}

async fn lock_staging_generation(
    tx: &Transaction<'_>,
    workspace_id: &str,
    generation_id: &str,
) -> Result<Option<i32>, Error> {
    let row = tx
        .query_opt(
            "SELECT dimension, state FROM public.mastra_workspace_vector_generations WHERE workspace_id = $1 AND generation_id = $2 FOR UPDATE",
            &[&workspace_id as &(dyn ToSql + Sync), &generation_id as &(dyn ToSql + Sync)],
        )
        .await?;
    let Some(row) = row else {
        return Err(Error::GenerationNotFound {
            workspace_id: workspace_id.to_owned(),
            generation_id: generation_id.to_owned(),
        });
    };
    let state: String = row.try_get("state")?;
    if state != "staging" {
        return Err(Error::GenerationClosed);
    }
    Ok(row.try_get("dimension")?)
}

async fn check_or_set_dimension(
    tx: &Transaction<'_>,
    workspace_id: &str,
    generation_id: &str,
    current: Option<i32>,
    incoming: Option<i32>,
) -> Result<StageOutcome, Error> {
    let Some(incoming) = incoming else {
        return Ok(StageOutcome::AlreadyStaged);
    };
    match current {
        Some(current) if current != incoming => Err(Error::DimensionMismatch),
        Some(_) => Ok(StageOutcome::AlreadyStaged),
        None => {
            tx.execute(
                "UPDATE public.mastra_workspace_vector_generations SET dimension = $3 WHERE workspace_id = $1 AND generation_id = $2 AND state = 'staging'",
                &[&workspace_id as &(dyn ToSql + Sync), &generation_id as &(dyn ToSql + Sync), &incoming as &(dyn ToSql + Sync)],
            )
            .await?;
            Ok(StageOutcome::Staged)
        }
    }
}

async fn verify_document_dimension(
    tx: &Transaction<'_>,
    workspace_id: &str,
    generation_id: &str,
    dimension: Option<i32>,
) -> Result<(), Error> {
    let Some(dimension) = dimension else {
        return Ok(());
    };
    let valid: bool = tx
        .query_one(
            "SELECT COALESCE(bool_and(jsonb_array_length(embedding) = $3), TRUE) FROM public.mastra_workspace_vector_generation_documents WHERE workspace_id = $1 AND generation_id = $2",
            &[&workspace_id as &(dyn ToSql + Sync), &generation_id as &(dyn ToSql + Sync), &dimension as &(dyn ToSql + Sync)],
        )
        .await?
        .get(0);
    if !valid {
        return Err(Error::DimensionMismatch);
    }
    Ok(())
}

async fn ensure_staged_count(
    tx: &Transaction<'_>,
    workspace_id: &str,
    generation_id: &str,
) -> Result<(), Error> {
    let valid: bool = tx
        .query_one(
            "SELECT expected_document_count >= (SELECT COUNT(*) FROM public.mastra_workspace_vector_generation_documents WHERE workspace_id = $1 AND generation_id = $2) FROM public.mastra_workspace_vector_generations WHERE workspace_id = $1 AND generation_id = $2",
            &[&workspace_id as &(dyn ToSql + Sync), &generation_id as &(dyn ToSql + Sync)],
        )
        .await?
        .get(0);
    if !valid {
        return Err(Error::GenerationIdentityConflict);
    }
    Ok(())
}

async fn insert_documents(
    tx: &Transaction<'_>,
    workspace_id: &str,
    generation_id: &str,
    documents: &[Document<'_>],
) -> Result<(), Error> {
    for document in documents {
        let embedding = Json(json!(document.embedding));
        let metadata = Json(document.metadata);
        let saved = tx
            .query_opt(
                "INSERT INTO public.mastra_workspace_vector_generation_documents (workspace_id, generation_id, document_id, embedding, metadata) VALUES ($1, $2, $3, $4, $5) ON CONFLICT (workspace_id, generation_id, document_id) DO UPDATE SET embedding = EXCLUDED.embedding, metadata = EXCLUDED.metadata WHERE public.mastra_workspace_vector_generation_documents.embedding = EXCLUDED.embedding AND public.mastra_workspace_vector_generation_documents.metadata = EXCLUDED.metadata RETURNING document_id",
                &[&workspace_id, &generation_id, &document.id, &embedding, &metadata],
            )
            .await?;
        if saved.is_none() {
            return Err(Error::DocumentConflict {
                document_id: document.id.to_owned(),
            });
        }
    }
    Ok(())
}

pub async fn publish_generation(
    client: &mut Client,
    workspace_id: &str,
    generation_id: &str,
) -> Result<PublishOutcome, Error> {
    validate_identity(workspace_id, generation_id)?;
    let tx = client.transaction().await?;
    let generation = tx
        .query_opt(
            "SELECT expected_head_id, expected_document_count, state, dimension FROM public.mastra_workspace_vector_generations WHERE workspace_id = $1 AND generation_id = $2 FOR UPDATE",
            &[&workspace_id as &(dyn ToSql + Sync), &generation_id as &(dyn ToSql + Sync)],
        )
        .await?;
    let Some(generation) = generation else {
        return Err(Error::GenerationNotFound {
            workspace_id: workspace_id.to_owned(),
            generation_id: generation_id.to_owned(),
        });
    };
    let expected: Option<String> = generation.try_get("expected_head_id")?;
    let state: String = generation.try_get("state")?;
    let dimension: Option<i32> = generation.try_get("dimension")?;
    let expected_count: i32 = generation.try_get("expected_document_count")?;
    if state == "published" {
        tx.commit().await?;
        return Ok(PublishOutcome::AlreadyPublished);
    }
    if state != "staging" || (expected_count > 0 && dimension.is_none()) {
        return Err(Error::GenerationClosed);
    }
    let actual_count: i64 = tx
        .query_one(
            "SELECT COUNT(*) FROM public.mastra_workspace_vector_generation_documents WHERE workspace_id = $1 AND generation_id = $2",
            &[&workspace_id as &(dyn ToSql + Sync), &generation_id as &(dyn ToSql + Sync)],
        )
        .await?
        .get(0);
    if actual_count != i64::from(expected_count) {
        return Err(Error::GenerationIdentityConflict);
    }
    compare_and_swap_head(&tx, workspace_id, generation_id, expected.as_deref()).await?;
    mark_generation_published(&tx, workspace_id, generation_id).await?;
    tx.commit().await?;
    Ok(PublishOutcome::Published)
}

async fn compare_and_swap_head(
    tx: &Transaction<'_>,
    workspace_id: &str,
    generation_id: &str,
    expected_head: Option<&str>,
) -> Result<(), Error> {
    let saved = tx
        .query_opt(
            "INSERT INTO public.mastra_workspace_vector_heads AS head (workspace_id, generation_id) SELECT $1, $2 WHERE $3::text IS NULL OR EXISTS (SELECT 1 FROM public.mastra_workspace_vector_heads AS current_head WHERE current_head.workspace_id = $1 AND current_head.generation_id = $3) ON CONFLICT (workspace_id) DO UPDATE SET generation_id = EXCLUDED.generation_id WHERE head.generation_id IS NOT DISTINCT FROM $3 RETURNING generation_id",
            &[&workspace_id as &(dyn ToSql + Sync), &generation_id as &(dyn ToSql + Sync), &expected_head as &(dyn ToSql + Sync)],
        )
        .await?;
    if saved.is_none() {
        return Err(Error::StaleHead {
            expected: expected_head.map(str::to_owned),
            actual: published_head_in(tx, workspace_id).await?,
        });
    }
    Ok(())
}

async fn mark_generation_published(
    tx: &Transaction<'_>,
    workspace_id: &str,
    generation_id: &str,
) -> Result<(), Error> {
    tx.execute(
        "UPDATE public.mastra_workspace_vector_generations SET state = 'published' WHERE workspace_id = $1 AND generation_id = $2 AND state = 'staging'",
        &[&workspace_id as &(dyn ToSql + Sync), &generation_id as &(dyn ToSql + Sync)],
    )
    .await?;
    Ok(())
}

pub async fn published_head(client: &Client, workspace_id: &str) -> Result<Option<String>, Error> {
    if workspace_id.is_empty() || workspace_id.len() > 1024 {
        return Err(Error::InvalidIdentity);
    }
    Ok(published_head_in(client, workspace_id).await?)
}

async fn published_head_in(
    client: &(impl tokio_postgres::GenericClient + Sync),
    workspace_id: &str,
) -> Result<Option<String>, Error> {
    Ok(client
        .query_opt(
            "SELECT generation_id FROM public.mastra_workspace_vector_heads WHERE workspace_id = $1",
            &[&workspace_id],
        )
        .await?
        .map(|row| row.get("generation_id")))
}

pub async fn published_documents(
    client: &Client,
    workspace_id: &str,
) -> Result<Vec<PublishedDocument>, Error> {
    if workspace_id.is_empty() || workspace_id.len() > 1024 {
        return Err(Error::InvalidIdentity);
    }
    let rows = client
        .query(
            "SELECT documents.document_id, documents.embedding, documents.metadata FROM public.mastra_workspace_vector_heads AS head JOIN public.mastra_workspace_vector_generation_documents AS documents ON documents.workspace_id = head.workspace_id AND documents.generation_id = head.generation_id WHERE head.workspace_id = $1 ORDER BY documents.document_id",
            &[&workspace_id],
        )
        .await?;
    rows.iter().map(document_from_row).collect()
}

fn document_from_row(row: &tokio_postgres::Row) -> Result<PublishedDocument, Error> {
    let embedding: Json<Value> = row.try_get("embedding")?;
    let metadata: Json<Value> = row.try_get("metadata")?;
    let vector = embedding
        .0
        .as_array()
        .ok_or(Error::InvalidStoredDocument)?
        .iter()
        .map(|value| {
            let value = value.as_f64().ok_or(Error::InvalidStoredDocument)? as f32;
            if value.is_finite() {
                Ok(value)
            } else {
                Err(Error::InvalidStoredDocument)
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(PublishedDocument {
        id: row.try_get("document_id")?,
        embedding: vector,
        metadata: metadata.0,
    })
}

fn validate_identity(workspace_id: &str, generation_id: &str) -> Result<(), Error> {
    if workspace_id.is_empty()
        || generation_id.is_empty()
        || workspace_id.len() > 1024
        || generation_id.len() > 1024
    {
        return Err(Error::InvalidIdentity);
    }
    Ok(())
}

fn validate_optional_id(generation_id: Option<&str>) -> Result<(), Error> {
    if generation_id.is_some_and(|id| id.is_empty() || id.len() > 1024) {
        return Err(Error::InvalidIdentity);
    }
    Ok(())
}

fn validate_documents(documents: &[Document<'_>]) -> Result<Option<i32>, Error> {
    if documents.len() > 10_000 {
        return Err(Error::TooManyDocuments);
    }
    let mut dimension = None;
    let mut total_components = 0usize;
    let mut document_ids = BTreeSet::new();
    for document in documents {
        if document.id.is_empty() || document.id.len() > 1024 {
            return Err(Error::InvalidIdentity);
        }
        if !document.metadata.is_object() {
            return Err(Error::InvalidMetadata);
        }
        if document.embedding.is_empty()
            || document.embedding.len() > 65_536
            || document.embedding.iter().any(|value| !value.is_finite())
        {
            return Err(Error::InvalidVector);
        }
        total_components = total_components
            .checked_add(document.embedding.len())
            .filter(|total| *total <= MAX_GENERATION_COMPONENTS)
            .ok_or(Error::TooManyComponents)?;
        if !document_ids.insert(document.id) {
            return Err(Error::DuplicateDocumentId);
        }
        let current = i32::try_from(document.embedding.len()).map_err(|_| Error::InvalidVector)?;
        match dimension {
            Some(expected) if expected != current => return Err(Error::DimensionMismatch),
            None => dimension = Some(current),
            _ => {}
        }
    }
    Ok(dimension)
}
