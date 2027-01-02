use super::*;

#[tokio::test]
async fn mounted_provider_catalog_rejects_oversized_registry() {
    let directory = tempfile::tempdir().expect("create registry directory");
    let path = directory.path().join("registry.json");
    let mut registry = br#"{"processorProviders":{},"toolProviders":{},"padding":""#.to_vec();
    registry.extend(std::iter::repeat_n(b'x', 4 * 1024 * 1024));
    registry.extend_from_slice(br#""}"#);
    tokio::fs::write(&path, registry).await.expect("write registry");
    let db = start_db().await;
    let router = mounted(&db.url(), ProviderRegistryConfig::new(Some(path)));
    let (status, body) = get(&router, "/api/tool-providers").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, json!({"error":"Invalid provider registry"}));
}
