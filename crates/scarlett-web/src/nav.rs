use crate::api::{ApiError, Features};
use crate::features::{Availability, Feature, availability};
use crate::routes::Route;
use crate::ui::Icon;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Group {
    Work,
    Build,
    Run,
    Evaluate,
    Observe,
    Settings,
}

impl Group {
    pub(crate) const ALL: [Self; 6] = [
        Self::Work,
        Self::Build,
        Self::Run,
        Self::Evaluate,
        Self::Observe,
        Self::Settings,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Work => "Work",
            Self::Build => "Build",
            Self::Run => "Run",
            Self::Evaluate => "Evaluate",
            Self::Observe => "Observe",
            Self::Settings => "Settings",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Gate {
    Always,
    Feature(Feature),
    WorkBoard,
}

impl Gate {
    pub(crate) fn allows(
        self,
        work_board: bool,
        flags: &Option<Result<Features, ApiError>>,
    ) -> bool {
        match self {
            Self::Always => true,
            Self::Feature(feature) => {
                matches!(availability(flags, feature), Availability::Enabled)
            }
            Self::WorkBoard => work_board,
        }
    }
}

pub(crate) struct PaletteEntry {
    pub label: &'static str,
    pub to: fn(String) -> Route,
    pub project_query: bool,
}

pub(crate) struct NavEntry {
    pub label: &'static str,
    pub group: Group,
    pub sidebar: Option<Icon>,
    pub gate: Gate,
    pub to: fn(String) -> Route,
    pub selected: fn(&Route) -> bool,
    pub palette: Option<PaletteEntry>,
    pub project_query: bool,
}

pub(crate) fn path(to: fn(String) -> Route, project_query: bool, project_id: &str) -> String {
    let path = to(project_id.to_owned()).to_string();
    if project_query {
        crate::routes::with_project(&path, project_id)
    } else {
        path
    }
}

const fn entry(
    group: Group,
    label: &'static str,
    sidebar: Option<Icon>,
    to: fn(String) -> Route,
    selected: fn(&Route) -> bool,
) -> NavEntry {
    NavEntry {
        label,
        group,
        sidebar,
        gate: Gate::Always,
        to,
        selected,
        palette: None,
        project_query: false,
    }
}

const fn palette(mut entry: NavEntry, label: &'static str, to: fn(String) -> Route) -> NavEntry {
    entry.palette = Some(PaletteEntry {
        label,
        to,
        project_query: entry.project_query,
    });
    entry
}

const fn project_scoped(mut entry: NavEntry) -> NavEntry {
    entry.project_query = true;
    entry
}

const fn gated(mut entry: NavEntry, gate: Gate) -> NavEntry {
    entry.gate = gate;
    entry
}

pub(crate) static NAV: &[NavEntry] = &[
    entry(
        Group::Work,
        "Home",
        Some(Icon::Factory),
        |project_id| Route::FactoryHomePage { project_id },
        |route| {
            matches!(
                route,
                Route::FactoryHome { .. } | Route::FactoryHomePage { .. }
            )
        },
    ),
    entry(
        Group::Work,
        "Start",
        Some(Icon::Build),
        |project_id| Route::Start {
            project_id,
            workflow_id: None,
        },
        |route| matches!(route, Route::Start { .. }),
    ),
    entry(
        Group::Work,
        "Start prototype",
        Some(Icon::Build),
        |project_id| Route::StartPrototype { project_id },
        |route| matches!(route, Route::StartPrototype { .. }),
    ),
    entry(
        Group::Work,
        "Chats",
        Some(Icon::Sessions),
        |project_id| Route::Chats { project_id },
        |route| matches!(route, Route::Chats { .. } | Route::ChatsNew { .. } | Route::ChatsDetail { .. }),
    ),
    entry(
        Group::Work,
        "Ask Scarlett",
        Some(Icon::Agent),
        |project_id| Route::AskRunApi {
            project_id,
            run_id: None,
        },
        |route| matches!(route, Route::AskRunApi { .. } | Route::RunAskRunApi { .. }),
    ),
    palette(
        gated(
            entry(
                Group::Work,
                "Work",
                Some(Icon::Work),
                |project_id| Route::Work {
                    project_id,
                    item: None,
                },
                |route| match route {
                    Route::Work { .. } => true,
                    Route::CustomBoard { board_id, .. } => board_id == "work",
                    _ => false,
                },
            ),
            Gate::WorkBoard,
        ),
        "Go to Work",
        |project_id| Route::Work {
            project_id,
            item: None,
        },
    ),
    palette(
        entry(
            Group::Work,
            "Needs Attention",
            Some(Icon::Attention),
            |project_id| Route::Attention { project_id },
            |route| matches!(route, Route::Attention { .. }),
        ),
        "Go to Attention",
        |project_id| Route::Attention { project_id },
    ),
    entry(
        Group::Work,
        "Rule decisions",
        Some(Icon::Review),
        |project_id| Route::RuleDecisions { project_id, group: None, fragment: String::new() },
        |route| matches!(route, Route::RuleDecisions { .. }),
    ),
    entry(
        Group::Build,
        "Workflows",
        Some(Icon::Workflow),
        |project_id| Route::FactoryWorkflows {
            project_id,
            source: None,
            workflow_id: None,
        },
        |route| {
            matches!(
                route,
                Route::Workflows { .. }
                    | Route::WorkflowDefinition { .. }
                    | Route::WorkflowRuns { .. }
                    | Route::WorkflowRun { .. }
                    | Route::RunApiWorkflowDefinition { .. }
                    | Route::AgentApiWorkflowDefinition { .. }
                    | Route::WorkflowGraph { .. }
                    | Route::WorkflowGraphRun { .. }
                    | Route::WorkflowTraces { .. }
                    | Route::RunSandbox { .. }
                    | Route::RunTerminal { .. }
                    | Route::RunTerminalFull { .. }
                    | Route::FactoryWorkflows { .. }
                    | Route::FactoryWorkflowDefinition { .. }
                    | Route::FactoryWorkflowRuns { .. }
                    | Route::FactoryWorkflowRun { .. }
                    | Route::FactoryRunApiWorkflowDefinition { .. }
                    | Route::FactoryAgentApiWorkflowDefinition { .. }
                    | Route::FactoryRunSandbox { .. }
                    | Route::FactoryRunTerminal { .. }
                    | Route::FactoryRunTerminalFull { .. }
            )
        },
    ),
    entry(
        Group::Run,
        "Runs",
        Some(Icon::List),
        |project_id| Route::ParityRuns {
            project_id,
            query: "status=all".to_owned(),
        },
        |route| {
            matches!(
                route,
                Route::ParityRuns { .. }
                    | Route::ParityRun { .. }
                    | Route::ParityRunStages { .. }
                    | Route::ParityRunStage { .. }
                    | Route::ParityRunChildren { .. }
                    | Route::ParityRunUsage { .. }
                    | Route::RunDetail { .. }
                    | Route::RunReport { .. }
                    | Route::RunSource { .. }
                    | Route::RunFiles { .. }
                    | Route::RunArtifacts { .. }
                    | Route::RunLogs { .. }
                    | Route::RunEvents { .. }
                    | Route::RunSettings { .. }
            )
        },
    ),
    entry(
        Group::Run,
        "Preview runs",
        Some(Icon::List),
        |project_id| Route::ParityPreviewRuns { project_id, query: String::new() },
        |route| matches!(route, Route::ParityPreviewRuns { .. }
            | Route::ParityPreviewRun { .. } | Route::ParityPreviewStep { .. }
            | Route::ParityRunPair { .. }),
    ),
    entry(
        Group::Run,
        "Run workspaces",
        Some(Icon::Work),
        |project_id| Route::RunWorkspaces { project_id, file: None },
        |route| matches!(route, Route::RunWorkspaces { .. } | Route::RunWorkspace { .. }
            | Route::WorkspaceSkill { .. }),
    ),
    entry(
        Group::Build,
        "Agents",
        Some(Icon::Agent),
        |project_id| Route::PlaygroundAgents { project: Some(project_id) },
        |route| matches!(route, Route::PlaygroundAgents { .. } | Route::AgentIndex { .. }
            | Route::AgentPage { .. } | Route::AgentConversation { .. }
            | Route::CreateAgent { .. } | Route::EditAgent { .. }),
    ),
    entry(
        Group::Build,
        "Prompts",
        Some(Icon::Item),
        |project_id| Route::Prompts { project_id, sort: None, dir: None },
        |route| matches!(route, Route::Prompts { .. } | Route::CreatePrompt { .. }
            | Route::EditPrompt { .. }),
    ),
    entry(
        Group::Build,
        "Shared resources",
        Some(Icon::Data),
        |project_id| Route::SharedResources { project: Some(project_id) },
        |route| matches!(route, Route::SharedResources { .. } | Route::SharedInstructions { .. }
            | Route::SharedMemory { .. }),
    ),
    palette(
        entry(
            Group::Build,
            "Tools",
            Some(Icon::Build),
            |project_id| Route::Tools {
                project_id,
                tool: None,
            },
            |route| matches!(route, Route::Tools { .. }),
        ),
        "Go to Tools",
        |project_id| Route::Tools {
            project_id,
            tool: None,
        },
    ),
    palette(
        entry(
            Group::Build,
            "Processors",
            Some(Icon::Workflow),
            |project_id| Route::Processors { project_id },
            |route| matches!(route, Route::Processors { .. } | Route::Processor { .. }),
        ),
        "Go to Processors",
        |project_id| Route::Processors { project_id },
    ),
    palette(
        entry(
            Group::Build,
            "MCP Servers",
            Some(Icon::Routing),
            |project_id| Route::McpServers { project_id },
            |route| matches!(route, Route::McpServers { .. } | Route::McpServer { .. }),
        ),
        "Go to MCP Servers",
        |project_id| Route::McpServers { project_id },
    ),
    palette(
        entry(
            Group::Build,
            "Integrations",
            Some(Icon::Settings),
            |project_id| Route::Integrations { project_id },
            |route| matches!(route, Route::Integrations { .. }),
        ),
        "Go to Integrations",
        |project_id| Route::Integrations { project_id },
    ),
    entry(
        Group::Build,
        "Stored agents",
        Some(Icon::Agent),
        |_| Route::StoredAgents {},
        |route| matches!(route, Route::StoredAgents {}),
    ),
    palette(
        project_scoped(entry(
            Group::Build,
            "Agent builder",
            Some(Icon::Agent),
            |_| Route::S19BuilderRoot {},
            |route| {
                matches!(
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
                        | Route::S19Infrastructure {}
                )
            },
        )),
        "Go to Agent builder",
        |_| Route::S19BuilderRoot {},
    ),
    palette(
        project_scoped(entry(
            Group::Build,
            "Library",
            Some(Icon::Book),
            |_| Route::S19Library {},
            |route| matches!(route, Route::S19Library {}),
        )),
        "Go to Library",
        |_| Route::S19Library {},
    ),
    palette(
        project_scoped(entry(
            Group::Build,
            "Templates",
            Some(Icon::Data),
            |_| Route::S19Templates {},
            |route| matches!(route, Route::S19Templates {} | Route::S19Template { .. }),
        )),
        "Go to Templates",
        |_| Route::S19Templates {},
    ),
    palette(
        gated(
            entry(
                Group::Build,
                "Knowledge",
                Some(Icon::Book),
                |project_id| Route::Knowledge { project_id },
                |route| matches!(route, Route::Knowledge { .. } | Route::FactoryKnowledgeExplorer { .. }),
            ),
            Gate::Feature(Feature::Knowledge),
        ),
        "Go to Knowledge",
        |project_id| Route::Knowledge { project_id },
    ),
    gated(
        entry(
            Group::Build,
            "Knowledge explorer",
            Some(Icon::Search),
            |project_id| Route::FactoryKnowledgeExplorer { project_id, instance: None, page: None, item: None, view: None },
            |_| false,
        ),
        Gate::Feature(Feature::Knowledge),
    ),
    entry(
        Group::Run,
        "Schedules",
        Some(Icon::Calendar),
        |project_id| Route::Schedules { project_id, query: String::new() },
        |route| {
            matches!(
                route,
                Route::Schedules { .. }
                    | Route::ScheduleDetail { .. }
                    | Route::WorkflowSchedules { .. }
            )
        },
    ),
    entry(
        Group::Run,
        "Automations",
        Some(Icon::Workflow),
        |project_id| Route::Automations { project_id },
        |route| {
            matches!(
                route,
                Route::Automations { .. }
                    | Route::AutomationNew { .. }
                    | Route::AutomationEdit { .. }
                    | Route::AutomationDetail { .. }
            )
        },
    ),
    entry(
        Group::Evaluate,
        "Datasets",
        Some(Icon::Data),
        |project_id| Route::Datasets { project_id },
        |route| {
            matches!(
                route,
                Route::Datasets { .. }
                    | Route::Dataset { .. }
                    | Route::DatasetItem { .. }
                    | Route::DatasetEdit { .. }
                    | Route::DatasetItemVersions { .. }
                    | Route::DatasetVersions { .. }
            )
        },
    ),
    entry(
        Group::Evaluate,
        "Experiments",
        Some(Icon::Operations),
        |project_id| Route::Experiments { project_id },
        |route| {
            matches!(
                route,
                Route::Experiments { .. }
                    | Route::CompareExperiments { .. }
                    | Route::ExperimentReviewQueue { .. }
                    | Route::Experiment { .. }
                    | Route::ExperimentItem { .. }
            )
        },
    ),
    entry(
        Group::Evaluate,
        "Scorers",
        Some(Icon::Review),
        |project_id| Route::ScorersList { project_id, q: None, source: None, sort: None, dir: None },
        |route| matches!(route, Route::ScorersList { .. }
            | Route::ScorerEdit { .. } | Route::ScorerDetail { .. }
            | Route::ScorerCreate { .. }),
    ),
    entry(
        Group::Observe,
        "Traces",
        Some(Icon::Operations),
        |project_id| Route::FactoryObservabilityTraces { project_id, filters: Default::default() },
        |route| matches!(route, Route::ObservabilityTraces { .. } | Route::ObservabilityTrace { .. }
            | Route::FactoryObservabilityTraces { .. } | Route::FactoryObservabilityTrace { .. }),
    ),
    entry(
        Group::Observe,
        "Telemetry logs",
        Some(Icon::List),
        |project_id| Route::Logs { project: Some(project_id) },
        |route| matches!(route, Route::Logs { .. }),
    ),
    entry(
        Group::Observe,
        "Telemetry spans",
        Some(Icon::Operations),
        |project_id| Route::Spans { project: Some(project_id) },
        |route| matches!(route, Route::Spans { .. }),
    ),
    palette(
        entry(
            Group::Observe,
            "Overview",
            None,
            |project_id| Route::Overview { project_id },
            |route| matches!(route, Route::Overview { .. }),
        ),
        "Go to Overview",
        |project_id| Route::Overview { project_id },
    ),
    entry(
        Group::Observe,
        "Operations",
        Some(Icon::Operations),
        |project_id| Route::Metrics { project_id },
        |route| matches!(route, Route::Metrics { .. } | Route::Overview { .. }),
    ),
    palette(
        entry(
            Group::Observe,
            "Insights",
            Some(Icon::Operations),
            |project_id| Route::Insights {
                project_id,
                sql: None,
                name: None,
                query: None,
            },
            |route| matches!(route, Route::Insights { .. } | Route::InsightsNew { .. } | Route::V2Insights { .. }),
        ),
        "Go to Insights",
        |project_id| Route::Insights {
            project_id,
            sql: None,
            name: None,
            query: None,
        },
    ),
    palette(
        entry(
            Group::Observe,
            "Metrics",
            Some(Icon::Operations),
            |project_id| Route::ObserveMetrics {
                project_id,
                query: String::new(),
            },
            |route| matches!(route, Route::ObserveMetrics { .. }),
        ),
        "Go to Metrics",
        |project_id| Route::ObserveMetrics {
            project_id,
            query: String::new(),
        },
    ),
    entry(
        Group::Observe,
        "Fleet",
        Some(Icon::Fleet),
        |project_id| Route::Fleet { project_id },
        |route| matches!(route, Route::Fleet { .. }),
    ),
    entry(
        Group::Observe,
        "Audit",
        Some(Icon::Audit),
        |project_id| Route::Audit { project_id },
        |route| matches!(route, Route::Audit { .. }),
    ),
    entry(
        Group::Settings,
        "Platform settings",
        Some(Icon::Sliders),
        |project_id| Route::PlatformSettings { project_id },
        |route| matches!(route, Route::PlatformSettings { .. }
            | Route::PlatformSettingsSection { .. } | Route::V2Settings { .. }),
    ),
    entry(
        Group::Settings,
        "Studio settings",
        Some(Icon::Settings),
        |project_id| Route::StudioSettings { project_id },
        |route| matches!(route, Route::StudioSettings { .. }),
    ),
    entry(
        Group::Settings,
        "Resources",
        Some(Icon::Book),
        |project_id| Route::StudioResources { project_id },
        |route| matches!(route, Route::StudioResources { .. }),
    ),
    entry(
        Group::Settings,
        "Profile",
        Some(Icon::Agent),
        |project_id| Route::Profile { project_id },
        |route| matches!(route, Route::Profile { .. } | Route::ProfileSessions { .. }),
    ),
    palette(
        entry(
            Group::Settings,
            "Settings",
            Some(Icon::Settings),
            |project_id| Route::Settings {
                project_id,
                section: "preferences".into(),
            },
            |route| {
                matches!(
                    route,
                    Route::Settings { .. } | Route::SettingsIndex { .. }
                        | Route::SettingsEnvironment { .. } | Route::SettingsFactoryMemory { .. }
                        | Route::SettingsPersonalModels { .. } | Route::SettingsSkill { .. }
                        | Route::SettingsEnvironmentsNew { .. } | Route::SettingsEnvironmentsEdit { .. }
                        | Route::SettingsMcpsNew { .. } | Route::SettingsMcpsEdit { .. }
                        | Route::SettingsVariablesNew { .. } | Route::SettingsVariablesEdit { .. }
                        | Route::SettingsSecretsNew { .. }
                )
            },
        ),
        "Go to Settings",
        |project_id| Route::SettingsIndex { project_id },
    ),
];

pub(crate) fn group_entries(group: Group) -> impl Iterator<Item = &'static NavEntry> {
    NAV.iter()
        .filter(move |entry| entry.group == group && entry.sidebar.is_some())
}

pub(crate) fn palette_entries(
    work_board: bool,
    flags: &Option<Result<Features, ApiError>>,
) -> impl Iterator<Item = &'static PaletteEntry> {
    NAV.iter()
        .filter(move |entry| entry.gate.allows(work_board, flags))
        .filter_map(|entry| entry.palette.as_ref())
}

