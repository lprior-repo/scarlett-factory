use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;

use crate::fleet_config::{FleetConfig, FleetLaneConfig};

const MAX_RECEIPT_FILE_BYTES: u64 = 8 * 1_048_576;
const MAX_RECEIPTS_PER_LANE: usize = 4_096;
const MAX_RECEIPT_TEXT_BYTES: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VerifiedShipmentMetrics {
    pub verified_shipments: u64,
    pub verified_shipments_per_minute: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReceiptFile {
    verified_merges: Option<HashMap<String, Receipt>>,
    #[serde(default)]
    verified_merges_through: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    merge_sha: String,
    target: String,
    base: String,
    base_sha: String,
    pull_request: String,
    head_sha: String,
    verified_at: String,
    lane_key: String,
    project_id: String,
    owner_id: String,
}

pub fn verified_shipments_in_window(
    config: Option<&FleetConfig>,
    now_ms: i64,
    window_ms: u64,
) -> Option<VerifiedShipmentMetrics> {
    let config = config?;
    if now_ms < 0 || window_ms == 0 {
        return None;
    }
    let window_start = now_ms.checked_sub(i64::try_from(window_ms).ok()?)?;
    let mut seen = HashSet::new();
    let mut count = 0_u64;
    let mut configured = false;

    for lane in config
        .lanes()
        .iter()
        .filter(|lane| lane.publication().is_some())
    {
        configured = true;
        let publication = lane.publication()?;
        let path = lane.state_file().with_extension("merge.json");
        let receipts = read_receipts(&path)?;
        let merges = receipts.verified_merges?;
        if merges.is_empty() && receipts.verified_merges_through.is_none() {
            return None;
        }
        if let Some(boundary) = receipts.verified_merges_through.as_deref() {
            if parse_timestamp(boundary)?.timestamp_millis() >= window_start {
                return None;
            }
        } else if merges.len() == MAX_RECEIPTS_PER_LANE {
            return None;
        }
        if merges.len() > MAX_RECEIPTS_PER_LANE {
            return None;
        }
        for (key, receipt) in merges {
            if !valid_receipt(
                &key,
                &receipt,
                lane,
                publication.target(),
                publication.base(),
            ) {
                return None;
            }
            let timestamp_ms = parse_timestamp(&receipt.verified_at)?.timestamp_millis();
            if timestamp_ms >= window_start
                && timestamp_ms <= now_ms
                && seen.insert((receipt.target, receipt.pull_request))
            {
                count = count.checked_add(1)?;
            }
        }
    }

    if !configured {
        return None;
    }
    Some(VerifiedShipmentMetrics {
        verified_shipments: count,
        verified_shipments_per_minute: count as f64 * 60_000.0 / window_ms as f64,
    })
}

fn read_receipts(path: &Path) -> Option<ReceiptFile> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_RECEIPT_FILE_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_RECEIPT_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_RECEIPT_FILE_BYTES {
        return None;
    }
    let receipts: ReceiptFile = serde_json::from_slice(&bytes).ok()?;
    receipts
        .verified_merges
        .as_ref()
        .is_none_or(|merges| merges.len() <= MAX_RECEIPTS_PER_LANE)
        .then_some(receipts)
}

fn valid_receipt(
    key: &str,
    receipt: &Receipt,
    lane: &FleetLaneConfig,
    expected_target: &str,
    expected_base: &str,
) -> bool {
    key == receipt.merge_sha
        && valid_sha(key)
        && valid_sha(&receipt.base_sha)
        && valid_sha(&receipt.head_sha)
        && receipt.target == expected_target
        && receipt.base == expected_base
        && receipt.lane_key == lane.key()
        && receipt.project_id == lane.project_id()
        && receipt.owner_id == lane.owner_id()
        && valid_text(&receipt.pull_request)
}

fn valid_sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn valid_text(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_RECEIPT_TEXT_BYTES
        && !value.chars().any(char::is_control)
}

fn parse_timestamp(value: &str) -> Option<DateTime<Utc>> {
    let timestamp = DateTime::parse_from_rfc3339(value)
        .ok()?
        .with_timezone(&Utc);
    (timestamp.to_rfc3339_opts(SecondsFormat::Millis, true) == value).then_some(timestamp)
}

#[cfg(test)]
#[path = "shipments_tests.rs"]
mod tests;
