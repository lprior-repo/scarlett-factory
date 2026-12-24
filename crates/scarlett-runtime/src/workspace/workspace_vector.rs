use std::collections::HashSet;
use std::fmt;

use sha2::{Digest, Sha256};

pub const MAX_CHECKOUT_FILES: usize = 10_000;
pub const MAX_CHECKOUT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_CHECKOUT_CHUNKS: usize =
    MAX_CHECKOUT_FILES + MAX_CHECKOUT_BYTES.div_ceil(MAX_CHUNK_CHARS);
pub const MAX_CHUNK_CHARS: usize = 2_048;
pub const MAX_EMBEDDING_BATCH: usize = 32;
pub const MAX_VECTOR_DIMENSION: usize = 2_000;
pub const MAX_SEARCH_RESULTS: usize = 100;
pub const MAX_SEARCH_QUERY_BYTES: usize = MAX_CHUNK_CHARS * 4;
const CHUNKING_VERSION: &str = "char-chunks-v1";
const MAX_IDENTIFIER_BYTES: usize = 256;
const MAX_PATH_BYTES: usize = 1_024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidIdentity(&'static str),
    InvalidRevision,
    InvalidModel(&'static str),
    TooManyFiles,
    CheckoutTooLarge,
    InvalidPath(String),
    EmptyCheckout,
    InvalidChunkCount,
    InvalidEmbeddingBatch,
    InvalidEmbeddingVector,
    Embedding(String),
    VectorStore {
        operation: &'static str,
        cause: String,
    },
    PublishRejected(String),
    PublishOutcomeUnknown(String),
    StagedGenerationMismatch,
    PublishedGenerationMismatch,
    PublishedModelMismatch,
    PublishedDimensionMismatch,
    CleanupFailed {
        cause: Box<Self>,
        cleanup: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentity(field) => write!(f, "invalid workspace index {field}"),
            Self::InvalidRevision => {
                f.write_str("workspace revision must be a 40- or 64-digit hexadecimal object id")
            }
            Self::InvalidModel(field) => write!(f, "invalid embedding model {field}"),
            Self::TooManyFiles => f.write_str("registered checkout exceeds the file limit"),
            Self::CheckoutTooLarge => {
                f.write_str("registered checkout exceeds the indexing byte limit")
            }
            Self::InvalidPath(path) => {
                write!(f, "invalid registered checkout relative path: {path}")
            }
            Self::EmptyCheckout => f.write_str("registered checkout contains no embeddable text"),
            Self::InvalidChunkCount => {
                f.write_str("workspace embedding chunk count exceeds its limit")
            }
            Self::InvalidEmbeddingBatch => {
                f.write_str("embedding model returned a different number of vectors than inputs")
            }
            Self::InvalidEmbeddingVector => f.write_str(
                "embedding model returned an empty, oversized, non-finite, or inconsistent vector",
            ),
            Self::Embedding(cause) => write!(f, "workspace embedding failed: {cause}"),
            Self::VectorStore { operation, cause } => {
                write!(f, "workspace vector store {operation} failed: {cause}")
            }
            Self::PublishRejected(cause) => {
                write!(f, "workspace generation publish was rejected: {cause}")
            }
            Self::PublishOutcomeUnknown(cause) => write!(
                f,
                "workspace generation publish outcome is unknown: {cause}"
            ),
            Self::StagedGenerationMismatch => {
                f.write_str("vector store staged a different workspace generation")
            }
            Self::PublishedGenerationMismatch => f.write_str(
                "vector store returned a generation for a different registered checkout",
            ),
            Self::PublishedModelMismatch => {
                f.write_str("published workspace generation uses a different embedding model")
            }
            Self::PublishedDimensionMismatch => {
                f.write_str("published workspace generation uses a different embedding dimension")
            }
            Self::CleanupFailed { cause, cleanup } => write!(
                f,
                "{cause}; discarding the unpublished generation also failed: {cleanup}"
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::CleanupFailed { cause, .. } => Some(cause),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CheckoutIndex {
    project_id: String,
    repository_id: String,
    key: String,
    index_name: String,
}

impl CheckoutIndex {
    pub fn from_registered_checkout(project_id: &str, repository_id: &str) -> Result<Self, Error> {
        validate_identifier(project_id).map_err(|_| Error::InvalidIdentity("project id"))?;
        validate_identifier(repository_id).map_err(|_| Error::InvalidIdentity("repository id"))?;
        let mut digest = Sha256::new();
        digest.update(b"scarlett-workspace-index-v1");
        hash_field(&mut digest, project_id.as_bytes());
        hash_field(&mut digest, repository_id.as_bytes());
        let key = hex_digest(digest.finalize());
        let index_name = format!("workspace_{}", &key[..40]);
        Ok(Self {
            project_id: project_id.to_owned(),
            repository_id: repository_id.to_owned(),
            key,
            index_name,
        })
    }

    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    pub fn repository_id(&self) -> &str {
        &self.repository_id
    }

    pub fn index_name(&self) -> &str {
        &self.index_name
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WorkspaceRevision(String);

impl WorkspaceRevision {
    pub fn from_git_object_id(value: &str) -> Result<Self, Error> {
        if !matches!(value.len(), 40 | 64) || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(Error::InvalidRevision);
        }
        Ok(Self(value.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WorkspaceGeneration {
    index: CheckoutIndex,
    revision: WorkspaceRevision,
    model_id: String,
    dimension: usize,
    id: String,
}

impl WorkspaceGeneration {
    pub fn for_index(
        index: &CheckoutIndex,
        revision: &WorkspaceRevision,
        model_id: &str,
        dimension: usize,
    ) -> Result<Self, Error> {
        validate_identifier(model_id).map_err(|_| Error::InvalidModel("id"))?;
        if dimension == 0 || dimension > MAX_VECTOR_DIMENSION {
            return Err(Error::InvalidEmbeddingVector);
        }
        let mut digest = Sha256::new();
        digest.update(b"scarlett-workspace-generation-v1");
        hash_field(&mut digest, index.key.as_bytes());
        hash_field(&mut digest, revision.as_str().as_bytes());
        hash_field(&mut digest, model_id.as_bytes());
        hash_field(&mut digest, dimension.to_be_bytes().as_slice());
        hash_field(&mut digest, CHUNKING_VERSION.as_bytes());
        Ok(Self {
            index: index.clone(),
            revision: revision.clone(),
            model_id: model_id.to_owned(),
            dimension,
            id: hex_digest(digest.finalize()),
        })
    }

    pub fn index(&self) -> &CheckoutIndex {
        &self.index
    }

    pub fn revision(&self) -> &WorkspaceRevision {
        &self.revision
    }

    pub fn model_id(&self) -> &str {
        &self.model_id
    }

    pub fn dimension(&self) -> usize {
        self.dimension
    }

    pub fn id(&self) -> &str {
        &self.id
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckoutFile {
    pub relative_path: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VectorDocument {
    pub id: String,
    pub generation_id: String,
    pub relative_path: String,
    pub chunk_index: u32,
    pub text: String,
    pub embedding: Vec<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceSearchHit {
    pub id: String,
    pub generation_id: String,
    pub relative_path: String,
    pub chunk_index: u32,
    pub text: String,
    pub score: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PublishedWorkspaceSearch {
    pub generation: WorkspaceGeneration,
    pub hits: Vec<WorkspaceSearchHit>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublishError {
    Rejected(String),
    OutcomeUnknown(String),
}

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected(cause) => write!(f, "publish rejected: {cause}"),
            Self::OutcomeUnknown(cause) => write!(f, "publish outcome unknown: {cause}"),
        }
    }
}

impl std::error::Error for PublishError {}

#[allow(async_fn_in_trait)]
pub trait WorkspaceEmbedder {
    fn model_id(&self) -> &str;

    async fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f64>>, String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenerationStage<S> {
    storage: S,
    expected_published: Option<WorkspaceGeneration>,
    generation: WorkspaceGeneration,
}

impl<S> GenerationStage<S> {
    pub fn new(
        storage: S,
        generation: WorkspaceGeneration,
        expected_published: Option<WorkspaceGeneration>,
    ) -> Self {
        Self {
            storage,
            expected_published,
            generation,
        }
    }

    pub fn storage(&self) -> &S {
        &self.storage
    }

    pub fn storage_mut(&mut self) -> &mut S {
        &mut self.storage
    }

    pub fn expected_published(&self) -> Option<&WorkspaceGeneration> {
        self.expected_published.as_ref()
    }

    pub fn generation(&self) -> &WorkspaceGeneration {
        &self.generation
    }
}

#[allow(async_fn_in_trait)]
pub trait WorkspaceVectorIndex {
    type Stage;

    async fn begin_generation(
        &self,
        generation: &WorkspaceGeneration,
    ) -> Result<GenerationStage<Self::Stage>, String>;

    async fn stage_batch(
        &self,
        stage: &mut GenerationStage<Self::Stage>,
        documents: &[VectorDocument],
    ) -> Result<(), String>;

    async fn compare_and_swap_published_generation(
        &self,
        stage: &GenerationStage<Self::Stage>,
        document_count: usize,
    ) -> Result<(), PublishError>;

    async fn discard_unpublished_generation(
        &self,
        stage: GenerationStage<Self::Stage>,
    ) -> Result<(), String>;

    async fn search_current_generation(
        &self,
        index: &CheckoutIndex,
        query: &[f64],
        top_k: usize,
    ) -> Result<PublishedWorkspaceSearch, String>;
}

pub struct WorkspaceVectorService<E, I> {
    embedder: E,
    index: I,
}

impl<E, I> WorkspaceVectorService<E, I>
where
    E: WorkspaceEmbedder,
    I: WorkspaceVectorIndex,
{
    pub fn new(embedder: E, index: I) -> Self {
        Self { embedder, index }
    }

    pub fn index(&self) -> &I {
        &self.index
    }

    pub async fn index_registered_checkout(
        &self,
        index: &CheckoutIndex,
        revision: &WorkspaceRevision,
        files: &[CheckoutFile],
    ) -> Result<WorkspaceGeneration, Error> {
        validate_checkout_files(files)?;
        let model_id = self.embedder.model_id().to_owned();
        validate_identifier(&model_id).map_err(|_| Error::InvalidModel("id"))?;
        let mut stage: Option<GenerationStage<I::Stage>> = None;
        let mut generation = None;
        let result = self
            .stage_files(
                index,
                revision,
                &model_id,
                files,
                &mut stage,
                &mut generation,
            )
            .await;
        let (generation, document_count) = match result {
            Ok(value) => value,
            Err(cause) => return Err(self.abort(stage, cause).await),
        };
        if self.embedder.model_id() != generation.model_id {
            return Err(self
                .abort(stage, Error::InvalidModel("changed before publish"))
                .await);
        }
        let Some(pending) = stage.as_ref() else {
            return Err(self.abort(stage, Error::EmptyCheckout).await);
        };
        match self
            .index
            .compare_and_swap_published_generation(pending, document_count)
            .await
        {
            Ok(()) => Ok(generation),
            Err(PublishError::Rejected(cause)) => {
                Err(self.abort(stage, Error::PublishRejected(cause)).await)
            }
            Err(PublishError::OutcomeUnknown(cause)) => Err(Error::PublishOutcomeUnknown(cause)),
        }
    }

    async fn stage_files(
        &self,
        index: &CheckoutIndex,
        revision: &WorkspaceRevision,
        model_id: &str,
        files: &[CheckoutFile],
        stage: &mut Option<GenerationStage<I::Stage>>,
        generation: &mut Option<WorkspaceGeneration>,
    ) -> Result<(WorkspaceGeneration, usize), Error> {
        let mut batch = Vec::with_capacity(MAX_EMBEDDING_BATCH);
        let mut document_count = 0usize;
        let mut chunk_count = 0usize;
        for file in files {
            let mut chunk_start = 0usize;
            let mut chunk_chars = 0usize;
            let mut chunk_index = 0u32;
            for (byte_index, _) in file.text.char_indices() {
                if chunk_chars == MAX_CHUNK_CHARS {
                    chunk_count = chunk_count
                        .checked_add(1)
                        .filter(|count| *count <= MAX_CHECKOUT_CHUNKS)
                        .ok_or(Error::InvalidChunkCount)?;
                    batch.push(make_chunk(file, chunk_start, byte_index, chunk_index));
                    chunk_start = byte_index;
                    chunk_chars = 0;
                    chunk_index = chunk_index.checked_add(1).ok_or(Error::InvalidChunkCount)?;
                    if batch.len() == MAX_EMBEDDING_BATCH {
                        self.embed_and_stage(
                            index,
                            revision,
                            model_id,
                            stage,
                            generation,
                            &mut batch,
                            &mut document_count,
                        )
                        .await?;
                    }
                }
                chunk_chars += 1;
            }
            if chunk_start < file.text.len() {
                chunk_count = chunk_count
                    .checked_add(1)
                    .filter(|count| *count <= MAX_CHECKOUT_CHUNKS)
                    .ok_or(Error::InvalidChunkCount)?;
                batch.push(make_chunk(file, chunk_start, file.text.len(), chunk_index));
                if batch.len() == MAX_EMBEDDING_BATCH {
                    self.embed_and_stage(
                        index,
                        revision,
                        model_id,
                        stage,
                        generation,
                        &mut batch,
                        &mut document_count,
                    )
                    .await?;
                }
            }
        }
        if !batch.is_empty() {
            self.embed_and_stage(
                index,
                revision,
                model_id,
                stage,
                generation,
                &mut batch,
                &mut document_count,
            )
            .await?;
        }
        let generation = generation.take().ok_or(Error::EmptyCheckout)?;
        Ok((generation, document_count))
    }

    #[allow(clippy::too_many_arguments)]
    async fn embed_and_stage(
        &self,
        index: &CheckoutIndex,
        revision: &WorkspaceRevision,
        model_id: &str,
        stage: &mut Option<GenerationStage<I::Stage>>,
        generation: &mut Option<WorkspaceGeneration>,
        batch: &mut Vec<PreparedChunk>,
        document_count: &mut usize,
    ) -> Result<(), Error> {
        let texts: Vec<&str> = batch.iter().map(|chunk| chunk.text.as_str()).collect();
        let embeddings = self
            .embedder
            .embed(&texts)
            .await
            .map_err(Error::Embedding)?;
        if self.embedder.model_id() != model_id {
            return Err(Error::InvalidModel("changed during indexing"));
        }
        if embeddings.len() != batch.len() {
            return Err(Error::InvalidEmbeddingBatch);
        }
        let dimension = embeddings
            .first()
            .map(Vec::len)
            .ok_or(Error::InvalidEmbeddingBatch)?;
        if dimension == 0
            || dimension > MAX_VECTOR_DIMENSION
            || embeddings.iter().any(|vector| {
                vector.len() != dimension || vector.iter().any(|value| !value.is_finite())
            })
        {
            return Err(Error::InvalidEmbeddingVector);
        }
        if let Some(existing) = generation.as_ref() {
            if existing.dimension != dimension {
                return Err(Error::InvalidEmbeddingVector);
            }
        } else {
            let next = WorkspaceGeneration::for_index(index, revision, model_id, dimension)?;
            let pending =
                self.index
                    .begin_generation(&next)
                    .await
                    .map_err(|cause| Error::VectorStore {
                        operation: "begin generation",
                        cause,
                    })?;
            let mismatch = pending.generation() != &next
                || pending
                    .expected_published()
                    .is_some_and(|current| current.index != *index);
            *stage = Some(pending);
            if mismatch {
                return Err(Error::StagedGenerationMismatch);
            }
            *generation = Some(next);
        }
        let active_generation = generation.as_ref().ok_or(Error::EmptyCheckout)?;
        let records = batch
            .drain(..)
            .zip(embeddings)
            .map(|(chunk, embedding)| VectorDocument {
                id: document_id(active_generation, &chunk.relative_path, chunk.chunk_index),
                generation_id: active_generation.id.clone(),
                relative_path: chunk.relative_path,
                chunk_index: chunk.chunk_index,
                text: chunk.text,
                embedding,
            })
            .collect::<Vec<_>>();
        if records
            .iter()
            .any(|record| record.embedding.len() != active_generation.dimension)
        {
            return Err(Error::InvalidEmbeddingVector);
        }
        let count = document_count
            .checked_add(records.len())
            .filter(|value| *value <= MAX_CHECKOUT_CHUNKS)
            .ok_or(Error::InvalidChunkCount)?;
        let pending = stage.as_mut().ok_or(Error::EmptyCheckout)?;
        self.index
            .stage_batch(pending, &records)
            .await
            .map_err(|cause| Error::VectorStore {
                operation: "stage batch",
                cause,
            })?;
        *document_count = count;
        Ok(())
    }

    async fn abort(&self, stage: Option<GenerationStage<I::Stage>>, cause: Error) -> Error {
        match stage {
            Some(stage) => match self.index.discard_unpublished_generation(stage).await {
                Ok(()) => cause,
                Err(cleanup) => Error::CleanupFailed {
                    cause: Box::new(cause),
                    cleanup,
                },
            },
            None => cause,
        }
    }

    pub async fn search_registered_checkout(
        &self,
        index: &CheckoutIndex,
        query: &str,
        top_k: usize,
    ) -> Result<PublishedWorkspaceSearch, Error> {
        if query.is_empty()
            || query.len() > MAX_SEARCH_QUERY_BYTES
            || query.trim().is_empty()
            || query.chars().count() > MAX_CHUNK_CHARS
        {
            return Err(Error::InvalidIdentity("search query"));
        }
        if !(1..=MAX_SEARCH_RESULTS).contains(&top_k) {
            return Err(Error::InvalidIdentity("search result limit"));
        }
        let model_id = self.embedder.model_id().to_owned();
        validate_identifier(&model_id).map_err(|_| Error::InvalidModel("id"))?;
        let mut embeddings = self
            .embedder
            .embed(&[query])
            .await
            .map_err(Error::Embedding)?;
        if self.embedder.model_id() != model_id {
            return Err(Error::InvalidModel("changed during search"));
        }
        if embeddings.len() != 1 {
            return Err(Error::InvalidEmbeddingBatch);
        }
        let query_vector = embeddings.pop().ok_or(Error::InvalidEmbeddingBatch)?;
        validate_vector(&query_vector)?;
        let result = self
            .index
            .search_current_generation(index, &query_vector, top_k)
            .await
            .map_err(|cause| Error::VectorStore {
                operation: "search",
                cause,
            })?;
        if result.generation.index != *index {
            return Err(Error::PublishedGenerationMismatch);
        }
        if result.generation.model_id != model_id {
            return Err(Error::PublishedModelMismatch);
        }
        if result.generation.dimension != query_vector.len() {
            return Err(Error::PublishedDimensionMismatch);
        }
        if result.hits.len() > top_k
            || result
                .hits
                .iter()
                .any(|hit| hit.generation_id != result.generation.id || !hit.score.is_finite())
        {
            return Err(Error::InvalidEmbeddingVector);
        }
        for hit in &result.hits {
            validate_relative_path(&hit.relative_path)?;
        }
        Ok(result)
    }
}

#[derive(Clone, Debug)]
struct PreparedChunk {
    relative_path: String,
    chunk_index: u32,
    text: String,
}

fn make_chunk(file: &CheckoutFile, start: usize, end: usize, chunk_index: u32) -> PreparedChunk {
    PreparedChunk {
        relative_path: file.relative_path.clone(),
        chunk_index,
        text: file.text[start..end].to_owned(),
    }
}

fn validate_checkout_files(files: &[CheckoutFile]) -> Result<(), Error> {
    if files.len() > MAX_CHECKOUT_FILES {
        return Err(Error::TooManyFiles);
    }
    let mut paths = HashSet::with_capacity(files.len());
    let mut byte_count = 0usize;
    for file in files {
        validate_relative_path(&file.relative_path)?;
        if !paths.insert(file.relative_path.as_str()) {
            return Err(Error::InvalidPath(file.relative_path.clone()));
        }
        byte_count = byte_count
            .checked_add(file.text.len())
            .filter(|size| *size <= MAX_CHECKOUT_BYTES)
            .ok_or(Error::CheckoutTooLarge)?;
    }
    Ok(())
}

fn validate_relative_path(path: &str) -> Result<(), Error> {
    if path.is_empty()
        || path.len() > MAX_PATH_BYTES
        || path.starts_with('/')
        || path.contains('\\')
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|segment| segment.is_empty() || matches!(segment, "." | ".."))
    {
        return Err(Error::InvalidPath(path.to_owned()));
    }
    Ok(())
}

fn validate_identifier(value: &str) -> Result<(), ()> {
    if value.is_empty()
        || value.len() > MAX_IDENTIFIER_BYTES
        || value.trim() != value
        || value.chars().any(char::is_control)
    {
        Err(())
    } else {
        Ok(())
    }
}

fn validate_vector(vector: &[f64]) -> Result<(), Error> {
    if vector.is_empty()
        || vector.len() > MAX_VECTOR_DIMENSION
        || vector.iter().any(|value| !value.is_finite())
    {
        return Err(Error::InvalidEmbeddingVector);
    }
    Ok(())
}

fn document_id(generation: &WorkspaceGeneration, path: &str, chunk_index: u32) -> String {
    let mut digest = Sha256::new();
    digest.update(b"scarlett-workspace-document-v1");
    hash_field(&mut digest, generation.id.as_bytes());
    hash_field(&mut digest, path.as_bytes());
    hash_field(&mut digest, chunk_index.to_be_bytes().as_slice());
    hex_digest(digest.finalize())
}

fn hash_field(digest: &mut Sha256, bytes: &[u8]) {
    digest.update((bytes.len() as u64).to_be_bytes());
    digest.update(bytes);
}

fn hex_digest(bytes: impl AsRef<[u8]>) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let bytes = bytes.as_ref();
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll, Waker};

    use super::{
        CheckoutFile, CheckoutIndex, Error, GenerationStage, MAX_EMBEDDING_BATCH, PublishError,
        PublishedWorkspaceSearch, VectorDocument, WorkspaceEmbedder, WorkspaceGeneration,
        WorkspaceRevision, WorkspaceVectorIndex, WorkspaceVectorService,
    };

    fn run<F: Future>(future: F) -> Option<F::Output> {
        let mut future = std::pin::pin!(future);
        let mut context = Context::from_waker(Waker::noop());
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => Some(value),
            Poll::Pending => None,
        }
    }

    #[derive(Clone)]
    struct TestEmbedder {
        calls: Arc<Mutex<usize>>,
        fail_after: Option<usize>,
    }

    impl TestEmbedder {
        fn new(fail_after: Option<usize>) -> Self {
            Self {
                calls: Arc::new(Mutex::new(0)),
                fail_after,
            }
        }
    }

    impl WorkspaceEmbedder for TestEmbedder {
        fn model_id(&self) -> &str {
            "fixture-embedder-v1"
        }

        async fn embed(&self, texts: &[&str]) -> Result<Vec<Vec<f64>>, String> {
            let mut calls = self.calls.lock().map_err(|error| error.to_string())?;
            *calls += 1;
            if self.fail_after.is_some_and(|limit| *calls > limit) {
                return Err("fixture failure".to_owned());
            }
            Ok(texts
                .iter()
                .map(|text| vec![text.len() as f64, 1.0])
                .collect())
        }
    }

    struct TestIndex {
        active: Mutex<Option<(WorkspaceGeneration, Vec<VectorDocument>)>>,
        batches: Arc<Mutex<Vec<usize>>>,
        discarded: Arc<Mutex<usize>>,
        fail_stage_after: Option<usize>,
        reject_publish: Arc<Mutex<bool>>,
        mismatch_generation: bool,
    }

    impl Default for TestIndex {
        fn default() -> Self {
            Self {
                active: Mutex::new(None),
                batches: Arc::new(Mutex::new(Vec::new())),
                discarded: Arc::new(Mutex::new(0)),
                fail_stage_after: None,
                reject_publish: Arc::new(Mutex::new(false)),
                mismatch_generation: false,
            }
        }
    }

    struct TestStage {
        generation: WorkspaceGeneration,
        documents: Vec<VectorDocument>,
    }

    impl WorkspaceVectorIndex for TestIndex {
        type Stage = TestStage;

        async fn begin_generation(
            &self,
            generation: &WorkspaceGeneration,
        ) -> Result<GenerationStage<Self::Stage>, String> {
            let active = self.active.lock().map_err(|error| error.to_string())?;
            let expected_published = active.as_ref().map(|(current, _)| current.clone());
            let staged_generation = if self.mismatch_generation {
                WorkspaceGeneration::for_index(
                    generation.index(),
                    generation.revision(),
                    generation.model_id(),
                    generation.dimension() + 1,
                )
                .map_err(|error| error.to_string())?
            } else {
                generation.clone()
            };
            Ok(GenerationStage::new(
                TestStage {
                    generation: staged_generation.clone(),
                    documents: Vec::new(),
                },
                staged_generation,
                expected_published,
            ))
        }

        async fn stage_batch(
            &self,
            stage: &mut GenerationStage<Self::Stage>,
            documents: &[VectorDocument],
        ) -> Result<(), String> {
            let mut batches = self.batches.lock().map_err(|error| error.to_string())?;
            if self
                .fail_stage_after
                .is_some_and(|limit| batches.len() >= limit)
            {
                return Err("fixture stage failure".to_owned());
            }
            batches.push(documents.len());
            stage.storage_mut().documents.extend_from_slice(documents);
            Ok(())
        }

        async fn compare_and_swap_published_generation(
            &self,
            stage: &GenerationStage<Self::Stage>,
            document_count: usize,
        ) -> Result<(), PublishError> {
            if *self
                .reject_publish
                .lock()
                .map_err(|error| PublishError::Rejected(error.to_string()))?
            {
                return Err(PublishError::Rejected(
                    "fixture publish rejection".to_owned(),
                ));
            }
            if stage
                .storage()
                .documents
                .iter()
                .any(|document| document.generation_id != stage.generation().id)
            {
                return Err(PublishError::Rejected(
                    "staged document generation mismatch".to_owned(),
                ));
            }
            if stage.storage().documents.len() != document_count {
                return Err(PublishError::Rejected("document count mismatch".to_owned()));
            }
            let mut active = self
                .active
                .lock()
                .map_err(|error| PublishError::Rejected(error.to_string()))?;
            if stage.storage().generation != *stage.generation() {
                return Err(PublishError::Rejected(
                    "staged generation identity mismatch".to_owned(),
                ));
            }
            let current = active.as_ref().map(|(generation, _)| generation);
            if current != stage.expected_published() {
                return Err(PublishError::Rejected(
                    "published generation changed during indexing".to_owned(),
                ));
            }
            *active = Some((
                stage.storage().generation.clone(),
                stage.storage().documents.clone(),
            ));
            Ok(())
        }

        async fn discard_unpublished_generation(
            &self,
            _stage: GenerationStage<Self::Stage>,
        ) -> Result<(), String> {
            let mut discarded = self.discarded.lock().map_err(|error| error.to_string())?;
            *discarded += 1;
            Ok(())
        }

        async fn search_current_generation(
            &self,
            index: &CheckoutIndex,
            _query: &[f64],
            top_k: usize,
        ) -> Result<PublishedWorkspaceSearch, String> {
            let active = self.active.lock().map_err(|error| error.to_string())?;
            let (generation, documents) =
                active.as_ref().ok_or_else(|| "no generation".to_owned())?;
            if generation.index() != index {
                return Err("index mismatch".to_owned());
            }
            let hits = documents
                .iter()
                .filter(|document| document.generation_id == generation.id)
                .take(top_k)
                .map(|document| super::WorkspaceSearchHit {
                    id: document.id.clone(),
                    generation_id: document.generation_id.clone(),
                    relative_path: document.relative_path.clone(),
                    chunk_index: document.chunk_index,
                    text: document.text.clone(),
                    score: 0.5,
                })
                .collect();
            Ok(PublishedWorkspaceSearch {
                generation: generation.clone(),
                hits,
            })
        }
    }

    fn checkout()
    -> Result<(CheckoutIndex, WorkspaceRevision, Vec<CheckoutFile>), Box<dyn std::error::Error>>
    {
        let index = CheckoutIndex::from_registered_checkout("project-1", "repo-1")?;
        let revision = WorkspaceRevision::from_git_object_id(&"a".repeat(40))?;
        let files = vec![CheckoutFile {
            relative_path: "src/lib.rs".to_owned(),
            text: "x".repeat(MAX_EMBEDDING_BATCH * 2_048 + 17),
        }];
        Ok((index, revision, files))
    }

    #[test]
    fn indexing_batches_and_search_uses_the_published_revision()
    -> Result<(), Box<dyn std::error::Error>> {
        let (index, revision, files) = checkout()?;
        let vectors = TestIndex::default();
        let batches = Arc::clone(&vectors.batches);
        let service = WorkspaceVectorService::new(TestEmbedder::new(None), vectors);
        let first = run(service.index_registered_checkout(&index, &revision, &files))
            .ok_or_else(|| std::io::Error::other("index future suspended"))??;
        assert_eq!(first.revision(), &revision);
        assert_eq!(first.dimension(), 2);
        assert_eq!(first.id().len(), 64);
        let batch_sizes = batches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert!(batch_sizes.len() > 1);
        assert!(
            batch_sizes
                .iter()
                .all(|size| (1..=MAX_EMBEDDING_BATCH).contains(size))
        );
        assert_eq!(
            batch_sizes.iter().sum::<usize>(),
            (files[0].text.len() + 2_047) / 2_048
        );
        let results = run(service.search_registered_checkout(&index, "find useful code", 5))
            .ok_or_else(|| std::io::Error::other("search future suspended"))??;
        assert_eq!(results.generation, first);
        assert_eq!(results.hits.len(), 5);
        assert_eq!(results.hits[0].relative_path, "src/lib.rs");
        assert!(
            run(service.search_registered_checkout(&index, &"x".repeat(10_000), 1)).is_some_and(
                |result| matches!(result, Err(Error::InvalidIdentity("search query")))
            )
        );
        Ok(())
    }

    #[test]
    fn failed_embedding_keeps_the_previous_generation_published()
    -> Result<(), Box<dyn std::error::Error>> {
        let (index, revision, files) = checkout()?;
        let vectors = TestIndex::default();
        let discarded = Arc::clone(&vectors.discarded);
        let service = WorkspaceVectorService::new(TestEmbedder::new(None), vectors);
        let first = run(service.index_registered_checkout(&index, &revision, &files))
            .ok_or_else(|| std::io::Error::other("initial index future suspended"))??;
        let failing = WorkspaceVectorService::new(TestEmbedder::new(Some(1)), service.index);
        let next_revision = WorkspaceRevision::from_git_object_id(&"b".repeat(40))?;
        let error = run(failing.index_registered_checkout(&index, &next_revision, &files))
            .ok_or_else(|| std::io::Error::other("failed index future suspended"))?;
        assert!(matches!(error, Err(Error::Embedding(_))));
        let reader = WorkspaceVectorService::new(TestEmbedder::new(None), failing.index);
        let results = run(reader.search_registered_checkout(&index, "find useful code", 1))
            .ok_or_else(|| {
                std::io::Error::other("previous generation search future suspended")
            })??;
        assert_eq!(results.generation, first);
        assert_eq!(
            *discarded
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            1
        );
        Ok(())
    }

    #[test]
    fn stale_generation_publish_is_rejected() -> Result<(), Box<dyn std::error::Error>> {
        let (index, revision, _) = checkout()?;
        let current = WorkspaceGeneration::for_index(&index, &revision, "fixture-embedder-v1", 2)?;
        let next_revision = WorkspaceRevision::from_git_object_id(&"d".repeat(40))?;
        let stale_revision = WorkspaceRevision::from_git_object_id(&"e".repeat(40))?;
        let next =
            WorkspaceGeneration::for_index(&index, &next_revision, "fixture-embedder-v1", 2)?;
        let stale =
            WorkspaceGeneration::for_index(&index, &stale_revision, "fixture-embedder-v1", 2)?;
        let vectors = TestIndex::default();
        let initial = run(vectors.begin_generation(&current))
            .ok_or_else(|| std::io::Error::other("initial stage future suspended"))??;
        run(vectors.compare_and_swap_published_generation(&initial, 0))
            .ok_or_else(|| std::io::Error::other("initial publish future suspended"))?
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        let next_stage = run(vectors.begin_generation(&next))
            .ok_or_else(|| std::io::Error::other("next stage future suspended"))??;
        let stale_stage = run(vectors.begin_generation(&stale))
            .ok_or_else(|| std::io::Error::other("stale stage future suspended"))??;
        run(vectors.compare_and_swap_published_generation(&next_stage, 0))
            .ok_or_else(|| std::io::Error::other("next publish future suspended"))?
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        let rejected = run(vectors.compare_and_swap_published_generation(&stale_stage, 0))
            .ok_or_else(|| std::io::Error::other("stale publish future suspended"))?;
        assert!(matches!(rejected, Err(PublishError::Rejected(_))));
        let active = vectors
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert_eq!(
            active.as_ref().map(|(generation, _)| generation),
            Some(&next)
        );
        Ok(())
    }

    #[test]
    fn partial_vector_stage_is_discarded() -> Result<(), Box<dyn std::error::Error>> {
        let (index, revision, files) = checkout()?;
        let mut vectors = TestIndex::default();
        vectors.fail_stage_after = Some(1);
        let discarded = Arc::clone(&vectors.discarded);
        let service = WorkspaceVectorService::new(TestEmbedder::new(None), vectors);
        let error = run(service.index_registered_checkout(&index, &revision, &files))
            .ok_or_else(|| std::io::Error::other("index future suspended"))?;
        assert!(matches!(
            error,
            Err(Error::VectorStore {
                operation: "stage batch",
                ..
            })
        ));
        assert_eq!(
            *discarded
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            1
        );
        Ok(())
    }

    #[test]
    fn rejected_publish_preserves_the_current_generation() -> Result<(), Box<dyn std::error::Error>>
    {
        let (index, revision, files) = checkout()?;
        let vectors = TestIndex::default();
        let reject_publish = Arc::clone(&vectors.reject_publish);
        let discarded = Arc::clone(&vectors.discarded);
        let service = WorkspaceVectorService::new(TestEmbedder::new(None), vectors);
        let first = run(service.index_registered_checkout(&index, &revision, &files))
            .ok_or_else(|| std::io::Error::other("initial index future suspended"))??;
        let next_revision = WorkspaceRevision::from_git_object_id(&"c".repeat(40))?;
        *reject_publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        let error = run(service.index_registered_checkout(&index, &next_revision, &files))
            .ok_or_else(|| std::io::Error::other("second index future suspended"))?;
        assert!(matches!(error, Err(Error::PublishRejected(_))));
        *reject_publish
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
        let results = run(service.search_registered_checkout(&index, "find useful code", 1))
            .ok_or_else(|| std::io::Error::other("search future suspended"))??;
        assert_eq!(results.generation, first);
        assert_eq!(
            *discarded
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            1
        );
        Ok(())
    }

    #[test]
    fn stable_identity_and_generation_include_the_owned_revision()
    -> Result<(), Box<dyn std::error::Error>> {
        let (index, revision, files) = checkout()?;
        let other_index = CheckoutIndex::from_registered_checkout("project-1", "repo-2")?;
        assert_ne!(index.index_name(), other_index.index_name());
        let service = WorkspaceVectorService::new(TestEmbedder::new(None), TestIndex::default());
        let first = run(service.index_registered_checkout(&index, &revision, &files))
            .ok_or_else(|| std::io::Error::other("first index future suspended"))??;
        let next_revision = WorkspaceRevision::from_git_object_id(&"b".repeat(40))?;
        let second = run(service.index_registered_checkout(&index, &next_revision, &files))
            .ok_or_else(|| std::io::Error::other("second index future suspended"))??;
        assert_ne!(first.id(), second.id());
        let changed_dimensions =
            WorkspaceGeneration::for_index(&index, &revision, "fixture-embedder-v1", 3)?;
        let changed_model =
            WorkspaceGeneration::for_index(&index, &revision, "fixture-embedder-v2", 2)?;
        assert_ne!(first.id(), changed_dimensions.id());
        assert_ne!(first.id(), changed_model.id());
        Ok(())
    }

    #[test]
    fn mismatched_staged_generation_is_discarded() -> Result<(), Box<dyn std::error::Error>> {
        let (index, revision, files) = checkout()?;
        let mut vectors = TestIndex::default();
        vectors.mismatch_generation = true;
        let discarded = Arc::clone(&vectors.discarded);
        let service = WorkspaceVectorService::new(TestEmbedder::new(None), vectors);
        let error = run(service.index_registered_checkout(&index, &revision, &files))
            .ok_or_else(|| std::io::Error::other("index future suspended"))?;
        assert!(matches!(error, Err(Error::StagedGenerationMismatch)));
        assert_eq!(
            *discarded
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            1
        );
        Ok(())
    }

    #[test]
    fn invalid_paths_and_revisions_are_rejected_before_embedding()
    -> Result<(), Box<dyn std::error::Error>> {
        let (index, revision, _) = checkout()?;
        assert!(WorkspaceRevision::from_git_object_id("branch-name").is_err());
        let distinct = CheckoutIndex::from_registered_checkout("project-1", "repo/1")?;
        assert_ne!(index.index_name(), distinct.index_name());
        let files = vec![CheckoutFile {
            relative_path: "../secrets.txt".to_owned(),
            text: "not indexed".to_owned(),
        }];
        let service = WorkspaceVectorService::new(TestEmbedder::new(None), TestIndex::default());
        assert!(matches!(
            run(service.index_registered_checkout(&index, &revision, &files)),
            Some(Err(Error::InvalidPath(_)))
        ));
        Ok(())
    }
}