#[cfg(test)]
mod tests {
    use super::{NAV, palette_entries};
    use crate::api::Features;
    use crate::routes::Route;
    use std::str::FromStr;

    fn assert_declared(label: &str, route: Route) {
        let url = route.to_string();
        let parsed =
            Route::from_str(&url).unwrap_or_else(|error| panic!("{label} ({url}): {error}"));
        assert!(
            !matches!(parsed, Route::NotFound { .. }),
            "{label} ({url}) points nowhere"
        );
        assert_eq!(parsed, route, "{label} ({url}) must round trip");
    }

    fn flags_on() -> Result<Option<Result<Features, crate::api::ApiError>>, serde_json::Error> {
        Ok(Some(Ok(serde_json::from_str(r#"{"knowledge":true}"#)?)))
    }

    fn flags_off() -> Result<Option<Result<Features, crate::api::ApiError>>, serde_json::Error> {
        Ok(Some(Ok(serde_json::from_str(r#"{"knowledge":false}"#)?)))
    }

    fn labels(
        work_board: bool,
        flags: &Option<Result<Features, crate::api::ApiError>>,
    ) -> Vec<&'static str> {
        palette_entries(work_board, flags)
            .map(|entry| entry.label)
            .collect()
    }

    #[test]
    fn work_hidden_without_work_board() -> Result<(), serde_json::Error> {
        assert!(!labels(false, &flags_on()?).contains(&"Go to Work"));
        assert!(labels(true, &flags_on()?).contains(&"Go to Work"));
        Ok(())
    }

    #[test]
    fn knowledge_hidden_when_feature_off() -> Result<(), serde_json::Error> {
        assert!(labels(true, &flags_on()?).contains(&"Go to Knowledge"));
        assert!(!labels(true, &flags_off()?).contains(&"Go to Knowledge"));
        Ok(())
    }
    #[test]
    fn unknown_features_hide_only_their_gated_entries() {
        let loading = None;
        let failed = Some(Err(crate::api::ApiError::Http {
            status: 503,
            message: None,
        }));
        for flags in [&loading, &failed] {
            let labels = labels(true, flags);
            assert!(!labels.contains(&"Go to Knowledge"));
            assert!(labels.contains(&"Go to Attention"));
            assert!(labels.contains(&"Go to Settings"));
        }
    }

    #[test]
    fn every_navigation_entry_resolves_to_a_declared_route() -> Result<(), serde_json::Error> {
        assert!(!NAV.is_empty());
        for entry in NAV {
            assert_declared(entry.label, (entry.to)("f1".to_string()));
        }
        for palette in palette_entries(
            true,
            &Some(Ok(serde_json::from_str(r#"{"knowledge":true}"#)?)),
        ) {
            assert_declared(palette.label, (palette.to)("f1".to_string()));
        }
        Ok(())
    }
}
