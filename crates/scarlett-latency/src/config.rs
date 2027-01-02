use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::error::{BenchError, Result};

pub const DEFAULT_LIMIT_US: u64 = 1_000;
pub const DEFAULT_SEED: u64 = 20_270_101;
const MAX_SCALE_PERCENT: usize = 1_000;

#[derive(Debug)]
pub struct Config {
    pub database_url: String,
    pub server_bin: PathBuf,
    pub sync_dir: PathBuf,
    pub storage: String,
    pub seed: u64,
    pub scale_percent: usize,
    pub default_limit_us: u64,
    pub limits: BTreeMap<String, u64>,
    pub only: Option<String>,
}

impl Config {
    pub fn limit_us(&self, name: &str) -> u64 {
        self.limits
            .get(name)
            .map_or(self.default_limit_us, |limit| *limit)
    }

    pub fn selected(&self, name: &str) -> bool {
        self.only.as_ref().is_none_or(|only| only == name)
    }

    pub fn scaled(&self, count: usize) -> usize {
        (count * self.scale_percent / 100).max(1)
    }
}

fn usage(message: &str) -> BenchError {
    BenchError::Usage(String::from(message))
}

fn number<T: std::str::FromStr>(flag: &str, value: &str) -> Result<T> {
    value
        .parse()
        .map_err(|_| BenchError::Usage(format!("{flag} needs a number, got {value}")))
}

fn default_server_bin() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let dir = exe
        .parent()
        .ok_or_else(|| usage("executable has no directory"))?;
    Ok(dir.join("dev"))
}

struct Builder {
    database_url: Option<String>,
    server_bin: Option<PathBuf>,
    sync_dir: Option<PathBuf>,
    storage: Option<String>,
    seed: u64,
    scale_percent: usize,
    default_limit_us: u64,
    limits: BTreeMap<String, u64>,
    only: Option<String>,
}

impl Builder {
    fn apply(&mut self, flag: &str, value: String) -> Result<()> {
        match flag {
            "--database-url" => self.database_url = Some(value),
            "--server-bin" => self.server_bin = Some(PathBuf::from(value)),
            "--sync-dir" => self.sync_dir = Some(PathBuf::from(value)),
            "--storage" => self.storage = Some(value),
            "--seed" => self.seed = number(flag, &value)?,
            "--scale-percent" => self.scale_percent = number(flag, &value)?,
            "--limit-us" => self.default_limit_us = number(flag, &value)?,
            "--only" => self.only = Some(value),
            "--limit" => self.add_limit(flag, &value)?,
            other => return Err(BenchError::Usage(format!("unknown flag {other}"))),
        }
        Ok(())
    }

    fn add_limit(&mut self, flag: &str, value: &str) -> Result<()> {
        let (name, micros) = value
            .split_once('=')
            .ok_or_else(|| usage("--limit needs name=microseconds"))?;
        self.limits
            .insert(String::from(name), number(flag, micros)?);
        Ok(())
    }

    fn finish(self) -> Result<Config> {
        if self.scale_percent == 0 || self.scale_percent > MAX_SCALE_PERCENT {
            return Err(usage("--scale-percent must be 1..=1000"));
        }
        let server_bin = match self.server_bin {
            Some(path) => path,
            None => default_server_bin()?,
        };
        Ok(Config {
            database_url: self
                .database_url
                .ok_or_else(|| usage("--database-url is required"))?,
            server_bin,
            sync_dir: self
                .sync_dir
                .ok_or_else(|| usage("--sync-dir must name a directory on the database's disk"))?,
            storage: self
                .storage
                .ok_or_else(|| usage("--storage label is required"))?,
            seed: self.seed,
            scale_percent: self.scale_percent,
            default_limit_us: self.default_limit_us,
            limits: self.limits,
            only: self.only,
        })
    }
}

pub fn parse(args: impl Iterator<Item = String>, database_url: Option<String>) -> Result<Config> {
    let mut builder = Builder {
        database_url,
        server_bin: None,
        sync_dir: None,
        storage: None,
        seed: DEFAULT_SEED,
        scale_percent: 100,
        default_limit_us: DEFAULT_LIMIT_US,
        limits: BTreeMap::new(),
        only: None,
    };
    let mut args = args;
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| BenchError::Usage(format!("{flag} needs a value")))?;
        builder.apply(&flag, value)?;
    }
    builder.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> std::vec::IntoIter<String> {
        items
            .iter()
            .map(|item| String::from(*item))
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn per_operation_limit_overrides_the_default() {
        let config = parse(
            args(&[
                "--sync-dir",
                "/x",
                "--storage",
                "t",
                "--limit",
                "api_read=2500",
                "--limit-us",
                "900",
            ]),
            Some(String::from("postgres://u@h/d")),
        );
        assert_eq!(
            config.as_ref().map(|c| c.limit_us("api_read")).ok(),
            Some(2_500)
        );
        assert_eq!(
            config.as_ref().map(|c| c.limit_us("enqueue")).ok(),
            Some(900)
        );
    }

    #[test]
    fn missing_database_url_is_a_usage_error() {
        let result = parse(args(&["--sync-dir", "/x", "--storage", "t"]), None);
        assert!(matches!(result, Err(BenchError::Usage(_))));
    }

    #[test]
    fn unknown_flag_is_a_usage_error() {
        let result = parse(args(&["--bogus", "1"]), Some(String::from("u")));
        assert!(matches!(result, Err(BenchError::Usage(_))));
    }
}
