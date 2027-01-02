#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    Design,
    RunApiApi,
    AgentApiRoutes,
    AgentApiReference,
    RunApiWeb,
    RunApiWebV2,
    AgentApiPlayground,
    AgentApiCorpus,
    RunApiCorpus,
}

pub const SOURCES: [Source; 9] = [
    Source::Design,
    Source::RunApiApi,
    Source::AgentApiRoutes,
    Source::AgentApiReference,
    Source::RunApiWeb,
    Source::RunApiWebV2,
    Source::AgentApiPlayground,
    Source::AgentApiCorpus,
    Source::RunApiCorpus,
];

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Design => "design",
            Source::RunApiApi => "run-api-api",
            Source::AgentApiRoutes => "agent-api-routes",
            Source::AgentApiReference => "agent-api-reference",
            Source::RunApiWeb => "run-api-web",
            Source::RunApiWebV2 => "run-api-web-v2",
            Source::AgentApiPlayground => "agent-api-playground",
            Source::AgentApiCorpus => "agent-api-corpus",
            Source::RunApiCorpus => "run-api-corpus",
        }
    }

    pub fn parse(text: &str) -> Option<Source> {
        SOURCES.into_iter().find(|source| source.name() == text)
    }

    pub fn of_id(id: &str) -> Option<Source> {
        id.split_once(':').and_then(|(head, _)| Source::parse(head))
    }
}
