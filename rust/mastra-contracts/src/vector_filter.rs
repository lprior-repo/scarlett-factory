//! Native Mastra vector-filter contracts over JSON; these functions do not connect to stores.

pub mod astra;
pub mod azure_search;
pub mod chroma;
pub mod duckdb;
pub mod elastic;
pub mod lance;
pub mod libsql;
pub mod mongodb;
pub mod opensearch;
pub mod oracle;
pub mod pgvector;
pub mod pinecone;
pub mod qdrant;
pub mod s3_vectors;
pub mod turbopuffer;
pub mod upstash;
pub mod vectorize;
pub mod weaviate;

mod base;

pub use base::{DEFAULT_OPERATORS, validate};
pub(crate) use base::{ObjectFields, array_index};
