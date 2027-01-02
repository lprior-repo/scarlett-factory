#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    Design,
    FabroApi,
    MastraRoutes,
    MastraReference,
    FabroWeb,
    FabroWebV2,
    MastraPlayground,
    MastraCorpus,
    FabroCorpus,
}

pub const SOURCES: [Source; 9] = [
    Source::Design,
    Source::FabroApi,
    Source::MastraRoutes,
    Source::MastraReference,
    Source::FabroWeb,
    Source::FabroWebV2,
    Source::MastraPlayground,
    Source::MastraCorpus,
    Source::FabroCorpus,
];

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Design => "design",
            Source::FabroApi => "fabro-api",
            Source::MastraRoutes => "mastra-routes",
            Source::MastraReference => "mastra-reference",
            Source::FabroWeb => "fabro-web",
            Source::FabroWebV2 => "fabro-web-v2",
            Source::MastraPlayground => "mastra-playground",
            Source::MastraCorpus => "mastra-corpus",
            Source::FabroCorpus => "fabro-corpus",
        }
    }

    pub fn parse(text: &str) -> Option<Source> {
        SOURCES.into_iter().find(|source| source.name() == text)
    }

    pub fn of_id(id: &str) -> Option<Source> {
        id.split_once(':').and_then(|(head, _)| Source::parse(head))
    }
}
