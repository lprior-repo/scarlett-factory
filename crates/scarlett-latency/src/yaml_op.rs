use std::hint::black_box;

use scarlett_flow::yaml;

use crate::clock::{Stopwatch, nanos};
use crate::error::{BenchError, Result};
use crate::sampler::Operation;

pub const SMALL_WORKFLOW: &str = "nodes:\n  seed: {step: noop, next: double}\n  double: {step: noop, next: combine}\n  combine: {step: noop, next: done}\n  done: {step: noop}\n";

fn load_small(salt: u64) -> Result<u64> {
    let source = black_box(SMALL_WORKFLOW);
    let watch = Stopwatch::start();
    let loaded = yaml::load(source);
    let elapsed = watch.elapsed();
    let graph = loaded.map_err(|error| BenchError::Workflow(error.message))?;
    let nodes = graph.graph().nodes.len();
    if nodes != 4 {
        return Err(BenchError::Workflow(format!(
            "expected 4 nodes, loaded {nodes} (salt {salt})"
        )));
    }
    nanos(elapsed)
}

pub struct YamlLoad;

impl Operation for YamlLoad {
    async fn once(&mut self, _index: usize, salt: u64) -> Result<u64> {
        load_small(salt)
    }
}
