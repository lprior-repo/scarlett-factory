//! Port of `@mastra/factory` `memory-embedder.js`: builds the deployment's recall embedder once, at
//! construction, so a missing provider key fails boot rather than the first recall.
use std::fmt;

/// The `embedder` config value: a router string, or an already-built embedding model.
pub enum EmbedderInput<M> {
    Router(String),
    Instance(M),
}

/// Builds a model from a `provider/model` router string. The core router's own validation (the
/// `Invalid model string format` and missing-key messages) lives behind this trait.
pub trait RouterBuilder {
    type Model;
    type Error: fmt::Display;

    fn build(&self, router: &str) -> Result<Self::Model, Self::Error>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmbedderError {
    /// A configured embedder with no vector store: recall vectors have nowhere to live.
    MissingVector,
    /// The router string did not build; `cause` is the underlying error's message.
    Build { embedder: String, cause: String },
}

impl fmt::Display for EmbedderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingVector => f.write_str(
                "MastraFactory: 'embedder' needs 'vector'. Recall vectors are stored in the vector store, so pass one (e.g. new PgVector({ connectionString }) from '@mastra/pg').",
            ),
            Self::Build { embedder, cause } => write!(
                f,
                "MastraFactory: could not build the embedder '{embedder}': {cause}"
            ),
        }
    }
}

impl std::error::Error for EmbedderError {}

/// `resolveFactoryEmbedder`. `vector_present` is the JavaScript truthiness of `config.vector`.
pub fn resolve_factory_embedder<B: RouterBuilder>(
    embedder: Option<EmbedderInput<B::Model>>,
    vector_present: bool,
    builder: &B,
) -> Result<Option<B::Model>, EmbedderError> {
    let Some(embedder) = embedder else {
        return Ok(None);
    };
    if !vector_present {
        return Err(EmbedderError::MissingVector);
    }
    match embedder {
        EmbedderInput::Instance(model) => Ok(Some(model)),
        EmbedderInput::Router(router) => match builder.build(&router) {
            Ok(model) => Ok(Some(model)),
            Err(error) => Err(EmbedderError::Build {
                embedder: router,
                cause: error.to_string(),
            }),
        },
    }
}
