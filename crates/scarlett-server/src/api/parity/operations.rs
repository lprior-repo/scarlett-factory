use axum::http::Method;
use axum::routing::MethodFilter;

#[path = "operations/fabro.rs"]
mod fabro;
#[path = "operations/mastra_agents.rs"]
mod mastra_agents;
#[path = "operations/mastra_observability.rs"]
mod mastra_observability;
#[path = "operations/mastra_platform.rs"]
mod mastra_platform;
#[path = "operations/mastra_runtime.rs"]
mod mastra_runtime;
#[path = "operations/mastra_stored.rs"]
mod mastra_stored;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Upstream {
    Fabro,
    Mastra,
}

impl Upstream {
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Upstream::Fabro => "fabro",
            Upstream::Mastra => "mastra",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Slice {
    Fb01,
    Fb02,
    Fb03,
    Fb04,
    Fb05,
    Fb06,
    Fb07,
    Fb08,
    Fb09,
    Fb10,
    Fb11,
    Fb12,
    Fb13,
    Fb14,
    Fb15,
    Fb16,
    Fb17,
    Ma01,
    Ma02,
    Ma03,
    Ma04,
    Ma05,
    Ma06,
    Ma07,
    Ma08,
    Ma09,
    Ma10,
    Ma11,
    Ma12,
    Ma13,
    Ma14,
    Ma15,
    Ma16,
    Ma17,
    Ma18,
    Ma19,
    Ma20,
    Ma21,
    Ma22,
}

impl Slice {
    pub(crate) const ALL: [Slice; 39] = [
        Slice::Fb01,
        Slice::Fb02,
        Slice::Fb03,
        Slice::Fb04,
        Slice::Fb05,
        Slice::Fb06,
        Slice::Fb07,
        Slice::Fb08,
        Slice::Fb09,
        Slice::Fb10,
        Slice::Fb11,
        Slice::Fb12,
        Slice::Fb13,
        Slice::Fb14,
        Slice::Fb15,
        Slice::Fb16,
        Slice::Fb17,
        Slice::Ma01,
        Slice::Ma02,
        Slice::Ma03,
        Slice::Ma04,
        Slice::Ma05,
        Slice::Ma06,
        Slice::Ma07,
        Slice::Ma08,
        Slice::Ma09,
        Slice::Ma10,
        Slice::Ma11,
        Slice::Ma12,
        Slice::Ma13,
        Slice::Ma14,
        Slice::Ma15,
        Slice::Ma16,
        Slice::Ma17,
        Slice::Ma18,
        Slice::Ma19,
        Slice::Ma20,
        Slice::Ma21,
        Slice::Ma22,
    ];

    pub(crate) const fn id(self) -> &'static str {
        match self {
            Slice::Fb01 => "FB01",
            Slice::Fb02 => "FB02",
            Slice::Fb03 => "FB03",
            Slice::Fb04 => "FB04",
            Slice::Fb05 => "FB05",
            Slice::Fb06 => "FB06",
            Slice::Fb07 => "FB07",
            Slice::Fb08 => "FB08",
            Slice::Fb09 => "FB09",
            Slice::Fb10 => "FB10",
            Slice::Fb11 => "FB11",
            Slice::Fb12 => "FB12",
            Slice::Fb13 => "FB13",
            Slice::Fb14 => "FB14",
            Slice::Fb15 => "FB15",
            Slice::Fb16 => "FB16",
            Slice::Fb17 => "FB17",
            Slice::Ma01 => "MA01",
            Slice::Ma02 => "MA02",
            Slice::Ma03 => "MA03",
            Slice::Ma04 => "MA04",
            Slice::Ma05 => "MA05",
            Slice::Ma06 => "MA06",
            Slice::Ma07 => "MA07",
            Slice::Ma08 => "MA08",
            Slice::Ma09 => "MA09",
            Slice::Ma10 => "MA10",
            Slice::Ma11 => "MA11",
            Slice::Ma12 => "MA12",
            Slice::Ma13 => "MA13",
            Slice::Ma14 => "MA14",
            Slice::Ma15 => "MA15",
            Slice::Ma16 => "MA16",
            Slice::Ma17 => "MA17",
            Slice::Ma18 => "MA18",
            Slice::Ma19 => "MA19",
            Slice::Ma20 => "MA20",
            Slice::Ma21 => "MA21",
            Slice::Ma22 => "MA22",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verb {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Any,
}

impl Verb {
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Verb::Get => "GET",
            Verb::Post => "POST",
            Verb::Put => "PUT",
            Verb::Patch => "PATCH",
            Verb::Delete => "DELETE",
            Verb::Any => "ALL",
        }
    }

