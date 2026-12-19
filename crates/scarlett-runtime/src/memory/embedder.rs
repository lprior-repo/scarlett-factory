use std::fmt;

pub enum EmbedderInput<M> {
    Router(String),
    Instance(M),
}

pub trait RouterBuilder {
    type Model;
    type Error: fmt::Display;

    fn build(&self, router: &str) -> Result<Self::Model, Self::Error>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmbedderError {
    MissingVector,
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
