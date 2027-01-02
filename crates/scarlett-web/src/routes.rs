use dioxus::prelude::*;
use std::str::FromStr;

use crate::new_session::{CardNewSession, NewSession, UserNewSession, WorkspaceNewSession};
use crate::pages::*;
use crate::playground::{AgentTab, ConversationTab};
use crate::run_source::RunSource;
use crate::screens::agent_editor::agents::{CreateAgent, EditAgent};
use crate::screens::agent_editor::prompts::{CreatePrompt, EditPrompt, Prompts, PromptsWithoutProject};
use crate::screens::{
    ProjectRunSandbox, ProjectRunTerminal, RunSandbox, RunTerminal, RunTerminalFull, RunWorkspace,
    RunWorkspaces,
};
use crate::shell::{AppShell, FactoryShell};
use crate::workflow_runs::{
    ProjectScope, WorkflowDefinition, WorkflowRun, WorkflowRuns, WorkflowSegment, Workflows,
};

impl Route {
    pub(crate) fn project_id(&self) -> Option<&str> {
        match self {
            Self::FactoryWorkflows { project_id, .. }
            | Self::FactoryRunApiWorkflowDefinition { project_id, .. }
            | Self::FactoryAgentApiWorkflowDefinition { project_id, .. }
            | Self::FactoryObservabilityTraces { project_id, .. }
            | Self::FactoryObservabilityTrace { project_id, .. }
            | Self::FactoryWorkflowDefinition { project_id, .. }
            | Self::FactoryWorkflowRuns { project_id, .. }
            | Self::FactoryWorkflowRun { project_id, .. }
            | Self::FactoryRunSandbox { project_id, .. }
            | Self::FactoryRunTerminal { project_id, .. }
            | Self::FactoryRunTerminalFull { project_id, .. } => Some(project_id),
            _ => None,
        }
    }

    pub(crate) fn in_project(self, project_id: &str) -> Self {
        let project_id = project_id.to_owned();
        match self {
            Self::Workflows {
                source,
                workflow_id,
            } => Self::FactoryWorkflows {
                project_id,
                source,
                workflow_id,
            },
            Self::RunApiWorkflowDefinition { name } => {
                Self::FactoryRunApiWorkflowDefinition { project_id, name }
            }
            Self::AgentApiWorkflowDefinition { id, tab, run_id } => {
                Self::FactoryAgentApiWorkflowDefinition {
                    project_id,
                    id,
                    tab,
                    run_id,
                }
            }
            Self::ObservabilityTraces { filters } => Self::FactoryObservabilityTraces {
                project_id,
                filters,
            },
            Self::ObservabilityTrace { trace_id, filters } => Self::FactoryObservabilityTrace {
                project_id,
                trace_id,
                filters,
            },
            Self::WorkflowDefinition { workflow_id } => Self::FactoryWorkflowDefinition {
                project_id,
                workflow_id,
            },
            Self::WorkflowRuns { workflow_id, page } => Self::FactoryWorkflowRuns {
                project_id,
                workflow_id,
                page,
            },
            Self::WorkflowRun {
                workflow_id,
                run_id,
            } => Self::FactoryWorkflowRun {
                project_id,
                workflow_id,
                run_id,
            },
            Self::RunSandbox {
                workflow_id,
                run_id,
                mode,
            } => Self::FactoryRunSandbox {
                project_id,
                workflow_id,
                run_id,
                mode,
            },
            Self::RunTerminal {
                workflow_id,
                run_id,
                ..
            } => Self::FactoryRunTerminal {
                project_id,
                workflow_id,
                run_id,
            },
            Self::RunTerminalFull {
                workflow_id,
                run_id,
                ..
            } => Self::FactoryRunTerminalFull {
                project_id,
                workflow_id,
                run_id,
            },
            route => route,
        }
    }
}

#[component]
fn FactoryWorkflowsScreen(
    project_id: String,
    source: Option<String>,
    workflow_id: Option<WorkflowSegment>,
) -> Element {
    let child =
        rsx! { ProjectScope { project: project_id.clone(), Workflows { source, workflow_id } } };
    rsx! { FactoryShell { project_id, active: "workflows".to_string(), board_context: false, child } }
}

#[component]
fn FactoryRunApiDefinitionScreen(project_id: String, name: WorkflowSegment) -> Element {
    let workflow_id = name.as_str().to_owned();
    let key = format!("{project_id}/{name}");
    let child = rsx! { ProjectScope { project: project_id.clone(),
        for (key, workflow_id) in [(key, workflow_id)] {
            crate::screens::workflows::RunApiWorkflowDetail { key: "{key}", workflow_id }
        }
    } };
    rsx! { FactoryShell { project_id, active: "workflows".to_string(), board_context: false, child } }
}

#[component]
fn FactoryAgentApiDefinitionScreen(
    project_id: String,
    id: WorkflowSegment,
    tab: Option<String>,
    run_id: Option<WorkflowSegment>,
) -> Element {
    let key = format!("{project_id}/{id}/{run_id:?}/{tab:?}");
    let workflow_id = id.as_str().to_owned();
    let run_id = run_id.map(|id| id.as_str().to_owned());
    let child = rsx! { ProjectScope { project: project_id.clone(),
        for (key, workflow_id, run_id, tab) in [(key, workflow_id, run_id, tab)] {
            crate::screens::workflows::AgentApiWorkflow { key: "{key}", workflow_id, run_id, active_tab: tab }
        }
    } };
    rsx! { FactoryShell { project_id, active: "workflows".to_string(), board_context: false, child } }
}

#[component]
fn FactoryObservabilityScreen(
    project_id: String,
    filters: crate::screens::workflows::ObservabilityFilters,
) -> Element {
    let child = rsx! { ProjectScope { project: project_id.clone(), crate::screens::workflows::ObservabilityTraces { filters } } };
    rsx! { FactoryShell { project_id, active: "workflows".to_string(), board_context: false, child } }
}

#[component]
fn FactoryTraceScreen(
    project_id: String,
    trace_id: WorkflowSegment,
    filters: crate::screens::workflows::ObservabilityFilters,
) -> Element {
    let child = rsx! { ProjectScope { project: project_id.clone(), crate::screens::workflows::ObservabilityTrace { trace_id: trace_id.as_str().to_owned(), filters } } };
    rsx! { FactoryShell { project_id, active: "workflows".to_string(), board_context: false, child } }
}

#[component]
fn FactoryDefinitionScreen(project_id: String, workflow_id: WorkflowSegment) -> Element {
    let child =
        rsx! { ProjectScope { project: project_id.clone(), WorkflowDefinition { workflow_id } } };
    rsx! { FactoryShell { project_id, active: "workflows".to_string(), board_context: false, child } }
}

#[component]
fn FactoryRunsScreen(
    project_id: String,
    workflow_id: WorkflowSegment,
    page: Option<u32>,
) -> Element {
    let child =
        rsx! { ProjectScope { project: project_id.clone(), WorkflowRuns { workflow_id, page } } };
    rsx! { FactoryShell { project_id, active: "workflows".to_string(), board_context: false, child } }
}

#[component]
fn FactoryRunScreen(
    project_id: String,
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
) -> Element {
    let child =
        rsx! { ProjectScope { project: project_id.clone(), WorkflowRun { workflow_id, run_id } } };
    rsx! { FactoryShell { project_id, active: "workflows".to_string(), board_context: false, child } }
}

#[component]
fn FactorySandboxScreen(
    project_id: String,
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
    mode: Option<String>,
) -> Element {
    let child = rsx! { ProjectScope { project: project_id.clone(), ProjectRunSandbox { project_id: project_id.clone(), workflow_id, run_id, mode } } };
    rsx! { FactoryShell { project_id, active: "workflows".to_string(), board_context: false, child } }
}

#[component]
fn FactoryTerminalScreen(
    project_id: String,
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
) -> Element {
    let child = rsx! { ProjectScope { project: project_id.clone(), ProjectRunTerminal { project_id: project_id.clone(), workflow_id, run_id, chromeless: false } } };
    rsx! { FactoryShell { project_id, active: "workflows".to_string(), board_context: false, child } }
}

#[component]
fn FactoryTerminalFullScreen(
    project_id: String,
    workflow_id: WorkflowSegment,
    run_id: WorkflowSegment,
) -> Element {
    let child = rsx! { ProjectScope { project: project_id.clone(), ProjectRunTerminal { project_id: project_id.clone(), workflow_id, run_id, chromeless: true } } };
    rsx! { FactoryShell { project_id, active: "workflows".to_string(), board_context: false, child } }
}

