use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

use serde_json::{Value, json};

use crate::config::Config;
use crate::error::{BenchError, Result};
use crate::sampler::Measured;

const MAX_BYTES: u64 = 32 * 1024;

#[derive(Debug, Default)]
pub enum BaselineMode {
    #[default]
    None,
    Compare(std::path::PathBuf),
    Save(std::path::PathBuf),
}

#[derive(Clone, Copy)]
struct Percentiles {
    p50: u64,
    p99: u64,
}

pub struct SavedBaseline(BTreeMap<String, Percentiles>);

fn context(config: &Config, profile: &str) -> Value {
    json!({
        "profile": profile,
        "storage": config.storage,
        "seed": config.seed,
        "scalePercent": config.scale_percent,
        "concurrency": crate::sampler::CONCURRENCY,
    })
}

fn invalid(message: &str) -> BenchError {
    BenchError::Prerequisite(format!("latency baseline: {message}"))
}

fn percentile(row: &Value, key: &str) -> Result<u64> {
    row.get(key)
        .and_then(Value::as_u64)
        .filter(|value| *value != 0)
        .ok_or_else(|| invalid("each operation needs positive p50Ns and p99Ns"))
}

impl SavedBaseline {
    pub fn open(path: &Path, config: &Config, profile: &str) -> Result<Self> {
        let mut data = Vec::new();
        File::open(path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut data)?;
        Self::parse(&data, config, profile)
    }

    fn parse(data: &[u8], config: &Config, profile: &str) -> Result<Self> {
        if u64::try_from(data.len()).map_or(true, |size| size > MAX_BYTES) {
            return Err(invalid("the file exceeds 32 KiB"));
        }
        let document: Value = serde_json::from_slice(data)?;
        if document.get("context") != Some(&context(config, profile)) {
            return Err(invalid("benchmark settings differ from the saved run"));
        }
        let rows = document
            .get("operations")
            .and_then(Value::as_object)
            .filter(|rows| !rows.is_empty())
            .ok_or_else(|| invalid("no operations in the saved run"))?;
        let mut percentiles = BTreeMap::new();
        for (name, row) in rows {
            if !crate::config::OPERATIONS.contains(&name.as_str()) {
                return Err(invalid("unknown saved operation"));
            }
            let p50 = percentile(row, "p50Ns")?;
            let p99 = percentile(row, "p99Ns")?;
            if p50 > p99 {
                return Err(invalid("p50 cannot be greater than p99"));
            }
            percentiles.insert(name.clone(), Percentiles { p50, p99 });
        }
        Ok(Self(percentiles))
    }

    pub fn save(path: &Path, config: &Config, profile: &str, measured: &[Measured]) -> Result<()> {
        let operations: serde_json::Map<_, _> = measured
            .iter()
            .filter(|row| row.plan.gated)
            .map(|row| {
                (
                    row.plan.name.into(),
                    json!({"p50Ns": row.summary.p50, "p99Ns": row.summary.p99}),
                )
            })
            .collect();
        let data = serde_json::to_vec_pretty(&json!({
            "context": context(config, profile),
            "operations": operations,
        }))?;
        Self::parse(&data, config, profile)?;
        let mut output = OpenOptions::new().write(true).create_new(true).open(path)?;
        output.write_all(&data)?;
        Ok(())
    }

    pub fn compare_run(&self, measured: &[Measured], misses: &mut Vec<String>) {
        for row in measured.iter().filter(|row| row.plan.gated) {
            self.compare(row, misses);
        }
        for name in self.0.keys() {
            if !measured.iter().any(|row| row.plan.gated && row.plan.name == name) {
                misses.push(format!("{name} from the saved baseline was not measured"));
            }
        }
    }

    pub fn compare(&self, measured: &Measured, misses: &mut Vec<String>) {
        let name = measured.plan.name;
        let Some(prior) = self.0.get(name) else {
            misses.push(format!("{name} is missing from the saved baseline"));
            return;
        };
        for (label, current, previous) in [
            ("p50", measured.summary.p50, prior.p50),
            ("p99", measured.summary.p99, prior.p99),
        ] {
            if u128::from(current) * 100 > u128::from(previous) * 102 {
                misses.push(format!(
                    "{name} {label} {current} ns is more than 2% over {previous} ns"
                ));
            }
        }
    }
}
