use scarlett_runtime::github::permission_cache::{MAX_ENTRIES, PermissionCache, TTL_MS};

#[test]
fn expired_entry_is_dropped_on_read() {
    let mut cache = PermissionCache::new();
    cache.set("k", Some("write".to_owned()), 0);
    assert_eq!(cache.get("k", TTL_MS - 1), Some(Some("write".to_owned())));
    assert_eq!(cache.get("k", TTL_MS), None);
    assert!(cache.is_empty());
}

#[test]
fn oldest_inserted_key_is_evicted_past_bound() {
    let mut cache = PermissionCache::new();
    for index in 0..=MAX_ENTRIES {
        cache.set(&format!("k{index}"), Some("read".to_owned()), 0);
    }
    assert_eq!(cache.len(), MAX_ENTRIES);
    assert_eq!(cache.get("k0", 0), None);
    assert!(cache.get(&format!("k{MAX_ENTRIES}"), 0).is_some());
}