#[component]
fn FactoryKnowledgeExplorer(
    project_id: String,
    instance: Option<String>,
    page: Option<String>,
    item: Option<String>,
    view: Option<String>,
) -> Element {
    let flags = crate::features::use_flags();
    let child = match crate::features::availability(&flags.read(), crate::features::Feature::Knowledge) {
        crate::features::Availability::Enabled => {
            let query: String = form_urlencoded::Serializer::new(String::new())
                .extend_pairs([("instance", instance), ("page", page), ("item", item), ("view", view)]
                    .into_iter().filter_map(|(key, value)| value.filter(|value| !value.is_empty()).map(|value| (key, value))))
                .finish();
            rsx! { KnowledgeExplorerContent { key: "{project_id}/{query}", project_id: project_id.clone(), query } }
        }
        crate::features::Availability::Loading => rsx! { p { role: "status", "Loading Factory features…" } },
        crate::features::Availability::Disabled => rsx! { p { role: "status", "Knowledge is not available." } },
        crate::features::Availability::Failed(error) => crate::ui::problem_notice(error),
    };
    rsx! { FactoryShell { project_id, active: "knowledge".to_owned(), board_context: false, child } }
}

#[component]
fn KnowledgeExplorerContent(project_id: String, query: String) -> Element {
    let shell = use_context::<crate::shell::FactoryShellData>();
    let data = shell.read();
    let Some((project, _)) = crate::shell::catalog_for_project(&data, &project_id) else { return rsx! {} };
    rsx! { crate::screens::knowledge_graph::screen::KnowledgeScreen {
        project_id, organization: project.name.clone(), initial_query: query,
    } }
}

pub(crate) fn raw_query(location: &str) -> &str {
    location
        .split_once('?')
        .map_or("", |(_, query)| query.split('#').next().unwrap_or(query))
}

pub(crate) fn with_project(path: &str, project_id: &str) -> String {
    let (location, fragment) = path
        .split_once('#')
        .map_or((path, ""), |(location, fragment)| (location, fragment));
    let (route, query) = location
        .split_once('?')
        .map_or((location, ""), |(route, query)| (route, query));
    let mut pairs: Vec<&str> = query
        .split('&')
        .filter(|pair| !pair.is_empty() && !pair.starts_with("project="))
        .collect();
    let project = format!("project={}", crate::api::encode(project_id));
    pairs.push(&project);
    let mut target = format!("{route}?{}", pairs.join("&"));
    if !fragment.is_empty() {
        target.push('#');
        target.push_str(fragment);
    }
    target
}

pub(crate) fn switch_path(route: &Route, location: &str, project_id: &str) -> String {
    let project_scoped = matches!(
        route,
        Route::S19BuilderRoot {}
            | Route::S19Agents {}
            | Route::S19CreateAgent {}
            | Route::S19EditAgent { .. }
            | Route::S19ViewAgent { .. }
            | Route::S19Skills {}
            | Route::S19CreateSkill {}
            | Route::S19EditSkill { .. }
            | Route::S19ViewSkill { .. }
            | Route::S19Favorites {}
            | Route::S19Library {}
            | Route::S19Infrastructure {}
            | Route::S19Templates {}
            | Route::S19Template { .. }
    );
    if project_scoped {
        let query = raw_query(location);
        let path = if query.is_empty() {
            route.to_string()
        } else {
            format!("{route}?{query}")
        };
        with_project(&path, project_id)
    } else {
        Route::FactoryHome {
            project_id: project_id.to_owned(),
        }
        .to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Routable)]
