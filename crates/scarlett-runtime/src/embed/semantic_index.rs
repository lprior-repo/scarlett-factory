use std::num::NonZeroU32;

use serde_json::Value;

const UNBOUND_TABLE_MARKER: &str = "scarlett:vector-index:v1";
const LOCAL_TABLE_MARKER_PREFIX: &str = "scarlett:vector-index:v2:local;";

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("semantic binding requires resolved agent memory configuration")]
    InvalidMemoryConfig,
    #[error("enabled semantic recall requires an explicit indexName")]
    MissingIndexName,
    #[error("invalid semantic recall indexName")]
    InvalidIndexName,
    #[error("semantic recall requires a named vector store")]
    InvalidStoreName,
    #[error("semantic recall requires an explicit local embedder selector")]
    InvalidEmbedderSelector,
    #[error("native semantic recall does not support embedderOptions")]
    UnsupportedEmbedderOptions,
    #[error("agent memory does not select the configured local embedder")]
    ConfiguredEmbedderMismatch,
    #[error("the configured semantic index was not found")]
    IndexNotFound,
    #[error("the observed index does not match the configured store and index name")]
    IndexTargetMismatch,
    #[error("the semantic index has no persisted local embedder identity")]
    UnboundIndex,
    #[error("invalid persisted semantic index identity")]
    InvalidStoredIdentity,
    #[error("the index was not bound to the configured local embedder and embedding space")]
    StoredEmbedderMismatch,
    #[error("the configured embedder, recorded binding and actual index dimensions disagree")]
    DimensionMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalEmbedderIdentity<'a> {
    selector: &'a str,
    embedding_space_sha256: [u8; 32],
    dimension: NonZeroU32,
}

impl<'a> LocalEmbedderIdentity<'a> {
    pub fn new(
        selector: &'a str,
        embedding_space_sha256: [u8; 32],
        dimension: NonZeroU32,
    ) -> Result<Self, Error> {
        if !valid_embedder_selector(selector) {
            return Err(Error::InvalidEmbedderSelector);
        }
        Ok(Self {
            selector,
            embedding_space_sha256,
            dimension,
        })
    }

    pub fn selector(self) -> &'a str {
        self.selector
    }

    pub fn dimension(self) -> NonZeroU32 {
        self.dimension
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorIndexMarker<'a> {
    Unbound,
    Local(LocalEmbedderIdentity<'a>),
}

impl<'a> VectorIndexMarker<'a> {
    pub fn table_comment(self) -> String {
        match self {
            Self::Unbound => UNBOUND_TABLE_MARKER.to_owned(),
            Self::Local(identity) => local_index_comment(identity),
        }
    }

    pub fn parse(comment: &'a str) -> Result<Self, Error> {
        if comment == UNBOUND_TABLE_MARKER {
            return Ok(Self::Unbound);
        }
        let (selector, digest, dimension) = split_local_comment(comment)?;
        let digest = parse_digest(digest)?;
        let dimension = parse_dimension(dimension)?;
        LocalEmbedderIdentity::new(selector, digest, dimension)
            .map(Self::Local)
            .map_err(|_| Error::InvalidStoredIdentity)
    }
}

fn local_index_comment(identity: LocalEmbedderIdentity<'_>) -> String {
    let dimension = identity.dimension.to_string();
    let mut comment = String::with_capacity(
        LOCAL_TABLE_MARKER_PREFIX.len() + identity.selector.len() + 2 + 64 + dimension.len(),
    );
    comment.push_str(LOCAL_TABLE_MARKER_PREFIX);
    comment.push_str(identity.selector);
    comment.push(';');
    for byte in identity.embedding_space_sha256 {
        comment.push(hex_digit(byte >> 4));
        comment.push(hex_digit(byte & 0xf));
    }
    comment.push(';');
    comment.push_str(&dimension);
    comment
}

fn hex_digit(nibble: u8) -> char {
    char::from(if nibble < 10 {
        b'0' + nibble
    } else {
        b'a' + (nibble - 10)
    })
}

fn valid_embedder_selector(selector: &str) -> bool {
    !selector.is_empty()
        && selector.len() <= 256
        && selector
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-./:".contains(&b))
}

fn split_local_comment(comment: &str) -> Result<(&str, &str, &str), Error> {
    const MAX_COMMENT_BYTES: usize = LOCAL_TABLE_MARKER_PREFIX.len() + 256 + 2 + 64 + 10;
    if comment.len() > MAX_COMMENT_BYTES {
        return Err(Error::InvalidStoredIdentity);
    }
    let mut fields = comment
        .strip_prefix(LOCAL_TABLE_MARKER_PREFIX)
        .ok_or(Error::InvalidStoredIdentity)?
        .splitn(3, ';');
    match (fields.next(), fields.next(), fields.next()) {
        (Some(selector), Some(digest), Some(dimension)) => Ok((selector, digest, dimension)),
        _ => Err(Error::InvalidStoredIdentity),
    }
}

fn parse_dimension(value: &str) -> Result<NonZeroU32, Error> {
    if value.starts_with('0') || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Error::InvalidStoredIdentity);
    }
    value.parse().map_err(|_| Error::InvalidStoredIdentity)
}

