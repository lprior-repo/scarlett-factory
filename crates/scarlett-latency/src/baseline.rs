use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use sqlx::PgPool;

use crate::clock::{Stopwatch, nanos};
use crate::durable::connect;
use crate::error::{BenchError, Result};
use crate::sampler::Operation;

const BLOCK_LEN: usize = 8 * 1024;
const BLOCK_BYTES: u64 = 8 * 1024;
const BLOCKS: u64 = 16;

pub struct Fdatasync {
    file: File,
    block: Vec<u8>,
    position: u64,
}

impl Fdatasync {
    pub fn open(dir: &Path, label: &str) -> Result<Self> {
        let path = dir.join(format!("{label}.fdatasync"));
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        file.write_all(&vec![0_u8; BLOCK_LEN * 16])?;
        file.sync_all()?;
        Ok(Self {
            file,
            block: vec![0xA5; BLOCK_LEN],
            position: 0,
        })
    }
}

impl Operation for Fdatasync {
    async fn once(&mut self, _index: usize, _salt: u64) -> Result<u64> {
        self.file
            .seek(SeekFrom::Start(self.position * BLOCK_BYTES))?;
        self.position = (self.position + 1) % BLOCKS;
        let watch = Stopwatch::start();
        self.file.write_all(&self.block)?;
        self.file.sync_data()?;
        nanos(watch.elapsed())
    }
}

pub struct PgCommit {
    pool: PgPool,
}

impl PgCommit {
    pub async fn new(url: &str) -> Result<Self> {
        let pool = connect(url).await?;
        sqlx::query("CREATE TABLE IF NOT EXISTS latency_commit (id bigint NOT NULL)")
            .execute(&pool)
            .await?;
        Ok(Self { pool })
    }
}

impl Operation for PgCommit {
    async fn once(&mut self, index: usize, _salt: u64) -> Result<u64> {
        let id = i64::try_from(index)
            .map_err(|_| BenchError::Engine(String::from("sample index exceeds i64")))?;
        let watch = Stopwatch::start();
        let done = sqlx::query("INSERT INTO latency_commit (id) VALUES ($1)")
            .bind(id)
            .execute(&self.pool)
            .await;
        let elapsed = watch.elapsed();
        done?;
        nanos(elapsed)
    }
}
