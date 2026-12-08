//! The production `TurnRunner`: the native harness runtime over the process's live-run registry,
//! calling the model through the Rig transport from `build_turn_model`.

use std::sync::Arc;

use factory_live_sessions::live_runs::LiveRunRegistry;
use factory_turn::FactoryError;
use factory_turn::rig_http::RigHttp;
use factory_turn::turn_wire::ModelConfig;
use mastra_harness::env::SystemEnv;
use mastra_harness::messages::UserTurn;
use mastra_harness::request::Model;
use mastra_harness::rig::turn_model;
use mastra_harness::run::{EventSink, Runtime, Turn};

use super::send_message::TurnRunner;
use crate::live_run_lifecycle::LiveRuns;

/// The production harness runtime: Rig transport, system clock and ids, live-run lifecycle.
pub type HarnessRuntime = Runtime<(RigHttp, ModelConfig), SystemEnv, LiveRuns>;

/// The production runtime for `model` at `base_url`, authenticated with `api_key`, registering
/// its turns in `runs`.
pub fn harness_runtime(
    model: Model,
    base_url: impl Into<String>,
    api_key: impl Into<String>,
    runs: Arc<LiveRunRegistry>,
) -> Result<HarnessRuntime, FactoryError> {
    Ok(Runtime {
        provider: turn_model(model.id.clone(), base_url, api_key)?,
        env: SystemEnv::default(),
        lifecycle: LiveRuns(runs),
        model,
    })
}

impl TurnRunner for HarnessRuntime {
    fn run_turn(
        &self,
        sink: &dyn EventSink,
        thread: &str,
        resource: &str,
        system: &str,
        prompt: &UserTurn,
    ) -> impl Future<Output = Result<Turn, FactoryError>> + Send {
        Runtime::run_turn_with_sink(self, sink, thread, resource, system, prompt)
    }
}
