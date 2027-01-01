#![forbid(unsafe_code)]

pub const ATT3_MAX_GRAPH_NODES: usize = 2_000;
pub const ATT3_MAX_GRAPH_EDGES: usize = 10_000;
pub const ATT3_MAX_WORKFLOW_BYTES: usize = 1_048_576;
pub const ATT3_MAX_PAYLOAD_BYTES: usize = 262_144;
pub const ATT3_MAX_RUNNING_STEPS: usize = 1_000;
pub const ATT3_MAX_LOG_RECORDS: usize = 100_000;
pub const ATT3_MAX_LOG_BYTES: usize = 64 * 1_048_576;
pub const ATT3_MAX_SNAPSHOT_RECORDS: usize = 500;
pub const ATT3_MAX_SNAPSHOT_BYTES: usize = 4 * 1_048_576;
pub const ATT3_MAX_EXECUTIONS: usize = 32;
pub const ATT3_MAX_NESTED_RUN_DEPTH: usize = 8;

pub const MAX_GRAPH_NODES: usize = ATT3_MAX_GRAPH_NODES;
pub const MAX_GRAPH_EDGES: usize = ATT3_MAX_GRAPH_EDGES;
pub const MAX_WORKFLOW_BYTES: usize = ATT3_MAX_WORKFLOW_BYTES;
pub const MAX_PAYLOAD_BYTES: usize = ATT3_MAX_PAYLOAD_BYTES;
pub const MAX_RUNNING_STEPS: usize = ATT3_MAX_RUNNING_STEPS;
pub const MAX_LOG_RECORDS: usize = ATT3_MAX_LOG_RECORDS;
pub const MAX_LOG_BYTES: usize = ATT3_MAX_LOG_BYTES;
pub const MAX_SNAPSHOT_RECORDS: usize = ATT3_MAX_SNAPSHOT_RECORDS;
pub const MAX_SNAPSHOT_BYTES: usize = ATT3_MAX_SNAPSHOT_BYTES;
pub const MAX_EXECUTIONS: usize = ATT3_MAX_EXECUTIONS;
pub const MAX_NESTED_RUN_DEPTH: usize = ATT3_MAX_NESTED_RUN_DEPTH;

