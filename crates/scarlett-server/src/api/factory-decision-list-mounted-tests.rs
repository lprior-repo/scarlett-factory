use std::time::Duration;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::units::factory_scarlett_api_agent_controller::test_support::storage_at;

const PROJECT: &str = "bb193bc0-e112-4f28-88a0-bd904be90aa8";
const NATIVE_CARD: &str = "35000000-0000-4000-8000-000000000001";
const LEGACY_CARD: &str = "35000000-0000-4000-8000-000000000003";


