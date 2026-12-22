use std::num::NonZeroU32;

use scarlett_runtime::embed::semantic_index::{
    Error, LocalEmbedderIdentity, OwnedCatalogIndex, SemanticIndexRequest, VectorIndexMarker,
};
use serde_json::{Value, json};

const STORE: &str = "memory-pg";
const INDEX: &str = "AgentRecall";
const SELECTOR: &str = "local/bge-small";
const DIM: NonZeroU32 = NonZeroU32::MIN.saturating_add(383);
const VALID_COMMENT: &str = concat!(
    "scarlett:vector-index:v2:local;local/bge-small;",
    "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f;384"
);
const DIGEST: [u8; 32] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
    26, 27, 28, 29, 30, 31,
];

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn memory() -> Value {
    json!({
        "vector": STORE,
        "embedder": SELECTOR,
        "embedderOptions": {},
        "options": {"semanticRecall": {"indexName": INDEX, "topK": 3, "messageRange": 2}}
    })
}

fn request(memory: &Value) -> Result<SemanticIndexRequest<'_>, Box<dyn std::error::Error>> {
    SemanticIndexRequest::from_resolved_memory(memory)?
        .ok_or_else(|| "semantic recall disabled".into())
}

fn catalog(comment: Option<&str>) -> OwnedCatalogIndex<'_> {
    OwnedCatalogIndex {
        store_name: STORE,
        index_name: INDEX,
        dimension: DIM,
        table_comment: comment,
    }
}

#[test]
fn explicit_config_binds_to_the_exact_catalog_target_and_local_identity() -> TestResult {
    let config = memory();
    let request = request(&config)?;
    assert_eq!(request.store_name(), STORE);
    assert_eq!(request.index_name(), INDEX);
    assert_eq!(request.embedder_selector(), SELECTOR);
    let local = LocalEmbedderIdentity::new(SELECTOR, DIGEST, DIM)?;
    let checked = request.check(local, Some(catalog(Some(VALID_COMMENT))))?;
    assert_eq!(checked.store_name(), STORE);
    assert_eq!(checked.index_name(), INDEX);
    assert_eq!(checked.local_embedder().selector(), SELECTOR);
    assert_eq!(checked.local_embedder().dimension(), DIM);
    assert_eq!(checked.local_embedder(), local);
    for observed in [
        OwnedCatalogIndex {
            store_name: "other-pg",
            ..catalog(Some(VALID_COMMENT))
        },
        OwnedCatalogIndex {
            index_name: "agentrecall",
            ..catalog(Some(VALID_COMMENT))
        },
    ] {
        assert_eq!(
            request.check(local, Some(observed)),
            Err(Error::IndexTargetMismatch)
        );
    }
    assert_eq!(request.check(local, None), Err(Error::IndexNotFound));
    Ok(())
}

#[test]
fn locally_configured_alias_and_persisted_embedding_space_must_match() -> TestResult {
    let config = memory();
    let request = request(&config)?;
    let local = LocalEmbedderIdentity::new(SELECTOR, DIGEST, DIM)?;
    let mut changed = DIGEST;
    changed[31] ^= 1;
    let other_model = LocalEmbedderIdentity::new(SELECTOR, changed, DIM)?;
    let other_selector = LocalEmbedderIdentity::new("local/alternate", DIGEST, DIM)?;
    let observed = Some(catalog(Some(VALID_COMMENT)));
    assert_eq!(
        request.check(other_model, observed),
        Err(Error::StoredEmbedderMismatch)
    );
    assert_eq!(
        request.check(other_selector, observed),
        Err(Error::ConfiguredEmbedderMismatch)
    );
    let comment = VectorIndexMarker::Local(other_selector).table_comment();
    assert_eq!(
        request.check(local, Some(catalog(Some(&comment)))),
        Err(Error::StoredEmbedderMismatch)
    );
    Ok(())
}

#[test]
fn identity_does_not_override_the_actual_pgvector_dimension() -> TestResult {
    let config = memory();
    let request = request(&config)?;
    let local = LocalEmbedderIdentity::new(SELECTOR, DIGEST, DIM)?;
    let wrong_dimension = NonZeroU32::new(768).ok_or("test dimension is zero")?;
    let observed = OwnedCatalogIndex {
        dimension: wrong_dimension,
        ..catalog(Some(VALID_COMMENT))
    };
    assert_eq!(
        request.check(local, Some(observed)),
        Err(Error::DimensionMismatch)
    );
    let wrong_local = LocalEmbedderIdentity::new(SELECTOR, DIGEST, wrong_dimension)?;
    assert_eq!(
        request.check(wrong_local, Some(catalog(Some(VALID_COMMENT)))),
        Err(Error::DimensionMismatch)
    );
    Ok(())
}