const _: () = assert!(ATT3_MAX_GRAPH_NODES > 0);
const _: () = assert!(ATT3_MAX_GRAPH_EDGES > 0);
const _: () = assert!(ATT3_MAX_WORKFLOW_BYTES > 0);
const _: () = assert!(ATT3_MAX_PAYLOAD_BYTES > 0);
const _: () = assert!(ATT3_MAX_RUNNING_STEPS > 0);
const _: () = assert!(ATT3_MAX_LOG_RECORDS > 0);
const _: () = assert!(ATT3_MAX_LOG_BYTES > 0);
const _: () = assert!(ATT3_MAX_SNAPSHOT_RECORDS > 0);
const _: () = assert!(ATT3_MAX_SNAPSHOT_BYTES > 0);
const _: () = assert!(ATT3_MAX_EXECUTIONS > 0);
const _: () = assert!(ATT3_MAX_NESTED_RUN_DEPTH > 0);
const _: () = assert!(MAX_GRAPH_NODES > 0);
const _: () = assert!(MAX_GRAPH_EDGES > 0);
const _: () = assert!(MAX_WORKFLOW_BYTES > 0);
const _: () = assert!(MAX_PAYLOAD_BYTES > 0);
const _: () = assert!(MAX_RUNNING_STEPS > 0);
const _: () = assert!(MAX_LOG_RECORDS > 0);
const _: () = assert!(MAX_LOG_BYTES > 0);
const _: () = assert!(MAX_SNAPSHOT_RECORDS > 0);
const _: () = assert!(MAX_SNAPSHOT_BYTES > 0);
const _: () = assert!(MAX_EXECUTIONS > 0);
const _: () = assert!(MAX_NESTED_RUN_DEPTH > 0);
const _: () = assert!(MAX_GRAPH_NODES == ATT3_MAX_GRAPH_NODES);
const _: () = assert!(MAX_GRAPH_EDGES == ATT3_MAX_GRAPH_EDGES);
const _: () = assert!(MAX_WORKFLOW_BYTES == ATT3_MAX_WORKFLOW_BYTES);
const _: () = assert!(MAX_PAYLOAD_BYTES == ATT3_MAX_PAYLOAD_BYTES);
const _: () = assert!(MAX_RUNNING_STEPS == ATT3_MAX_RUNNING_STEPS);
const _: () = assert!(MAX_LOG_RECORDS == ATT3_MAX_LOG_RECORDS);
const _: () = assert!(MAX_LOG_BYTES == ATT3_MAX_LOG_BYTES);
const _: () = assert!(MAX_SNAPSHOT_RECORDS == ATT3_MAX_SNAPSHOT_RECORDS);
const _: () = assert!(MAX_SNAPSHOT_BYTES == ATT3_MAX_SNAPSHOT_BYTES);
const _: () = assert!(MAX_EXECUTIONS == ATT3_MAX_EXECUTIONS);
const _: () = assert!(MAX_NESTED_RUN_DEPTH == ATT3_MAX_NESTED_RUN_DEPTH);
const _: () = assert!(MAX_NESTED_RUN_DEPTH < MAX_EXECUTIONS);
const _: () = assert!(MAX_EXECUTIONS < MAX_SNAPSHOT_RECORDS);
const _: () = assert!(MAX_SNAPSHOT_RECORDS < MAX_RUNNING_STEPS);
const _: () = assert!(MAX_RUNNING_STEPS < MAX_GRAPH_NODES);
const _: () = assert!(MAX_GRAPH_NODES < MAX_LOG_RECORDS);
const _: () = assert!(MAX_LOG_RECORDS > MAX_GRAPH_EDGES);
const _: () = assert!(MAX_GRAPH_NODES < MAX_GRAPH_EDGES);
const _: () = assert!(MAX_NESTED_RUN_DEPTH < MAX_SNAPSHOT_RECORDS);
const _: () = assert!(MAX_NESTED_RUN_DEPTH < MAX_RUNNING_STEPS);
const _: () = assert!(MAX_NESTED_RUN_DEPTH < MAX_GRAPH_NODES);
const _: () = assert!(MAX_NESTED_RUN_DEPTH < MAX_LOG_RECORDS);
const _: () = assert!(MAX_NESTED_RUN_DEPTH < MAX_GRAPH_EDGES);
const _: () = assert!(MAX_EXECUTIONS < MAX_RUNNING_STEPS);
const _: () = assert!(MAX_EXECUTIONS < MAX_GRAPH_NODES);
const _: () = assert!(MAX_EXECUTIONS < MAX_LOG_RECORDS);
const _: () = assert!(MAX_EXECUTIONS < MAX_GRAPH_EDGES);
const _: () = assert!(MAX_SNAPSHOT_RECORDS < MAX_GRAPH_NODES);
const _: () = assert!(MAX_SNAPSHOT_RECORDS < MAX_LOG_RECORDS);
const _: () = assert!(MAX_SNAPSHOT_RECORDS < MAX_GRAPH_EDGES);
const _: () = assert!(MAX_RUNNING_STEPS < MAX_LOG_RECORDS);
const _: () = assert!(MAX_RUNNING_STEPS < MAX_GRAPH_EDGES);
const _: () = assert!(MAX_PAYLOAD_BYTES < MAX_WORKFLOW_BYTES);
const _: () = assert!(MAX_WORKFLOW_BYTES < MAX_SNAPSHOT_BYTES);
const _: () = assert!(MAX_SNAPSHOT_BYTES < MAX_LOG_BYTES);
const _: () = assert!(MAX_PAYLOAD_BYTES < MAX_SNAPSHOT_BYTES);
const _: () = assert!(MAX_PAYLOAD_BYTES < MAX_LOG_BYTES);
const _: () = assert!(MAX_WORKFLOW_BYTES < MAX_LOG_BYTES);
const _: () = assert!(ATT3_MAX_NESTED_RUN_DEPTH < ATT3_MAX_EXECUTIONS);
const _: () = assert!(ATT3_MAX_EXECUTIONS < ATT3_MAX_SNAPSHOT_RECORDS);
const _: () = assert!(ATT3_MAX_SNAPSHOT_RECORDS < ATT3_MAX_RUNNING_STEPS);
const _: () = assert!(ATT3_MAX_RUNNING_STEPS < ATT3_MAX_GRAPH_NODES);
const _: () = assert!(ATT3_MAX_GRAPH_NODES < ATT3_MAX_LOG_RECORDS);
const _: () = assert!(ATT3_MAX_LOG_RECORDS > ATT3_MAX_GRAPH_EDGES);
const _: () = assert!(ATT3_MAX_GRAPH_NODES < ATT3_MAX_GRAPH_EDGES);
const _: () = assert!(ATT3_MAX_PAYLOAD_BYTES < ATT3_MAX_WORKFLOW_BYTES);
const _: () = assert!(ATT3_MAX_WORKFLOW_BYTES < ATT3_MAX_SNAPSHOT_BYTES);
const _: () = assert!(ATT3_MAX_SNAPSHOT_BYTES < ATT3_MAX_LOG_BYTES);
const _: () = assert!(ATT3_MAX_PAYLOAD_BYTES < ATT3_MAX_SNAPSHOT_BYTES);
const _: () = assert!(ATT3_MAX_PAYLOAD_BYTES < ATT3_MAX_LOG_BYTES);
const _: () = assert!(ATT3_MAX_WORKFLOW_BYTES < ATT3_MAX_LOG_BYTES);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    pub max_nodes: usize,
    pub max_edges: usize,
    pub max_workflow_bytes: usize,
    pub max_payload_bytes: usize,
    pub max_running_steps: usize,
    pub max_log_records: usize,
    pub max_log_bytes: usize,
    pub max_snapshot_records: usize,
    pub max_snapshot_bytes: usize,
    pub max_executions: usize,
    pub max_nested_run_depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_nodes: MAX_GRAPH_NODES,
            max_edges: MAX_GRAPH_EDGES,
            max_workflow_bytes: MAX_WORKFLOW_BYTES,
            max_payload_bytes: MAX_PAYLOAD_BYTES,
            max_running_steps: MAX_RUNNING_STEPS,
            max_log_records: MAX_LOG_RECORDS,
            max_log_bytes: MAX_LOG_BYTES,
            max_snapshot_records: MAX_SNAPSHOT_RECORDS,
            max_snapshot_bytes: MAX_SNAPSHOT_BYTES,
            max_executions: MAX_EXECUTIONS,
            max_nested_run_depth: MAX_NESTED_RUN_DEPTH,
        }
    }
}