pub(crate) enum Route {
    #[layout(AppShell)]
    #[route("/")]
    Home {},
    #[route("/prompts")]
    PromptsWithoutProject {},
    #[route("/factories/:project_id/prompts?:sort&:dir")]
    Prompts {
        project_id: String,
        sort: Option<String>,
        dir: Option<String>,
    },
    #[route("/factories/:project_id/cms/prompts/create")]
    CreatePrompt { project_id: String },
    #[route("/factories/:project_id/cms/prompts/:prompt_block_id/edit?:versionId")]
    EditPrompt {
        project_id: String,
        prompt_block_id: String,
        versionId: Option<String>,
    },
    #[route("/factories/:project_id")]
    FactoryHome { project_id: String },
    #[route("/factories/:project_id/home")]
    FactoryHomePage { project_id: String },
    #[route("/factories/:project_id/start/prototype")]
    StartPrototype { project_id: String },
    #[route("/factories/:project_id/start?:workflow_id")]
    Start {
        project_id: String,
        workflow_id: Option<String>,
    },
    #[route("/factories/:project_id/chats")]
    Chats { project_id: String },
    #[route("/factories/:project_id/chats/new")]
    ChatsNew { project_id: String },
    #[route("/factories/:project_id/chats/:chat_id")]
    ChatsDetail { project_id: String, chat_id: String },
    #[route("/factories/:project_id/ask-scarlett?:run_id")]
    AskRunApi {
        project_id: String,
        run_id: Option<String>,
    },
    #[route("/factories/:project_id/runs/:run_id?:..query")]
    RunDetail {
        project_id: String,
        run_id: String,
        query: String,
    },
    #[route("/factories/:project_id/runs/:run_id/report")]
    RunReport { project_id: String, run_id: String },
    #[route("/factories/:project_id/runs/:run_id/source")]
    RunSource { project_id: String, run_id: String },
    #[route("/factories/:project_id/runs/:run_id/ask?:..query")]
    RunAskRunApi {
        project_id: String,
        run_id: String,
        query: String,
    },
    #[route("/factories/:project_id/activity")]
    Activity { project_id: String },
    #[route("/factories/:project_id/attention")]
    Attention { project_id: String },
    #[route("/factories/:project_id/integrations")]
    Integrations { project_id: String },
    #[route("/factories/:project_id/mcps")]
    McpServers { project_id: String },
    #[route("/factories/:project_id/mcps/:server_id?:tool&:task&:event&:status&:surface&:client")]
    McpServer {
        project_id: String,
        server_id: String,
        tool: Option<String>,
        task: Option<String>,
        event: Option<String>,
        status: Option<String>,
        surface: Option<String>,
        client: Option<String>,
    },
    #[route("/factories/:project_id/processors")]
    Processors { project_id: String },
    #[route("/factories/:project_id/processors/:processor_id")]
    Processor {
        project_id: String,
        processor_id: String,
    },
    #[route("/factories/:project_id/tools?:tool")]
    Tools {
        project_id: String,
        tool: Option<String>,
    },
    #[route("/factories/:project_id/audit")]
    Audit { project_id: String },
    #[route("/factories/:project_id/boards/:board_id?:item")]
    CustomBoard {
        project_id: String,
        board_id: String,
        item: Option<String>,
    },
    #[route("/factories/:project_id/boards/:board_id/config")]
    BoardConfig {
        project_id: String,
        board_id: String,
    },
    #[route("/factories/:project_id/boards/:board_id/config/:phase_key")]
    BoardConfigPhase {
        project_id: String,
        board_id: String,
        phase_key: String,
    },
    #[route("/factories/:project_id/boards/:board_id/intake?:test&:rule#:fragment")]
    CustomIntake {
        project_id: String,
        board_id: String,
        test: Option<String>,
        rule: Option<String>,
        fragment: String,
    },
    #[route("/factories/:project_id/boards/:board_id/moves?:into")]
    BoardMoves {
        project_id: String,
        board_id: String,
        into: Option<String>,
    },
    #[route("/factories/:project_id/boards/:board_id/new-skill")]
    BoardNewSkill {
        project_id: String,
        board_id: String,
    },
    #[route("/factories/:project_id/boards/:board_id/rules?:into")]
    BoardRules {
        project_id: String,
        board_id: String,
        into: Option<String>,
    },
    #[route("/factories/:project_id/boards/:board_id/settings?:phase_key")]
    BoardSettings {
        project_id: String,
        board_id: String,
        phase_key: Option<String>,
    },
    #[route("/factories/:project_id/boards/:board_id/skills")]
    BoardSkills {
        project_id: String,
        board_id: String,
    },
    #[route("/factories/:project_id/boards/:board_id/skills/:name")]
    BoardSkill {
        project_id: String,
        board_id: String,
        name: String,
    },
    #[route("/factories/:project_id/cards/:work_item_id")]
    Card {
        project_id: String,
        work_item_id: String,
    },
    #[route("/factories/:project_id/cards/:work_item_id/new/:draft_session_id")]
    CardNewSession {
        project_id: String,
        work_item_id: String,
        draft_session_id: String,
    },
    #[route("/factories/:project_id/datasets")]
    Datasets { project_id: String },
    #[route("/factories/:project_id/datasets/:dataset_id/edit")]
    DatasetEdit {
        project_id: String,
        dataset_id: String,
    },
    #[route("/factories/:project_id/datasets/:dataset_id/items/:item_id/versions")]
    DatasetItemVersions {
        project_id: String,
        dataset_id: String,
        item_id: String,
    },
    #[route("/factories/:project_id/datasets/:dataset_id/items/:item_id")]
    DatasetItem {
        project_id: String,
        dataset_id: String,
        item_id: String,
    },
    #[route("/factories/:project_id/datasets/:dataset_id/versions")]
    DatasetVersions {
        project_id: String,
        dataset_id: String,
    },
    #[route("/factories/:project_id/datasets/:dataset_id")]
    Dataset {
        project_id: String,
        dataset_id: String,
    },
    #[route("/factories/:project_id/experiments")]
    Experiments { project_id: String },
    #[route("/factories/:project_id/experiments/compare")]
    CompareExperiments { project_id: String },
    #[route("/factories/:project_id/experiments/review-queue")]
    ExperimentReviewQueue { project_id: String },
    #[route("/factories/:project_id/experiments/:experiment_id/items/:item_id")]
    ExperimentItem {
        project_id: String,
        experiment_id: String,
        item_id: String,
    },
    #[route("/factories/:project_id/experiments/:experiment_id")]
    Experiment {
        project_id: String,
        experiment_id: String,
    },
    #[route("/factories/:project_id/fleet")]
    Fleet { project_id: String },
    #[route("/factories/:project_id/knowledge")]
    Knowledge { project_id: String },
    #[route("/knowledge?:instance&:page&:item&:view")]
    KnowledgeExplorer {
        instance: Option<String>,
        page: Option<String>,
        item: Option<String>,
        view: Option<String>,
    },
    #[route("/factories/:project_id/knowledge/explorer?:instance&:page&:item&:view")]
    FactoryKnowledgeExplorer {
        project_id: String,
        instance: Option<String>,
        page: Option<String>,
        item: Option<String>,
        view: Option<String>,
    },
    #[route("/factories/:project_id/insights?:sql&:name&:query")]
    Insights {
        project_id: String,
        sql: Option<String>,
        name: Option<String>,
        query: Option<String>,
    },
    #[route("/factories/:project_id/insights/new")]
    InsightsNew { project_id: String },
    #[route("/factories/:project_id/observe/metrics?:..query")]
    ObserveMetrics { project_id: String, query: String },
    #[route("/v2/factories/:project_id/insights?:..query")]
    V2Insights { project_id: String, query: String },
    #[route("/factories/:project_id/metrics")]
    Metrics { project_id: String },
    #[route("/factories/:project_id/new")]
    NewSession { project_id: String },
    #[route("/factories/:project_id/new-board")]
    CreateBoard { project_id: String },
    #[route("/factories/:project_id/new-factory")]
    NewFactory { project_id: String },
    #[route("/factories/:project_id/overview")]
    Overview { project_id: String },
    #[route("/factories/:project_id/review")]
    Review { project_id: String },
    #[route("/factories/:project_id/flow/runs?:..query")]
    ParityRuns { project_id: String, query: String },
    #[route("/factories/:project_id/flow/runs/:run_id?:..query")]
    ParityRun {
        project_id: String,
        run_id: String,
        query: String,
    },
    #[route("/factories/:project_id/flow/runs/:run_id/stages?:..query")]
    ParityRunStages {
        project_id: String,
        run_id: String,
        query: String,
    },
    #[route("/factories/:project_id/flow/runs/:run_id/stages/:stage_id?:..query")]
    ParityRunStage {
        project_id: String,
        run_id: String,
        stage_id: String,
        query: String,
    },
    #[route("/factories/:project_id/flow/runs/:run_id/children?:..query")]
    ParityRunChildren {
        project_id: String,
        run_id: String,
        query: String,
    },
    #[route("/factories/:project_id/flow/runs/:run_id/usage?:..query")]
    ParityRunUsage {
        project_id: String,
        run_id: String,
        query: String,
    },
    #[route("/factories/:project_id/flow/preview/runs?:..query")]
    ParityPreviewRuns { project_id: String, query: String },
    #[route("/factories/:project_id/flow/preview/runs/:run_id/:tab?:..query")]
    ParityPreviewRun {
        project_id: String,
        run_id: String,
        tab: String,
        query: String,
    },
    #[route("/factories/:project_id/flow/preview/runs/:run_id/steps/:step_id?:..query")]
    ParityPreviewStep {
        project_id: String,
        run_id: String,
        step_id: String,
        query: String,
    },
    #[route("/factories/:project_id/flow/preview/runs/:run_id/pair?:..query")]
    ParityRunPair {
        project_id: String,
        run_id: String,
        query: String,
    },
    #[route("/factories/:project_id/runs/:run_id/files?:scope&:commit")]
    RunFiles {
        project_id: String,
        run_id: String,
        scope: Option<String>,
        commit: Option<String>,
    },
    #[route("/factories/:project_id/runs/:run_id/artifacts")]
    RunArtifacts { project_id: String, run_id: String },
    #[route("/factories/:project_id/runs/:run_id/logs")]
    RunLogs { project_id: String, run_id: String },
    #[route("/factories/:project_id/runs/:run_id/events?:view")]
    RunEvents {
        project_id: String,
        run_id: String,
        view: Option<String>,
    },
    #[route("/factories/:project_id/runs/:run_id/settings?:view")]
    RunSettings {
        project_id: String,
        run_id: String,
        view: Option<String>,
    },
    #[route("/factories/:project_id/rules?:group#:fragment")]
    RuleDecisions {
        project_id: String,
        group: Option<String>,
        fragment: String,
    },
    #[route("/factories/:project_id/schedules?:..query")]
    Schedules { project_id: String, query: String },
    #[route("/factories/:project_id/automations")]
    Automations { project_id: String },
    #[route("/factories/:project_id/automations/new")]
    AutomationNew { project_id: String },
    #[route("/factories/:project_id/automations/:id/edit")]
    AutomationEdit { project_id: String, id: String },
    #[route("/factories/:project_id/automations/:id")]
    AutomationDetail { project_id: String, id: String },
    #[route("/factories/:project_id/schedules/:schedule_id")]
    ScheduleDetail {
        project_id: String,
        schedule_id: String,
    },
    #[route("/factories/:project_id/workflows/:workflow_id/schedules?:..query")]
    WorkflowSchedules {
        project_id: String,
        workflow_id: String,
        query: String,
    },
    #[route("/factories/:project_id/scorers?:q&:source&:sort&:dir")]
    ScorersList {
        project_id: String,
        q: Option<String>,
        source: Option<String>,
        sort: Option<String>,
        dir: Option<String>,
    },
    #[route("/factories/:project_id/scorers/new")]
    ScorerCreate { project_id: String },
    #[route("/factories/:project_id/scorers/:scorer_id/edit?:versionId")]
    ScorerEdit {
        project_id: String,
        scorer_id: String,
        versionId: Option<String>,
    },
    #[route("/factories/:project_id/scorers/:scorer_id?:scoreId&:entity&:sort&:dir")]
    ScorerDetail {
        project_id: String,
        scorer_id: String,
        scoreId: Option<String>,
        entity: Option<String>,
        sort: Option<String>,
        dir: Option<String>,
    },
    #[route("/factories/:project_id/profile")]
    Profile { project_id: String },
    #[route("/factories/:project_id/profile/sessions")]
    ProfileSessions { project_id: String },
    #[route("/factories/:project_id/settings")]
    SettingsIndex { project_id: String },
    #[route("/factories/:project_id/settings/board?:new&:board")]
    SettingsBoard {
        project_id: String,
        new: Option<String>,
        board: Option<String>,
    },
    #[route("/factories/:project_id/settings/environment")]
    SettingsEnvironment { project_id: String },
    #[route("/factories/:project_id/settings/factory-memory")]
    SettingsFactoryMemory { project_id: String },
    #[route("/factories/:project_id/settings/personal-models")]
    SettingsPersonalModels { project_id: String },
    #[route("/factories/:project_id/settings/platform")]
    PlatformSettings { project_id: String },
    #[route("/factories/:project_id/settings/platform/:section")]
    PlatformSettingsSection { project_id: String, section: String },
    #[route("/factories/:project_id/v2/settings")]
    V2Settings { project_id: String },
    #[route("/factories/:project_id/studio/settings")]
    StudioSettings { project_id: String },
    #[route("/factories/:project_id/studio/resources")]
    StudioResources { project_id: String },
    #[route("/factories/:project_id/settings/skills/:name")]
    SettingsSkill { project_id: String, name: String },
    #[route("/factories/:project_id/settings/environments/new?:provider")]
    SettingsEnvironmentsNew {
        project_id: String,
        provider: Option<String>,
    },
    #[route("/factories/:project_id/settings/environments/:environment_id/edit")]
    SettingsEnvironmentsEdit {
        project_id: String,
        environment_id: String,
    },
    #[route("/factories/:project_id/settings/mcps/new?:..query")]
    SettingsMcpsNew {
        project_id: String,
        query: McpNewQuery,
    },
    #[route("/factories/:project_id/settings/mcps/:mcp_id/edit")]
    SettingsMcpsEdit { project_id: String, mcp_id: String },
    #[route("/factories/:project_id/settings/variables/new")]
    SettingsVariablesNew { project_id: String },
    #[route("/factories/:project_id/settings/variables/:name/edit")]
    SettingsVariablesEdit { project_id: String, name: String },
    #[route("/factories/:project_id/settings/secrets/new?:name")]
    SettingsSecretsNew {
        project_id: String,
        name: Option<String>,
    },
    #[route("/factories/:project_id/settings/:section")]
    Settings { project_id: String, section: String },
    #[route("/factories/:project_id/user/new/:draft_session_id")]
    UserNewSession {
        project_id: String,
        draft_session_id: String,
    },
    #[route("/factories/:project_id/user/threads/:thread_id")]
    UserSession {
        project_id: String,
        thread_id: String,
    },
    #[route("/factories/:project_id/work?:item")]
    Work {
        project_id: String,
        item: Option<String>,
    },
    #[route("/factories/:project_id/work/config")]
    WorkConfig { project_id: String },
    #[route("/factories/:project_id/work/config/:phase_key")]
    WorkConfigPhase {
        project_id: String,
        phase_key: String,
    },
    #[route("/factories/:project_id/work/intake?:test&:rule#:fragment")]
    WorkIntake {
        project_id: String,
        test: Option<String>,
        rule: Option<String>,
        fragment: String,
    },
    #[route("/factories/:project_id/work/moves?:into")]
    WorkMoves {
        project_id: String,
        into: Option<String>,
    },
    #[route("/factories/:project_id/work/new-skill")]
    WorkNewSkill { project_id: String },
    #[route("/factories/:project_id/work/rules?:into")]
    WorkRules {
        project_id: String,
        into: Option<String>,
    },
    #[route("/factories/:project_id/work/skills")]
    WorkSkills { project_id: String },
    #[route("/factories/:project_id/work/skills/:name")]
    WorkSkill { project_id: String, name: String },
    #[route("/factories/:project_id/workspaces/:workspace_id/new/:draft_session_id")]
    WorkspaceNewSession {
        project_id: String,
        workspace_id: String,
        draft_session_id: String,
    },
    #[route("/factories/:project_id/workspaces/:workspace_id/threads/:thread_id?:sessionId")]
    WorkspaceSession {
        project_id: String,
        workspace_id: String,
        thread_id: String,
        sessionId: Option<String>,
    },
    #[route("/agent-builder")]
    S19BuilderRoot {},
    #[route("/agent-builder/agents")]
    S19Agents {},
    #[route("/agent-builder/agents/create")]
    S19CreateAgent {},
    #[route("/agent-builder/agents/:id/edit")]
    S19EditAgent { id: String },
    #[route("/agent-builder/agents/:id/view")]
    S19ViewAgent { id: String },
    #[route("/agent-builder/skills")]
    S19Skills {},
    #[route("/agent-builder/skills/create")]
    S19CreateSkill {},
    #[route("/agent-builder/skills/:id/edit")]
    S19EditSkill { id: String },
    #[route("/agent-builder/skills/:id/view")]
    S19ViewSkill { id: String },
    #[route("/agent-builder/favorite")]
    S19Favorites {},
    #[route("/agent-builder/library")]
    S19Library {},
    #[route("/agent-builder/infrastructure")]
    S19Infrastructure {},
    #[route("/templates")]
    S19Templates {},
    #[route("/templates/:templateSlug")]
    S19Template {
        #[allow(non_snake_case)]
        templateSlug: String,
    },
    #[layout(!AppShell)]
    #[route("/install")]
    Install {},
    #[layout(!AppShell)]
    #[route("/install/welcome")]
    InstallWelcome {},
    #[layout(!AppShell)]
    #[route("/install/server")]
    InstallServer {},
    #[layout(!AppShell)]
    #[route("/install/object-store")]
    InstallObjectStore {},
    #[layout(!AppShell)]
    #[route("/install/sandbox")]
    InstallSandbox {},
    #[layout(!AppShell)]
    #[route("/install/llm")]
    InstallLlm {},
    #[layout(!AppShell)]
    #[route("/install/github/done")]
    InstallGithubDone {},
    #[layout(!AppShell)]
    #[route("/install/github")]
    InstallGithub {},
    #[layout(!AppShell)]
    #[route("/install/review")]
    InstallReview {},
    #[layout(!AppShell)]
    #[route("/install/finishing")]
    InstallFinishing {},
    #[route("/onboarding")]
    Onboarding {},
    #[route("/settings/connections")]
    FirstFactoryConnections {},
    #[route("/settings/:section")]
    GlobalSettings { section: String },
    #[route("/signin?:returnTo")]
    Signin {
        #[allow(non_snake_case)]
        returnTo: Option<String>,
    },
    #[route("/signup?:returnTo", crate::playground::signup::Signup)]
    Signup { returnTo: Option<String> },
    #[route("/agents?:project", crate::playground::agents::PlaygroundAgents)]
    PlaygroundAgents { project: Option<String> },
    #[route("/agents/:agent_id?:project", crate::playground::agents::AgentIndex)]
    AgentIndex { agent_id: String, project: Option<String> },
    #[route("/agents/:agent_id/:tab?:project", crate::playground::agents::AgentPage)]
    AgentPage { agent_id: String, tab: AgentTab, project: Option<String> },
    #[route("/agents/:agent_id/:tab/:thread_id?:project", crate::playground::agents::AgentConversation)]
    AgentConversation { agent_id: String, tab: ConversationTab, thread_id: String, project: Option<String> },
    #[route("/shared?:project", crate::playground::shared::SharedResources)]
    SharedResources { project: Option<String> },
    #[route("/shared/instruction-blocks?:project", crate::playground::shared::SharedInstructions)]
    SharedInstructions { project: Option<String> },
    #[route("/shared/memory?:project", crate::playground::shared::SharedMemory)]
    SharedMemory { project: Option<String> },
    #[route("/logs?:project", crate::playground::telemetry::Logs)]
    Logs { project: Option<String> },
    #[route("/spans?:project", crate::playground::telemetry::Spans)]
    Spans { project: Option<String> },
    #[route("/workflows/:id/graph?:project", crate::playground::workflows::WorkflowGraph)]
    WorkflowGraph { id: WorkflowSegment, project: Option<String> },
    #[route("/workflows/:id/graph/:run_id?:project", crate::playground::workflows::WorkflowGraphRun)]
    WorkflowGraphRun { id: WorkflowSegment, run_id: WorkflowSegment, project: Option<String> },
    #[route("/workflows/:id/traces?:project&:run_id", crate::playground::workflows::WorkflowTraces)]
    WorkflowTraces { id: WorkflowSegment, project: Option<String>, run_id: Option<WorkflowSegment> },
    #[route("/workspaces/:workspace_id/skills/:skill_name?:project&:path", crate::playground::workspace_skill::WorkspaceSkill)]
    WorkspaceSkill { workspace_id: String, skill_name: String, project: Option<String>, path: Option<String> },
    #[route("/stored-agents")]
    StoredAgents {},
    #[route("/threads/:thread_id?:sessionId")]
    ChannelThread {
        thread_id: String,
        sessionId: Option<String>,
    },
    #[route("/workflows?:source&:workflow_id", crate::pages::Workflows)]
    Workflows {
        source: Option<String>,
        workflow_id: Option<WorkflowSegment>,
    },
    #[route(
        "/factories/:project_id/workflows?:source&:workflow_id",
        FactoryWorkflowsScreen
    )]
    FactoryWorkflows {
        project_id: String,
        source: Option<String>,
        workflow_id: Option<WorkflowSegment>,
    },
    #[route("/workflows/flow/:name")]
    RunApiWorkflowDefinition { name: WorkflowSegment },
    #[route(
        "/factories/:project_id/workflows/flow/:name",
        FactoryRunApiDefinitionScreen
    )]
    FactoryRunApiWorkflowDefinition {
        project_id: String,
        name: WorkflowSegment,
    },
    #[route("/workflows/agent/:id?:tab&:run_id")]
    AgentApiWorkflowDefinition {
        id: WorkflowSegment,
        tab: Option<String>,
        run_id: Option<WorkflowSegment>,
    },
    #[route(
        "/factories/:project_id/workflows/agent/:id?:tab&:run_id",
        FactoryAgentApiDefinitionScreen
    )]
    FactoryAgentApiWorkflowDefinition {
        project_id: String,
        id: WorkflowSegment,
        tab: Option<String>,
        run_id: Option<WorkflowSegment>,
    },
    #[route("/observability/traces?:..filters")]
    ObservabilityTraces {
        filters: crate::screens::workflows::ObservabilityFilters,
    },
    #[route(
        "/factories/:project_id/observability/traces?:..filters",
        FactoryObservabilityScreen
    )]
    FactoryObservabilityTraces {
        project_id: String,
        filters: crate::screens::workflows::ObservabilityFilters,
    },
    #[route("/observability/traces/:trace_id?:..filters")]
    ObservabilityTrace {
        trace_id: WorkflowSegment,
        filters: crate::screens::workflows::ObservabilityFilters,
    },
    #[route(
        "/factories/:project_id/observability/traces/:trace_id?:..filters",
        FactoryTraceScreen
    )]
    FactoryObservabilityTrace {
        project_id: String,
        trace_id: WorkflowSegment,
        filters: crate::screens::workflows::ObservabilityFilters,
    },
    #[route("/workflows/:workflow_id", crate::pages::WorkflowDefinition)]
    WorkflowDefinition { workflow_id: WorkflowSegment },
    #[route(
        "/factories/:project_id/workflows/:workflow_id",
        FactoryDefinitionScreen
    )]
    FactoryWorkflowDefinition {
        project_id: String,
        workflow_id: WorkflowSegment,
    },
    #[route("/workflows/:workflow_id/runs?:page", crate::pages::WorkflowRuns)]
    WorkflowRuns {
        workflow_id: WorkflowSegment,
        page: Option<u32>,
    },
    #[route(
        "/factories/:project_id/workflows/:workflow_id/runs?:page",
        FactoryRunsScreen
    )]
    FactoryWorkflowRuns {
        project_id: String,
        workflow_id: WorkflowSegment,
        page: Option<u32>,
    },
    #[route("/workflows/:workflow_id/runs/:run_id", crate::pages::WorkflowRun)]
    WorkflowRun {
        workflow_id: WorkflowSegment,
        run_id: WorkflowSegment,
    },
    #[route(
        "/factories/:project_id/workflows/:workflow_id/runs/:run_id",
        FactoryRunScreen
    )]
    FactoryWorkflowRun {
        project_id: String,
        workflow_id: WorkflowSegment,
        run_id: WorkflowSegment,
    },
    #[route("/cms/agents/create/:..section?:project")]
    CreateAgent {
        section: Vec<String>,
        project: Option<String>,
    },
    #[route("/cms/agents/:agent_id/edit/:..section?:project&:versionId")]
    EditAgent {
        agent_id: String,
        section: Vec<String>,
        project: Option<String>,
        versionId: Option<String>,
    },
    #[route("/workflows/:workflow_id/runs/:run_id/sandbox?:mode")]
    RunSandbox {
        workflow_id: WorkflowSegment,
        run_id: WorkflowSegment,
        mode: Option<String>,
    },
    #[route(
        "/factories/:project_id/workflows/:workflow_id/runs/:run_id/sandbox?:mode",
        FactorySandboxScreen
    )]
    FactoryRunSandbox {
        project_id: String,
        workflow_id: WorkflowSegment,
        run_id: WorkflowSegment,
        mode: Option<String>,
    },
    #[route("/workflows/:workflow_id/runs/:run_id/terminal?:project")]
    RunTerminal {
        workflow_id: WorkflowSegment,
        run_id: WorkflowSegment,
        project: Option<String>,
    },
    #[route(
        "/factories/:project_id/workflows/:workflow_id/runs/:run_id/terminal",
        FactoryTerminalScreen
    )]
    FactoryRunTerminal {
        project_id: String,
        workflow_id: WorkflowSegment,
        run_id: WorkflowSegment,
    },
    #[route("/workflows/:workflow_id/runs/:run_id/terminal/full?:project")]
    RunTerminalFull {
        workflow_id: WorkflowSegment,
        run_id: WorkflowSegment,
        project: Option<String>,
    },
    #[route(
        "/factories/:project_id/workflows/:workflow_id/runs/:run_id/terminal/full",
        FactoryTerminalFullScreen
    )]
    FactoryRunTerminalFull {
        project_id: String,
        workflow_id: WorkflowSegment,
        run_id: WorkflowSegment,
    },
    #[route("/factories/:project_id/workspaces?:file")]
    RunWorkspaces {
        project_id: String,
        file: Option<String>,
    },
    #[route("/factories/:project_id/workspaces/:workspace_id?:file")]
    RunWorkspace {
        project_id: String,
        workspace_id: String,
        file: Option<String>,
    },
    #[route("/:..segments")]
    NotFound { segments: Vec<String> },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct McpNewQuery {
    pub(crate) transport: Option<String>,
}