#[test]
fn a_matching_legacy_name_and_dimension_do_not_prove_identity() -> TestResult {
    let config = memory();
    let request = request(&config)?;
    let local = LocalEmbedderIdentity::new(SELECTOR, DIGEST, DIM)?;
    for comment in [None, Some("scarlett:vector-index:v1")] {
        assert_eq!(
            request.check(local, Some(catalog(comment))),
            Err(Error::UnboundIndex)
        );
    }
    Ok(())
}

#[test]
fn table_comment_is_canonical_and_bad_provenance_fails_closed() -> TestResult {
    let local = LocalEmbedderIdentity::new(SELECTOR, DIGEST, DIM)?;
    assert_eq!(
        VectorIndexMarker::Local(local).table_comment(),
        VALID_COMMENT
    );
    assert_eq!(
        VectorIndexMarker::parse(VALID_COMMENT)?,
        VectorIndexMarker::Local(local)
    );
    assert_eq!(
        VectorIndexMarker::Unbound.table_comment(),
        "scarlett:vector-index:v1"
    );
    let malformed = [
        VALID_COMMENT.replace(":v2:", ":v3:"),
        VALID_COMMENT.replace(";384", ";0"),
        VALID_COMMENT.replace(";384", ";0384"),
        VALID_COMMENT.replace(";384", ";4294967296"),
        VALID_COMMENT.replace(";384", ";384;extra"),
        VALID_COMMENT.replace("0a0b", "0A0B"),
        VALID_COMMENT.replace("0a0b", "0z0b"),
        VALID_COMMENT.replace("0a0b", ""),
        VALID_COMMENT.replace(SELECTOR, "remote;local"),
        VALID_COMMENT.replace(SELECTOR, "local'quote"),
        VALID_COMMENT.replace(SELECTOR, &"x".repeat(257)),
    ];
    let config = memory();
    let request = request(&config)?;
    for comment in &malformed {
        assert_eq!(
            request.check(local, Some(catalog(Some(comment)))),
            Err(Error::InvalidStoredIdentity)
        );
    }
    Ok(())
}

#[test]
fn enabled_recall_never_infers_the_index_or_embedder() -> TestResult {
    let mut config = memory();
    config["options"]["semanticRecall"] = json!(true);
    assert_eq!(
        SemanticIndexRequest::from_resolved_memory(&config),
        Err(Error::MissingIndexName)
    );
    config["options"]["semanticRecall"] = json!({"topK": 3, "messageRange": 2});
    assert_eq!(
        SemanticIndexRequest::from_resolved_memory(&config),
        Err(Error::MissingIndexName)
    );
    for bad_name in ["", "public.AgentRecall", "_scarlett_vec_collision"] {
        config["options"]["semanticRecall"]["indexName"] = json!(bad_name);
        assert_eq!(
            SemanticIndexRequest::from_resolved_memory(&config),
            Err(Error::InvalidIndexName)
        );
    }
    config = memory();
    config["vector"] = json!(false);
    assert_eq!(
        SemanticIndexRequest::from_resolved_memory(&config),
        Err(Error::InvalidStoreName)
    );
    config = memory();
    config["embedder"] = json!(null);
    assert_eq!(
        SemanticIndexRequest::from_resolved_memory(&config),
        Err(Error::InvalidEmbedderSelector)
    );
    config = memory();
    config["embedderOptions"] = json!({"dimensions": 384});
    assert_eq!(
        SemanticIndexRequest::from_resolved_memory(&config),
        Err(Error::UnsupportedEmbedderOptions)
    );
    Ok(())
}

#[test]
fn disabled_recall_is_distinct_from_an_unresolved_or_malformed_config() -> TestResult {
    for config in [json!({}), json!({"options": {"semanticRecall": false}})] {
        assert_eq!(SemanticIndexRequest::from_resolved_memory(&config)?, None);
    }
    for config in [
        json!({"type": "inline", "config": memory()}),
        json!({"type": "id", "memoryId": "profile"}),
        json!({"options": {"semanticRecall": null}}),
    ] {
        assert_eq!(
            SemanticIndexRequest::from_resolved_memory(&config),
            Err(Error::InvalidMemoryConfig)
        );
    }
    Ok(())
}
