use crate::config::{Config, parse};
use crate::error::Result;
use crate::sampler::{Measured, Plan};
use crate::saved_baseline::SavedBaseline;
use crate::stats::Summary;

fn config() -> Result<Config> {
    parse(
        ["--sync-dir", "/tmp", "--storage", "disk"]
            .into_iter()
            .map(String::from),
        Some("postgres://localhost/latency".into()),
    )
}

fn row(name: &'static str, p50: u64, p99: u64) -> Measured {
    Measured {
        plan: Plan {
            name,
            warmup: 2_000,
            samples: 200_000,
            gated: true,
        },
        summary: Summary {
            count: 200_000,
            min: p50,
            p50,
            p95: p50,
            p99,
            max: p99,
        },
        load1: String::new(),
    }
}

#[test]
fn saved_run_fails_on_either_percentile_above_two_percent() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("latency-baseline-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir)?;
    let result = compare_file(&dir.join("baseline.json"));
    std::fs::remove_dir_all(dir)?;
    result
}

fn compare_file(path: &std::path::Path) -> Result<()> {
    let config = config()?;
    SavedBaseline::save(path, &config, "release", &[row("engine_step", 100, 200)])?;
    let saved = SavedBaseline::open(path, &config, "release")?;
    let mut misses = Vec::new();
    saved.compare(&row("engine_step", 102, 204), &mut misses);
    assert!(misses.is_empty());
    saved.compare(&row("engine_step", 103, 204), &mut misses);
    saved.compare(&row("engine_step", 102, 205), &mut misses);
    assert_eq!(
        misses,
        [
            "engine_step p50 103 ns is more than 2% over 100 ns",
            "engine_step p99 205 ns is more than 2% over 200 ns"
        ]
    );
    let mut misses = Vec::new();
    saved.compare_run(&[row("engine_start", 1, 2)], &mut misses);
    assert_eq!(misses, ["engine_start is missing from the saved baseline", "engine_step from the saved baseline was not measured"]);
    assert!(SavedBaseline::open(path, &config, "production").is_err());
    assert!(SavedBaseline::save(path, &config, "release", &[row("engine_step", 1, 2)]).is_err());
    Ok(())
}
