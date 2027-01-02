use std::time::{Duration, Instant};

use crate::error::{BenchError, Result};

pub struct Stopwatch(Instant);

impl Stopwatch {
    pub fn start() -> Self {
        Self(Instant::now())
    }

    pub fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
}

pub fn nanos(duration: Duration) -> Result<u64> {
    u64::try_from(duration.as_nanos())
        .map_err(|_| BenchError::Engine(String::from("duration exceeds u64 nanoseconds")))
}
