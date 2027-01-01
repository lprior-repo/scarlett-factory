use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SystemInfoResponse {
    pub version: String,
    pub server_url: String,
    pub git_sha: Option<String>,
    pub build_date: Option<String>,
    pub profile: Option<String>,
    pub os: String,
    pub arch: String,
    pub storage_engine: String,
    pub storage_dir: String,
    pub uptime_secs: i64,
    pub runs: SystemRunCounts,
    pub sandbox_provider: String,
}

#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub struct SystemRunCounts {
    pub total: i64,
    pub active: i64,
    pub scheduler_slots_used: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SystemIntegrationsResponse {
    pub data: Vec<SystemIntegrationStatus>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SystemIntegrationStatus {
    pub provider: &'static str,
    pub enabled: bool,
    pub configured: bool,
    pub status: &'static str,
    pub missing_credentials: Vec<String>,
    pub connection: Option<IntegrationConnectionStatus>,
    pub metadata: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IntegrationConnectionStatus {
    pub kind: &'static str,
    pub status: &'static str,
    pub last_connected_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SystemResourcesResponse {
    pub sampled_at: DateTime<Utc>,
    pub cpu: SystemCpuResources,
    pub memory: SystemMemoryResources,
    pub disk: SystemDiskResources,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SystemCpuResources {
    pub supported: bool,
    pub scope: &'static str,
    pub unavailable_reason: Option<String>,
    pub logical_cpus: Option<i64>,
    pub usage_percent: Option<f64>,
    pub sample_window_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SystemMemoryResources {
    pub supported: bool,
    pub scope: &'static str,
    pub unavailable_reason: Option<String>,
    pub total_bytes: Option<i64>,
    pub used_bytes: Option<i64>,
    pub available_bytes: Option<i64>,
    pub used_percent: Option<f64>,
    pub host_total_bytes: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SystemDiskResources {
    pub supported: bool,
    pub scope: &'static str,
    pub unavailable_reason: Option<String>,
    pub storage_path: String,
    pub mount_point: Option<String>,
    pub filesystem: Option<String>,
    pub total_bytes: Option<i64>,
    pub used_bytes: Option<i64>,
    pub available_bytes: Option<i64>,
    pub used_percent: Option<f64>,
    pub fabro_managed_bytes: i64,
    pub fabro_reclaimable_bytes: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SystemRepairRunsResponse {
    pub runs: Vec<SystemRepairRunIssue>,
    pub total_count: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SystemRepairRunIssue {
    pub run_id: String,
    pub created_at: DateTime<Utc>,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DiskUsageResponse {
    pub summary: Vec<DiskUsageSummaryRow>,
    pub total_size_bytes: i64,
    pub total_reclaimable_bytes: i64,
    pub runs: Option<Vec<DiskUsageRunRow>>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DiskUsageSummaryRow {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub count: Option<i64>,
    pub active: Option<i64>,
    pub size_bytes: i64,
    pub reclaimable_bytes: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DiskUsageRunRow {
    pub run_id: String,
    pub workflow_name: String,
    pub status: String,
    pub start_time: String,
    pub size_bytes: i64,
    pub reclaimable: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PruneRunsResponse {
    pub dry_run: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runs: Option<Vec<PruneRunEntry>>,
    pub total_count: i64,
    pub total_size_bytes: i64,
    pub deleted_count: i64,
    pub freed_bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PruneRunEntry {
    pub run_id: String,
    pub dir_name: String,
    pub workflow_name: String,
    pub size_bytes: i64,
}
