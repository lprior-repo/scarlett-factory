use super::*;
use super::super::super::{
    request_auth::RequestAuth,
    stored_judge_runtime::{ExperimentJudges, resolve_experiment_judges},
    workflows,
};
use output_processor::ProcessorError;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
pub(super) struct ScoringPlan {
    user: String,
    org: String,
    project: uuid::Uuid,
    ids: Vec<String>,
    versions: std::collections::BTreeMap<String, String>,
}

impl ScoringPlan {
    pub(super) async fn resolve(
        tx: &mut sqlx::PgConnection,
        scope: &StoredScope,
        references: &Value,
        pins: Option<&Value>,
        headers: &HeaderMap,
    ) -> Result<Self, Response> {
        let judges = resolve_experiment_judges(tx, scope, references, pins).await;
        match judges {
            Ok(Some(judges)) => Ok(Self {
                user: scope.user_id().to_owned(),
                org: scope.org_id().to_owned(),
                project: scope.project_id(),
                ids: judges.ids,
                versions: judges.versions,
            }),
            Ok(None) => Err(native_json(StatusCode::BAD_REQUEST,
                json!({"error":"Experiment scorer not found or not configured"}), headers)),
            Err(_) => Err(native_json(StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error resolving experiment scorers"}), headers)),
        }
    }

    pub(super) fn extend_pins(&self, pins: &mut Value) {
        for (id, version) in &self.versions {
            pins[id.as_str()] = Value::String(version.clone());
        }
    }

    pub(super) fn into_parts(self) -> (RequestAuth, String, ExperimentJudges) {
        let auth = RequestAuth {
            user_id: self.user,
            org_id: self.org,
            project_id: Some(self.project),
        };
        let judges = ExperimentJudges { ids: self.ids, versions: self.versions };
        (auth, self.project.to_string(), judges)
    }
}

pub(super) enum TargetRun<'a> {
    Agent(&'a AgentRun),
    Output,
    Workflow(&'a str, &'static [&'static str]),
}

impl<'a> TargetRun<'a> {
    pub(super) fn resolve(kind: &str, id: &'a str, agent: Option<&'a AgentRun>) -> Option<Self> {
        match (kind, id, agent) {
            ("agent", _, Some(run)) if run.id == id => Some(Self::Agent(run)),
            ("workflow", output_processor::TARGET_ID, None) => Some(Self::Output),
            ("workflow", _, None) => workflows::PROCESSORS.into_iter()
                .find(|(name, _)| *name == id)
                .map(|(_, steps)| Self::Workflow(id, steps)),
            _ => None,
        }
    }

    pub(super) fn validate(&self, input: &Value) -> Result<(), ProcessorError> {
        match self {
            Self::Agent(_) => agent::validate(input),
            Self::Output => output_processor::validate(input),
            Self::Workflow(_, _) if input["phase"] == "input" => Ok(()),
            Self::Workflow(_, _) => Err(ProcessorError::Input("Expected the input phase")),
        }
    }

    pub(super) async fn execute(
        self,
        project: &ProjectReads,
        job: &ClaimedJob,
    ) -> (Result<Value, ProcessorError>, i32) {
        match self {
            Self::Agent(run) => {
                let scope = run.scope.as_ref().map(agent::PersistedScope::to_scope);
                run.execute(project, &job.input, job.request_context.as_ref().map(|v| &v.0), scope.as_ref()).await
            }
            Self::Output => (output_processor::execute(&job.input, &job.request_context_map()), 0),
            Self::Workflow(id, steps) => {
                let run = workflows::run_processor_steps(id, steps, Some(job.input.clone()), || {
                    Utc::now().timestamp_millis()
                });
                let result = run.outcome.map_err(|error| ProcessorError::Agent(
                    error["message"].as_str().map_or_else(|| error.to_string(), str::to_owned),
                ));
                (result, 0)
            }
        }
    }
}