impl From<&str> for McpNewQuery {
    fn from(query: &str) -> Self {
        let transport = query.split('&').find_map(|part| {
            let (key, value) = part.split_once('=')?;
            (key == "type").then(|| value.to_owned())
        });
        Self { transport }
    }
}

impl std::fmt::Display for McpNewQuery {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(transport) = &self.transport {
            write!(formatter, "type={transport}")?;
        }
        Ok(())
    }
}

pub(crate) fn board_route(project_id: &str, board_id: &str, item: Option<String>) -> Route {
    if board_id == "work" {
        Route::Work {
            project_id: project_id.into(),
            item,
        }
    } else {
        Route::CustomBoard {
            project_id: project_id.into(),
            board_id: board_id.into(),
            item,
        }
    }
}

pub(crate) fn config_route(project_id: String, board_id: &str, into: Option<String>) -> Route {
    match (board_id == "work", into) {
        (true, None) => Route::WorkConfig { project_id },
        (true, Some(phase_key)) => Route::WorkConfigPhase {
            project_id,
            phase_key,
        },
        (false, None) => Route::BoardConfig {
            project_id,
            board_id: board_id.into(),
        },
        (false, Some(phase_key)) => Route::BoardConfigPhase {
            project_id,
            board_id: board_id.into(),
            phase_key,
        },
    }
}