impl Limits {
    pub const fn validate(&self) -> Result<(), &'static str> {
        if self.max_nodes > MAX_GRAPH_NODES {
            return Err("max_nodes exceeds ATT3 bound");
        }
        if self.max_edges > MAX_GRAPH_EDGES {
            return Err("max_edges exceeds ATT3 bound");
        }
        if self.max_workflow_bytes > MAX_WORKFLOW_BYTES {
            return Err("max_workflow_bytes exceeds ATT3 bound");
        }
        if self.max_payload_bytes > MAX_PAYLOAD_BYTES {
            return Err("max_payload_bytes exceeds ATT3 bound");
        }
        if self.max_running_steps > MAX_RUNNING_STEPS {
            return Err("max_running_steps exceeds ATT3 bound");
        }
        if self.max_log_records > MAX_LOG_RECORDS {
            return Err("max_log_records exceeds ATT3 bound");
        }
        if self.max_log_bytes > MAX_LOG_BYTES {
            return Err("max_log_bytes exceeds ATT3 bound");
        }
        if self.max_snapshot_records > MAX_SNAPSHOT_RECORDS {
            return Err("max_snapshot_records exceeds ATT3 bound");
        }
        if self.max_snapshot_bytes > MAX_SNAPSHOT_BYTES {
            return Err("max_snapshot_bytes exceeds ATT3 bound");
        }
        if self.max_executions > MAX_EXECUTIONS {
            return Err("max_executions exceeds ATT3 bound");
        }
        if self.max_nested_run_depth > MAX_NESTED_RUN_DEPTH {
            return Err("max_nested_run_depth exceeds ATT3 bound");
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        max_nodes: usize,
        max_edges: usize,
        max_workflow_bytes: usize,
        max_payload_bytes: usize,
        max_running_steps: usize,
        max_log_records: usize,
        max_log_bytes: usize,
        max_snapshot_records: usize,
        max_snapshot_bytes: usize,
        max_executions: usize,
        max_nested_run_depth: usize,
    ) -> Result<Self, &'static str> {
        let limits = Self {
            max_nodes,
            max_edges,
            max_workflow_bytes,
            max_payload_bytes,
            max_running_steps,
            max_log_records,
            max_log_bytes,
            max_snapshot_records,
            max_snapshot_bytes,
            max_executions,
            max_nested_run_depth,
        };
        limits.validate().map(|()| limits)
    }
}