    pub(crate) fn admits(self, method: &Method) -> bool {
        match self {
            Verb::Any => method != Method::OPTIONS,
            Verb::Get => method == Method::GET,
            Verb::Post => method == Method::POST,
            Verb::Put => method == Method::PUT,
            Verb::Patch => method == Method::PATCH,
            Verb::Delete => method == Method::DELETE,
        }
    }

    pub(crate) const fn filter(self) -> Option<MethodFilter> {
        match self {
            Verb::Any => None,
            Verb::Get => Some(MethodFilter::GET),
            Verb::Post => Some(MethodFilter::POST),
            Verb::Put => Some(MethodFilter::PUT),
            Verb::Patch => Some(MethodFilter::PATCH),
            Verb::Delete => Some(MethodFilter::DELETE),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reach {
    Fresh,
    Existing,
    Retired,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Operation {
    pub(crate) upstream: Upstream,
    pub(crate) slice: Slice,
    pub(crate) verb: Verb,
    pub(crate) path: &'static str,
    pub(crate) name: &'static str,
    pub(crate) reach: Reach,
}

const fn row(
    upstream: Upstream,
    slice: Slice,
    verb: Verb,
    path: &'static str,
    name: &'static str,
    reach: Reach,
) -> Operation {
    Operation {
        upstream,
        slice,
        verb,
        path,
        name,
        reach,
    }
}

const fn op(
    upstream: Upstream,
    slice: Slice,
    verb: Verb,
    path: &'static str,
    name: &'static str,
) -> Operation {
    row(upstream, slice, verb, path, name, Reach::Fresh)
}

const fn existing(
    upstream: Upstream,
    slice: Slice,
    verb: Verb,
    path: &'static str,
    name: &'static str,
) -> Operation {
    row(upstream, slice, verb, path, name, Reach::Existing)
}

const fn retired(
    upstream: Upstream,
    slice: Slice,
    verb: Verb,
    path: &'static str,
    name: &'static str,
) -> Operation {
    row(upstream, slice, verb, path, name, Reach::Retired)
}

const TABLES: [&[Operation]; 6] = [
    fabro::ROWS,
    mastra_agents::ROWS,
    mastra_runtime::ROWS,
    mastra_observability::ROWS,
    mastra_stored::ROWS,
    mastra_platform::ROWS,
];

impl Operation {
    pub(crate) fn all() -> impl Iterator<Item = &'static Operation> {
        TABLES.into_iter().flat_map(|table| table.iter())
    }

    pub(crate) fn of_slice(slice: Slice) -> impl Iterator<Item = &'static Operation> {
        Operation::all().filter(move |operation| operation.slice == slice)
    }

    pub(crate) fn find(method: &Method, path: &str) -> Option<&'static Operation> {
        Operation::all().find(|operation| {
            operation.reach == Reach::Fresh
                && operation.verb.admits(method)
                && template_matches(operation.path, path)
        })
    }

    pub(crate) fn axum_path(&self) -> String {
        let mut path = String::with_capacity(self.path.len() + 8);
        for (index, segment) in self.path.split('/').enumerate() {
            if index > 0 {
                path.push('/');
            }
            match segment.strip_prefix(':') {
                Some(name) => {
                    path.push('{');
                    path.push_str(name);
                    path.push('}');
                }
                None => path.push_str(segment),
            }
        }
        path
    }
}

fn is_parameter(segment: &str) -> bool {
    segment.starts_with(':') || (segment.starts_with('{') && segment.ends_with('}'))
}

pub(crate) fn template_matches(template: &str, path: &str) -> bool {
    template.split('/').count() == path.split('/').count()
        && template
            .split('/')
            .zip(path.split('/'))
            .all(|(expected, actual)| {
                expected == actual || (!actual.is_empty() && is_parameter(expected))
            })
}