pub(crate) fn skills_route(project_id: String, name: Option<String>) -> Route {
    match name {
        Some(name) => Route::SettingsSkill { project_id, name },
        None => Route::Settings {
            project_id,
            section: "skills".into(),
        },
    }
}

pub(crate) fn intake_route(project_id: &str, board_id: &str) -> Route {
    intake_focus(project_id, board_id, None, None, String::new())
}

pub(crate) fn intake_focus(
    project_id: &str,
    board_id: &str,
    test: Option<String>,
    rule: Option<String>,
    fragment: String,
) -> Route {
    if board_id == "work" {
        Route::WorkIntake {
            project_id: project_id.to_owned(),
            test,
            rule,
            fragment,
        }
    } else {
        Route::CustomIntake {
            project_id: project_id.to_owned(),
            board_id: board_id.to_owned(),
            test,
            rule,
            fragment,
        }
    }
}

pub(crate) fn return_to_route(raw: Option<&str>) -> Option<Route> {
    let raw = raw?;
    let raw = raw
        .strip_prefix("/dioxus")
        .filter(|rest| rest.starts_with('/'))
        .unwrap_or(raw);
    if raw.starts_with('/') && !raw.starts_with("//") && !raw.starts_with("/\\") {
        Route::from_str(raw)
            .ok()
            .filter(|route| !matches!(route, Route::NotFound { .. }))
    } else {
        None
    }
}
#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use super::{Route, config_route, raw_query, return_to_route, switch_path, with_project};
    use crate::screens;

    #[test]
    fn review_trace_links_reach_the_project_observability_page() {
        let href = crate::screens::evaluations::views_review::trace_href("project one", "trace/a&b");
        assert!(matches!(
            Route::from_str(&href),
            Ok(Route::FactoryObservabilityTrace { project_id, trace_id, .. })
                if project_id == "project one" && trace_id.as_str() == "trace/a&b"
        ));
    }

    fn route(path: &str) -> Route {
        Route::from_str(path).unwrap_or_else(|error| panic!("{path} should parse: {error}"))
    }

    #[test]
    fn project_links_merge_the_query_and_keep_the_fragment() {
        assert_eq!(
            with_project("/agent-builder/agents", "alpha"),
            "/agent-builder/agents?project=alpha"
        );
        assert_eq!(
            with_project("/agent-builder/agents?tab=all", "alpha"),
            "/agent-builder/agents?tab=all&project=alpha"
        );
        assert_eq!(
            with_project("/agent-builder/agents?tab=all#details", "alpha"),
            "/agent-builder/agents?tab=all&project=alpha#details"
        );
        assert_eq!(
            with_project("/agent-builder/agents?project=old&tab=all", "a/b"),
            "/agent-builder/agents?tab=all&project=a%2Fb"
        );
        assert_eq!(
            route(&with_project("/agent-builder/agents", "alpha")),
            Route::S19Agents {}
        );
    }

    #[test]
    fn factory_switching_only_preserves_project_scoped_pages() {
        assert_eq!(
            switch_path(
                &Route::S19Agents {},
                "/agent-builder/agents?project=alpha&tab=all",
                "beta"
            ),
            "/agent-builder/agents?tab=all&project=beta"
        );
        assert_eq!(
            switch_path(
                &Route::S19Library {},
                "/agent-builder/library?project=alpha",
                "beta"
            ),
            "/agent-builder/library?project=beta"
        );
        assert_eq!(
            switch_path(
                &Route::FactoryHome {
                    project_id: "alpha".into()
                },
                "/factories/alpha",
                "beta"
            ),
            "/factories/beta"
        );
        assert_eq!(
            switch_path(
                &Route::StoredAgents {},
                "/stored-agents?project=alpha",
                "beta"
            ),
            "/factories/beta"
        );
    }

    #[test]
    fn shipped_client_addresses_reach_their_pages_not_the_not_found_page() {
        assert!(matches!(
            route("/knowledge"),
            Route::KnowledgeExplorer { .. }
        ));
        assert!(matches!(
            route("/knowledge?instance=main&page=p1&item=i1&view=page"),
            Route::KnowledgeExplorer {
                instance: Some(instance),
                page: Some(page),
                item: Some(item),
                view: Some(view),
            } if instance == "main" && page == "p1" && item == "i1" && view == "page"
        ));
        assert!(matches!(
            route("/factories/f1/cards/abc"),
            Route::Card { work_item_id, .. } if work_item_id == "abc"
        ));
        assert!(matches!(
            route("/factories/f1/cards/abc/new/def"),
            Route::CardNewSession { work_item_id, draft_session_id, .. } if work_item_id == "abc" && draft_session_id == "def"
        ));
        assert!(matches!(
            route("/factories/f1/settings"),
            Route::SettingsIndex { .. }
        ));
        assert!(matches!(
            route("/factories/f1/settings/board?new=1"),
            Route::SettingsBoard { new: Some(_), .. }
        ));
        assert!(matches!(
            route("/factories/f1/settings/board?board=ops"),
            Route::SettingsBoard { board: Some(board), .. } if board == "ops"
        ));
        for (section, kind) in [
            ("server", screens::administration::ScreenKind::Server),
            ("models", screens::administration::ScreenKind::Models),
            ("integrations", screens::administration::ScreenKind::Integrations),
            ("sandboxes", screens::administration::ScreenKind::Sandboxes),
            ("security", screens::administration::ScreenKind::Security),
            ("storage", screens::administration::ScreenKind::Storage),
            ("monitoring", screens::administration::ScreenKind::Monitoring),
            ("live-events", screens::administration::ScreenKind::LiveEvents),
        ] {
            let path = format!("/factories/f1/settings/platform/{section}");
            assert_eq!(
                route(&path),
                Route::PlatformSettingsSection {
                    project_id: "f1".into(),
                    section: section.into(),
                }
            );
            assert_eq!(crate::pages::platform_screen(section), Some(kind));
        }
        for section in ["environments", "mcps", "variables", "secrets"] {
            assert!(crate::pages::platform_screen(section).is_none());
            assert!(crate::screens::administration::platform::is_project_settings(section));
            assert_eq!(
                route(&format!("/factories/f1/settings/{section}")),
                Route::Settings {
                    project_id: "f1".into(),
                    section: section.into(),
                }
            );
        }
        assert_eq!(
            route("/factories/f1/settings/platform"),
            Route::PlatformSettings {
                project_id: "f1".into()
            }
        );
        assert_eq!(
            route("/factories/f1/v2/settings"),
            Route::V2Settings {
                project_id: "f1".into()
            }
        );
        assert_eq!(
            route("/factories/f1/studio/settings"),
            Route::StudioSettings {
                project_id: "f1".into()
            }
        );
        assert_eq!(
            route("/factories/f1/studio/resources"),
            Route::StudioResources {
                project_id: "f1".into()
            }
        );
        for page in ["models", "preferences"] {
            assert!(matches!(
                route(&format!("/factories/f1/settings/{page}")),
                Route::Settings { section, .. } if section == page
            ));
        }
        assert!(matches!(
            route("/settings/models"),
            Route::GlobalSettings { section } if section == "models"
        ));
        assert!(matches!(
            route("/settings/connections"),
            Route::FirstFactoryConnections {}
        ));
        assert!(matches!(
            route("/factories/f1/work/config"),
            Route::WorkConfig { .. }
        ));
        assert!(matches!(
            route("/factories/f1/work/config/build"),
            Route::WorkConfigPhase { phase_key, .. } if phase_key == "build"
        ));
        assert!(matches!(
            route("/factories/f1/boards/ops/config/review"),
            Route::BoardConfigPhase { board_id, phase_key, .. } if board_id == "ops" && phase_key == "review"
        ));
        assert!(matches!(
            route("/threads/abc"),
            Route::ChannelThread { thread_id, sessionId: None } if thread_id == "abc"
        ));
        assert!(matches!(
            route("/threads/abc?sessionId=session-1"),
            Route::ChannelThread { thread_id, sessionId } if thread_id == "abc" && sessionId.as_deref() == Some("session-1")
        ));
        assert!(matches!(
            route("/factories/f1/workspaces/ws/threads/thread?sessionId=session-1"),
            Route::WorkspaceSession { sessionId, .. } if sessionId.as_deref() == Some("session-1")
        ));
        assert_eq!(route("/stored-agents"), Route::StoredAgents {});
        assert_eq!(route("/agent-builder"), Route::S19BuilderRoot {});
        assert_eq!(route("/agent-builder/agents"), Route::S19Agents {});
        assert_eq!(
            route("/agent-builder/agents/create"),
            Route::S19CreateAgent {}
        );
        assert!(matches!(
            route("/agent-builder/agents/a%201/edit"),
            Route::S19EditAgent { id } if id == "a 1"
        ));
        assert!(matches!(
            route("/agent-builder/agents/a1/view"),
            Route::S19ViewAgent { id } if id == "a1"
        ));
        assert_eq!(route("/agent-builder/skills"), Route::S19Skills {});
        assert_eq!(
            route("/agent-builder/skills/create"),
            Route::S19CreateSkill {}
        );
        assert!(matches!(
            route("/agent-builder/skills/s1/edit"),
            Route::S19EditSkill { id } if id == "s1"
        ));
        assert!(matches!(
            route("/agent-builder/skills/s1/view"),
            Route::S19ViewSkill { id } if id == "s1"
        ));
        assert_eq!(route("/agent-builder/favorite"), Route::S19Favorites {});
        assert_eq!(route("/agent-builder/library"), Route::S19Library {});
        assert_eq!(
            route("/agent-builder/infrastructure"),
            Route::S19Infrastructure {}
        );
        assert_eq!(route("/templates"), Route::S19Templates {});
        assert!(matches!(
            route("/templates/weather-agent"),
            Route::S19Template { templateSlug } if templateSlug == "weather-agent"
        ));
        assert!(matches!(
            route("/factories/f1/scorers?q=tone&source=stored&sort=name&dir=asc"),
            Route::ScorersList { project_id, q, source, sort, dir }
                if project_id == "f1"
                    && q.as_deref() == Some("tone")
                    && source.as_deref() == Some("stored")
                    && sort.as_deref() == Some("name")
                    && dir.as_deref() == Some("asc")
        ));
        assert!(matches!(
            route("/factories/f1/scorers/new"),
            Route::ScorerCreate { project_id } if project_id == "f1"
        ));
        assert!(matches!(
            route("/factories/f1/scorers/quality/edit?versionId=v1"),
            Route::ScorerEdit { project_id, scorer_id, versionId }
                if project_id == "f1" && scorer_id == "quality" && versionId.as_deref() == Some("v1")
        ));
        assert!(matches!(
            route("/factories/f1/scorers/quality?scoreId=s1&entity=all&sort=score&dir=desc"),
            Route::ScorerDetail { project_id, scorer_id, scoreId, entity, sort, dir }
                if project_id == "f1"
                    && scorer_id == "quality"
                    && scoreId.as_deref() == Some("s1")
                    && entity.as_deref() == Some("all")
                    && sort.as_deref() == Some("score")
                    && dir.as_deref() == Some("desc")
        ));
        for page in ["activity", "metrics", "audit"] {
            assert!(
                !matches!(
                    route(&format!("/factories/f1/{page}")),
                    Route::NotFound { .. }
                ),
                "{page}"
            );
        }
        assert!(matches!(
            route("/factories/f1/fleet"),
            Route::Fleet { project_id } if project_id == "f1"
        ));
        assert!(matches!(
            route("/factories/f1/tools?tool=weather"),
            Route::Tools { project_id, tool: Some(tool) } if project_id == "f1" && tool == "weather"
        ));
        assert!(matches!(
            route("/factories/f1/processors/agents-md-injector"),
            Route::Processor { project_id, processor_id } if project_id == "f1" && processor_id == "agents-md-injector"
        ));
        assert!(matches!(
            route("/factories/f1/mcps/server?tool=weather&status=failed&surface=tool&client=editor&task=key&event=changed"),
            Route::McpServer { project_id, server_id, tool: Some(tool), task: Some(task), event: Some(event), status: Some(status), surface: Some(surface), client: Some(client) }
                if project_id == "f1" && server_id == "server" && tool == "weather" && task == "key" && event == "changed" && status == "failed" && surface == "tool" && client == "editor"
        ));
        assert!(matches!(
            route("/factories/f1/mcps"),
            Route::McpServers { .. }
        ));
        assert!(matches!(
            route("/factories/f1/processors"),
            Route::Processors { .. }
        ));
        assert!(matches!(
            route("/factories/f1/integrations"),
            Route::Integrations { .. }
        ));
        assert!(matches!(
            route("/factories/f1/boards/ops/moves?into=build"),
            Route::BoardMoves { board_id, into: Some(into), .. } if board_id == "ops" && into == "build"
        ));
        assert_eq!(
            config_route("f1".into(), "work", Some("build".into())),
            route("/factories/f1/work/config/build")
        );
        assert_eq!(
            config_route("f1".into(), "ops", None),
            route("/factories/f1/boards/ops/config")
        );
        assert!(matches!(route("/nowhere/at/all"), Route::NotFound { .. }));
    }

    #[test]
    fn s4_routes_are_registered_before_not_found() {
        for path in [
            "/factories/f1/flow/runs",
            "/factories/f1/flow/runs/run1",
            "/factories/f1/flow/runs/run1/stages",
            "/factories/f1/flow/runs/run1/stages/build%401",
            "/factories/f1/flow/runs/run1/children",
            "/factories/f1/flow/runs/run1/usage",
            "/factories/f1/flow/preview/runs",
            "/factories/f1/flow/preview/runs/run1/graph",
            "/factories/f1/flow/preview/runs/run1/steps/build%401",
            "/factories/f1/flow/preview/runs/run1/pair",
        ] {
            assert!(!matches!(route(path), Route::NotFound { .. }), "{path}");
        }
    }

    #[test]
    fn run_api_and_existing_run_pages_round_trip_to_different_urls() {
        let existing = Route::RunDetail {
            project_id: "f1".to_owned(),
            run_id: "run1".to_owned(),
            query: String::new(),
        };
        let run_api = Route::ParityRun {
            project_id: "f1".to_owned(),
            run_id: "run1".to_owned(),
            query: String::new(),
        };
        assert_eq!(existing.to_string(), "/factories/f1/runs/run1?");
        assert_eq!(run_api.to_string(), "/factories/f1/flow/runs/run1?");
        assert_eq!(route(&existing.to_string()), existing);
        assert_eq!(route(&run_api.to_string()), run_api);
    }

    #[test]
    fn all_six_evidence_routes_parse_with_their_queries() {
        assert!(matches!(
            route("/factories/f1/runs/r1/files?scope=all&commit=abc"),
            Route::RunFiles { project_id, run_id, scope: Some(scope), commit: Some(commit) }
                if project_id == "f1" && run_id == "r1" && scope == "all" && commit == "abc"
        ));
        assert!(matches!(
            route("/factories/f1/runs/r1/artifacts"),
            Route::RunArtifacts { project_id, run_id } if project_id == "f1" && run_id == "r1"
        ));
        assert!(matches!(
            route("/factories/f1/runs/r1/logs"),
            Route::RunLogs { project_id, run_id } if project_id == "f1" && run_id == "r1"
        ));
        assert!(matches!(
            route("/factories/f1/runs/r1/events?view=events"),
            Route::RunEvents { view: Some(view), .. } if view == "events"
        ));
        assert!(matches!(
            route("/factories/f1/runs/r1/settings?view=json"),
            Route::RunSettings { view: Some(view), .. } if view == "json"
        ));
    }

    #[test]
    fn all_s16_routes_and_drawers_parse_before_dynamic_experiment_routes() {
        assert!(matches!(
            route("/factories/f1/datasets?q=alpha&tag=prod"),
            Route::Datasets { project_id } if project_id == "f1"
        ));
        assert!(matches!(
            route("/factories/f1/datasets/d1"),
            Route::Dataset { dataset_id, .. } if dataset_id == "d1"
        ));
        assert!(matches!(
            route("/factories/f1/datasets/d1/edit"),
            Route::DatasetEdit { dataset_id, .. } if dataset_id == "d1"
        ));
        assert!(matches!(
            route("/factories/f1/datasets/d1/items/i1"),
            Route::DatasetItem { item_id, .. } if item_id == "i1"
        ));
        assert!(matches!(
            route("/factories/f1/datasets/d1/items/i1/versions?version=2&compare=1&view=diff"),
            Route::DatasetItemVersions { item_id, .. } if item_id == "i1"
        ));
        assert!(matches!(
            route("/factories/f1/datasets/d1/versions?ids=1,2"),
            Route::DatasetVersions { .. }
        ));
        assert!(matches!(
            route("/factories/f1/experiments?dataset=d1"),
            Route::Experiments { .. }
        ));
        assert!(matches!(
            route("/factories/f1/experiments/compare?dataset=d1&baseline=e1&contender=e2"),
            Route::CompareExperiments { .. }
        ));
        assert!(matches!(
            route("/factories/f1/experiments/review-queue?experiment=e1&review=r1"),
            Route::ExperimentReviewQueue { .. }
        ));
        assert!(matches!(
            route("/factories/f1/experiments/e1"),
            Route::Experiment { experiment_id, .. } if experiment_id == "e1"
        ));
        assert!(matches!(
            route("/factories/f1/experiments/e1/items/i1"),
            Route::ExperimentItem { experiment_id, item_id, .. } if experiment_id == "e1" && item_id == "i1"
        ));
        let raw = "search=a%2Fb+c&contender=one&contender=two%26three";
        let path = format!("/factories/f1/experiments/compare?{raw}");
        let query = raw_query(&path);
        let pairs = crate::screens::evaluations::query_pairs(query);
        assert_eq!(crate::screens::evaluations::first(&pairs, "search"), Some("a/b c"));
        assert_eq!(crate::screens::evaluations::first(&pairs, "contender"), Some("one"));
        assert_eq!(pairs["contender"][1], "two&three");
    }

    #[test]
    fn install_routes_parse() {
        assert_eq!(route("/install"), Route::Install {});
        assert_eq!(route("/install/welcome"), Route::InstallWelcome {});
        assert_eq!(route("/install/server"), Route::InstallServer {});
        assert_eq!(route("/install/object-store"), Route::InstallObjectStore {});
        assert_eq!(route("/install/sandbox"), Route::InstallSandbox {});
        assert_eq!(route("/install/llm"), Route::InstallLlm {});
        assert_eq!(route("/install/github"), Route::InstallGithub {});
        assert_eq!(route("/install/github/done"), Route::InstallGithubDone {});
        assert_eq!(route("/install/review"), Route::InstallReview {});
        assert_eq!(route("/install/finishing"), Route::InstallFinishing {});
    }

    #[test]
    fn s3_deep_links_keep_project_and_resource_scope() {
        assert_eq!(
            route("/factories/f1/home"),
            Route::FactoryHomePage {
                project_id: "f1".into()
            }
        );
        assert_eq!(
            route("/factories/f1/start/prototype"),
            Route::StartPrototype {
                project_id: "f1".into()
            }
        );
        assert_eq!(
            route("/factories/f1/start?workflow_id=wf1"),
            Route::Start {
                project_id: "f1".into(),
                workflow_id: Some("wf1".into())
            }
        );
        assert_eq!(
            route("/factories/f1/chats/new"),
            Route::ChatsNew {
                project_id: "f1".into()
            }
        );
        assert_eq!(
            route("/factories/f1/chats/chat1"),
            Route::ChatsDetail {
                project_id: "f1".into(),
                chat_id: "chat1".into()
            }
        );
        assert_eq!(
            route("/factories/f1/ask-scarlett?run_id=run1"),
            Route::AskRunApi {
                project_id: "f1".into(),
                run_id: Some("run1".into())
            }
        );
        assert_eq!(
            route("/factories/f1/runs/run1"),
            Route::RunDetail {
                project_id: "f1".into(),
                run_id: "run1".into(),
                query: String::new(),
            }
        );
        assert_eq!(
            route("/factories/f1/runs/run1/ask"),
            Route::RunAskRunApi {
                project_id: "f1".into(),
                run_id: "run1".into(),
                query: String::new(),
            }
        );
        assert_eq!(
            route("/factories/f1/runs/run1?tab=events&view=stage%2B1"),
            Route::RunDetail {
                project_id: "f1".into(),
                run_id: "run1".into(),
                query: "tab=events&view=stage+1".into(),
            }
        );
        assert_eq!(
            route("/factories/f1/runs/run1/ask?name=a%2541b"),
            Route::RunAskRunApi {
                project_id: "f1".into(),
                run_id: "run1".into(),
                query: "name=a%41b".into(),
            }
        );
        let spaced = Route::RunAskRunApi {
            project_id: "project one".into(),
            run_id: "run 2".into(),
            query: "view=events&tag=a b".into(),
        };
        assert_eq!(route(&spaced.to_string()), spaced);
        let filtered = Route::RunDetail {
            project_id: "f1".into(),
            run_id: "run@1".into(),
            query: "tab=events&tag=a&b=c".into(),
        };
        assert_eq!(
            route(&filtered.to_string()),
            filtered,
            "decoded query separators must survive the router round trip"
        );
    }

    #[test]
    fn signin_and_workspace_new_session_routes_parse() {
        assert!(matches!(route("/signin"), Route::Signin { returnTo: None }));
        assert!(matches!(
            route("/signin?returnTo=/factories/f1"),
            Route::Signin { returnTo: Some(return_to) } if return_to == "/factories/f1"
        ));
        assert!(matches!(
            route("/factories/f1/workspaces/ws1/new/draft1"),
            Route::WorkspaceNewSession { project_id, workspace_id, draft_session_id }
                if project_id == "f1" && workspace_id == "ws1" && draft_session_id == "draft1"
        ));
    }

    #[test]
    fn workflow_source_routes_preserve_native_ids() -> Result<(), &'static str> {
        for path in ["/workflows/flow", "/workflows/agent"] {
            let parsed = route(path);
            assert!(matches!(parsed, Route::WorkflowDefinition { .. }));
            assert_eq!(parsed.to_string(), path);
        }
        for (path, canonical) in [
            ("/workflows/flow/build", "/workflows/flow/build"),
            ("/workflows/agent/build", "/workflows/agent/build?"),
        ] {
            let parsed = route(path);
            assert_eq!(parsed.to_string(), canonical);
            assert_eq!(route(canonical), parsed);
            assert!(!matches!(
                parsed,
                Route::WorkflowDefinition { .. } | Route::NotFound { .. }
            ));
        }
        let native = Route::WorkflowDefinition {
            workflow_id: "flow".parse()?,
        };
        assert_eq!(native.to_string(), "/workflows/flow");
        assert_eq!(route("/workflows/flow"), native);
        for path in [
            "/workflows",
            "/workflows?source=scarlett",
            "/workflows?source=run_api",
            "/workflows?source=run_api&workflow_id=build%252Frelease",
            "/workflows?source=agent_api",
        ] {
            let parsed = route(path);
            assert_eq!(route(&parsed.to_string()), parsed);
        }
        assert!(matches!(
            route("/workflows?source=run_api&workflow_id=build%252Frelease"),
            Route::Workflows {
                source: Some(source),
                workflow_id: Some(workflow_id),
            } if source == "run_api" && workflow_id.as_str() == "build/release"
        ));
        assert!(matches!(
            route("/workflows/flow/build"),
            Route::RunApiWorkflowDefinition { name } if name.as_str() == "build"
        ));
        assert!(matches!(
            route("/workflows/agent/build"),
            Route::AgentApiWorkflowDefinition { id, .. } if id.as_str() == "build"
        ));
        Ok(())
    }

    #[test]
    fn workflow_routes_round_trip_reserved_characters() -> Result<(), &'static str> {
        let id = crate::workflow_runs::WorkflowSegment::try_from("a/b&c=d%e f".to_owned())?;
        let encoded = "a%252Fb%2526c%253Dd%2525e%2520f";
        let definition = Route::WorkflowDefinition {
            workflow_id: id.clone(),
        };
        assert_eq!(definition.to_string(), format!("/workflows/{encoded}"));
        assert_eq!(route(&definition.to_string()), definition);
        let workflows = Route::Workflows {
            source: Some("run_api".into()),
            workflow_id: Some(id.clone()),
        };
        assert!(workflows.to_string().contains("workflow_id="));
        assert_eq!(route(&workflows.to_string()), workflows);
        let run = Route::AgentApiWorkflowDefinition {
            id: id.clone(),
            tab: Some("graph".into()),
            run_id: Some(id),
        };
        assert!(run.to_string().contains("run_id="));
        assert_eq!(route(&run.to_string()), run);
        Ok(())
    }

    #[test]
    fn factory_workflow_routes_keep_the_selected_project() -> Result<(), &'static str> {
        assert_eq!(
            route("/factories/f1/workflows"),
            Route::FactoryWorkflows {
                project_id: "f1".into(),
                source: None,
                workflow_id: None,
            }
        );
        assert_eq!(
            route("/factories/f1/workflows/team%2Fworkflow"),
            Route::FactoryWorkflowDefinition {
                project_id: "f1".into(),
                workflow_id: "team/workflow".parse()?,
            }
        );
        assert_eq!(
            route("/factories/f1/workflows/wf/runs?page=2"),
            Route::FactoryWorkflowRuns {
                project_id: "f1".into(),
                workflow_id: "wf".parse()?,
                page: Some(2),
            }
        );
        assert_eq!(
            route("/factories/f1/workflows/wf/runs/run1"),
            Route::FactoryWorkflowRun {
                project_id: "f1".into(),
                workflow_id: "wf".parse()?,
                run_id: "run1".parse()?,
            }
        );
        let scoped = Route::FactoryWorkflowRun {
            project_id: "f1".into(),
            workflow_id: "wf".parse()?,
            run_id: "run1".parse()?,
        };
        assert_eq!(route(&scoped.to_string()), scoped);
        Ok(())
    }

    #[test]
    fn observability_routes_round_trip_filters_and_project() -> Result<(), &'static str> {
        let filters = crate::screens::workflows::ObservabilityFilters {
            entity_id: Some("a/b&c=d%e f".into()),
            span_name: Some("step/one".into()),
            page: 2,
            ..Default::default()
        };
        let traces = Route::ObservabilityTraces {
            filters: filters.clone(),
        };
        assert_eq!(route(&traces.to_string()), traces);
        let scoped = traces.in_project("project one");
        assert_eq!(scoped.project_id(), Some("project one"));
        assert_eq!(route(&scoped.to_string()), scoped);
        let trace = Route::ObservabilityTrace {
            trace_id: crate::workflow_runs::WorkflowSegment::try_from("trace/a&b".to_owned())?,
            filters,
        };
        assert_eq!(route(&trace.to_string()), trace);
        Ok(())
    }

    #[test]
    fn full_terminal_route_parses_without_becoming_the_normal_terminal() {
        assert!(matches!(
            route("/workflows/wf/runs/run/terminal/full"),
            Route::RunTerminalFull { workflow_id, run_id, project: None }
                if workflow_id.as_str() == "wf" && run_id.as_str() == "run"
        ));
        assert!(matches!(
            route("/workflows/wf/runs/run/terminal"),
            Route::RunTerminal { project: None, .. }
        ));
        assert!(matches!(
            route("/workflows/wf/runs/run/terminal/full?project=project-one"),
            Route::RunTerminalFull { project: Some(project), .. } if project == "project-one"
        ));
    }

    #[test]
    fn return_to_route_only_accepts_safe_internal_paths() {
        assert!(matches!(
            return_to_route(Some("/factories/f1")),
            Some(Route::FactoryHome { .. })
        ));
        assert_eq!(return_to_route(Some("/")), Some(Route::Home {}));
        assert_eq!(return_to_route(None), None);
        assert_eq!(return_to_route(Some("")), None);
        assert_eq!(return_to_route(Some("https://evil.example")), None);
        assert_eq!(return_to_route(Some("//evil.example")), None);
        assert_eq!(return_to_route(Some("/\\evil.example")), None);
        assert_eq!(return_to_route(Some("/nowhere/at/all")), None);
        assert!(matches!(
            return_to_route(Some("/dioxus/factories/f1/flow/runs/r1")),
            Some(Route::ParityRun { project_id, run_id, .. })
                if project_id == "f1" && run_id == "r1"
        ));
        assert_eq!(return_to_route(Some("/dioxus")), None);
        assert_eq!(return_to_route(Some("/dioxus/nowhere/at/all")), None);
        assert_eq!(return_to_route(Some("/dioxus//evil.example")), None);
    }
}