#[cfg(kani)]
mod kani_proofs {
    use super::*;

    #[kani::proof]
    fn checked_limits_never_exceed_hard_bounds() {
        let limits = Limits {
            max_nodes: kani::any(),
            max_edges: kani::any(),
            max_workflow_bytes: kani::any(),
            max_payload_bytes: kani::any(),
            max_running_steps: kani::any(),
            max_log_records: kani::any(),
            max_log_bytes: kani::any(),
            max_snapshot_records: kani::any(),
            max_snapshot_bytes: kani::any(),
            max_executions: kani::any(),
            max_nested_run_depth: kani::any(),
        };
        if limits.validate().is_ok() {
            assert!(limits.max_nodes <= MAX_GRAPH_NODES);
            assert!(limits.max_edges <= MAX_GRAPH_EDGES);
            assert!(limits.max_workflow_bytes <= MAX_WORKFLOW_BYTES);
            assert!(limits.max_payload_bytes <= MAX_PAYLOAD_BYTES);
            assert!(limits.max_running_steps <= MAX_RUNNING_STEPS);
            assert!(limits.max_log_records <= MAX_LOG_RECORDS);
            assert!(limits.max_log_bytes <= MAX_LOG_BYTES);
            assert!(limits.max_snapshot_records <= MAX_SNAPSHOT_RECORDS);
            assert!(limits.max_snapshot_bytes <= MAX_SNAPSHOT_BYTES);
            assert!(limits.max_executions <= MAX_EXECUTIONS);
            assert!(limits.max_nested_run_depth <= MAX_NESTED_RUN_DEPTH);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_att3_bounds() {
        assert_eq!(Limits::default().validate(), Ok(()));
        assert_eq!(Limits::default().max_nodes, ATT3_MAX_GRAPH_NODES);
    }

    #[test]
    fn smaller_quotas_are_accepted() {
        let limits = Limits {
            max_nodes: 1,
            max_payload_bytes: 0,
            ..Default::default()
        };
        assert_eq!(limits.validate(), Ok(()));
    }

    #[test]
    fn values_above_each_bound_are_rejected() {
        let limits = Limits {
            max_edges: MAX_GRAPH_EDGES + 1,
            ..Default::default()
        };
        assert!(limits.validate().is_err());
        let limits = Limits {
            max_log_bytes: MAX_LOG_BYTES + 1,
            ..Default::default()
        };
        assert!(limits.validate().is_err());
    }
}
