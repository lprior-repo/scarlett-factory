//! Unit tests for the start coordinator's decision logic.
//! These verify the Rust port matches the JS behavior for memory resource
//! resolution, repository validation, and untrusted checkout detection.

use factory_board_workflow::start_coordinator::*;
use serde_json::Value;

// ── Fake implementations ──────────────────────────────────────────────────

struct FakeController {
    thread_resource: Option<String>,
}

impl SessionController for FakeController {
    fn query_thread_by_id(&self, _thread_id: &str) -> Result<Option<Value>, String> {
        if let Some(ref resource) = self.thread_resource {
            Ok(Some(serde_json::json!({ "resourceId": resource })))
        } else {
            Ok(None)
        }
    }

    fn create_session(&self, _config: &Value) -> Result<Value, String> {
        Ok(serde_json::json!({
            "thread": {
                "requireId": "thread-123"
            },
            "state": {
                "get": {}
            }
        }))
    }
}

#[test]
fn test_memory_resource_isolated_session() -> Result<(), String> {
    let controller = FakeController {
        thread_resource: Some("session-abc".to_string()),
    };

    // Session already isolated - should return session id
    let result = run_memory_resource(&controller, "session-abc", "project-123", false)?;
    assert_eq!(result, "session-abc");
    Ok(())
}

#[test]
fn test_memory_resource_trusted_shared() -> Result<(), String> {
    let controller = FakeController {
        thread_resource: Some("project-123".to_string()),
    };

    // Trusted run should share project resource
    let result = run_memory_resource(&controller, "session-abc", "project-123", false)?;
    assert_eq!(result, "project-123");
    Ok(())
}

#[test]
fn test_memory_resource_untrusted_rejects_shared() -> Result<(), String> {
    let controller = FakeController {
        thread_resource: Some("project-123".to_string()),
    };

    // Untrusted run cannot use shared memory
    let result = run_memory_resource(&controller, "session-abc", "project-123", true);
    let err_msg = match result {
        Err(e) => e,
        Ok(_) => return Err("expected error for untrusted shared session".to_string()),
    };
    assert!(err_msg.contains("already shares memory with this Factory"));
    Ok(())
}

#[test]
fn test_memory_resource_new_isolated() -> Result<(), String> {
    let controller = FakeController {
        thread_resource: None,
    };

    // New untrusted session should be isolated
    let result = run_memory_resource(&controller, "session-new", "project-123", true)?;
    assert_eq!(result, "session-new");
    Ok(())
}

#[test]
fn test_memory_resource_new_shared() -> Result<(), String> {
    let controller = FakeController {
        thread_resource: None,
    };

    // New trusted session should use project resource
    let result = run_memory_resource(&controller, "session-new", "project-123", false)?;
    assert_eq!(result, "project-123");
    Ok(())
}