fn parse_digest(hex: &str) -> Result<[u8; 32], Error> {
    let mut digest = [0; 32];
    if hex.len() != digest.len() * 2 {
        return Err(Error::InvalidStoredIdentity);
    }
    for (byte, [high, low]) in digest.iter_mut().zip(hex.as_bytes().as_chunks::<2>().0) {
        *byte = (nibble(*high)? << 4) | nibble(*low)?;
    }
    Ok(digest)
}

fn nibble(byte: u8) -> Result<u8, Error> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        _ => Err(Error::InvalidStoredIdentity),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemanticIndexRequest<'a> {
    store_name: &'a str,
    index_name: &'a str,
    embedder: &'a str,
}

impl<'a> SemanticIndexRequest<'a> {
    pub fn from_resolved_memory(config: &'a Value) -> Result<Option<Self>, Error> {
        let fields = config.as_object().ok_or(Error::InvalidMemoryConfig)?;
        if fields.contains_key("type") {
            return Err(Error::InvalidMemoryConfig);
        }
        let Some(options) = fields.get("options") else {
            return Ok(None);
        };
        let options = options.as_object().ok_or(Error::InvalidMemoryConfig)?;
        let index_name = match options.get("semanticRecall") {
            None | Some(Value::Bool(false)) => return Ok(None),
            Some(Value::Bool(true)) => return Err(Error::MissingIndexName),
            Some(Value::Object(recall)) => {
                recall.get("indexName").ok_or(Error::MissingIndexName)?
            }
            Some(_) => return Err(Error::InvalidMemoryConfig),
        };
        let index_name = index_name
            .as_str()
            .filter(|name| valid_index_name(name))
            .ok_or(Error::InvalidIndexName)?;
        let store_name = fields
            .get("vector")
            .and_then(Value::as_str)
            .filter(|name| valid_store_name(name))
            .ok_or(Error::InvalidStoreName)?;
        let embedder = fields
            .get("embedder")
            .and_then(Value::as_str)
            .filter(|name| valid_embedder_selector(name))
            .ok_or(Error::InvalidEmbedderSelector)?;
        if fields
            .get("embedderOptions")
            .is_some_and(|options| !options.as_object().is_some_and(serde_json::Map::is_empty))
        {
            return Err(Error::UnsupportedEmbedderOptions);
        }
        Ok(Some(Self {
            store_name,
            index_name,
            embedder,
        }))
    }

    pub fn store_name(self) -> &'a str {
        self.store_name
    }

    pub fn index_name(self) -> &'a str {
        self.index_name
    }

    pub fn embedder_selector(self) -> &'a str {
        self.embedder
    }

    pub fn check<'b>(
        self,
        configured_local: LocalEmbedderIdentity<'b>,
        catalog_index: Option<OwnedCatalogIndex<'_>>,
    ) -> Result<CheckedSemanticIndex<'a, 'b>, Error> {
        if self.embedder != configured_local.selector {
            return Err(Error::ConfiguredEmbedderMismatch);
        }
        let index = catalog_index.ok_or(Error::IndexNotFound)?;
        if self.store_name != index.store_name || self.index_name != index.index_name {
            return Err(Error::IndexTargetMismatch);
        }
        let comment = index.table_comment.ok_or(Error::UnboundIndex)?;
        let VectorIndexMarker::Local(stored) = VectorIndexMarker::parse(comment)? else {
            return Err(Error::UnboundIndex);
        };
        if stored.selector != configured_local.selector
            || stored.embedding_space_sha256 != configured_local.embedding_space_sha256
        {
            return Err(Error::StoredEmbedderMismatch);
        }
        if stored.dimension != configured_local.dimension || stored.dimension != index.dimension {
            return Err(Error::DimensionMismatch);
        }
        Ok(CheckedSemanticIndex {
            request: self,
            configured_local,
        })
    }
}

fn valid_store_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_index_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 63
        && !name.starts_with("_scarlett_vec_")
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[derive(Debug, Clone, Copy)]
pub struct OwnedCatalogIndex<'a> {
    pub store_name: &'a str,
    pub index_name: &'a str,
    pub dimension: NonZeroU32,
    pub table_comment: Option<&'a str>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CheckedSemanticIndex<'a, 'b> {
    request: SemanticIndexRequest<'a>,
    configured_local: LocalEmbedderIdentity<'b>,
}

impl<'a, 'b> CheckedSemanticIndex<'a, 'b> {
    pub fn store_name(&self) -> &'a str {
        self.request.store_name
    }

    pub fn index_name(&self) -> &'a str {
        self.request.index_name
    }

    pub fn local_embedder(&self) -> LocalEmbedderIdentity<'b> {
        self.configured_local
    }
}
