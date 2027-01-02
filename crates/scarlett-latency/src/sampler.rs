use std::future::Future;

use crate::error::{BenchError, Result};
use crate::seed::Seed;
use crate::stats::{Summary, summarize};

#[derive(Debug, Clone, Copy)]
pub struct Plan {
    pub name: &'static str,
    pub warmup: usize,
    pub samples: usize,
    pub gated: bool,
}

#[derive(Debug, Clone)]
pub struct Measured {
    pub plan: Plan,
    pub summary: Summary,
    pub load1: String,
}

pub const CONCURRENCY: usize = 1;

pub trait Operation {
    fn once(&mut self, index: usize, salt: u64) -> impl Future<Output = Result<u64>>;
}

pub async fn measure(
    plan: Plan,
    seed: &mut Seed,
    operation: &mut impl Operation,
) -> Result<Measured> {
    if plan.samples == 0 {
        return Err(BenchError::Engine(String::from("no samples requested")));
    }
    for index in 0..plan.warmup {
        operation.once(index, seed.next()).await?;
    }
    let mut nanos = Vec::with_capacity(plan.samples);
    for index in 0..plan.samples {
        nanos.push(operation.once(plan.warmup + index, seed.next()).await?);
    }
    let summary =
        summarize(nanos).ok_or_else(|| BenchError::Engine(String::from("no samples collected")))?;
    let load1 = crate::report::load1()?;
    Ok(Measured {
        plan,
        summary,
        load1,
    })
}
