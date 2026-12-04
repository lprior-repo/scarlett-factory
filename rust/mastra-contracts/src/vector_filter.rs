//! Native Mastra vector-filter contracts over JSON; these functions do not connect to stores.

pub mod astra;
pub mod chroma;
pub mod elastic;
pub mod mongodb;
pub mod opensearch;
pub mod pinecone;
pub mod qdrant;
pub mod s3_vectors;
pub mod turbopuffer;
pub mod weaviate;

mod base;

pub use base::{DEFAULT_OPERATORS, validate};
