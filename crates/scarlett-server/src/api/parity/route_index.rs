use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashMap;

use axum::http::Method;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MatchRules {
    Parity,
    Registry,
}

pub(crate) trait IndexedRoute {
    fn method(&self) -> &str;
    fn path(&self) -> &str;
}

#[derive(Clone)]
pub(crate) enum Segments<'a> {
    Raw(std::str::Split<'a, char>),
    Decoded(std::slice::Iter<'a, String>),
}

impl<'a> Iterator for Segments<'a> {
    type Item = &'a str;

    fn next(&mut self) -> Option<&'a str> {
        match self {
            Self::Raw(segments) => segments.next(),
            Self::Decoded(segments) => segments.next().map(String::as_str),
        }
    }
}

#[derive(Clone)]
pub(crate) struct DecodedPath<'a> {
    raw: Cow<'a, str>,
    segments: Option<Vec<String>>,
    escaped: bool,
}

impl DecodedPath<'static> {
    pub(crate) fn new(raw: String) -> Self {
        Self::from_cow(Cow::Owned(raw))
    }
}

impl<'a> DecodedPath<'a> {
    pub(crate) fn borrowed(raw: &'a str) -> Self {
        Self::from_cow(Cow::Borrowed(raw))
    }

    fn from_cow(raw: Cow<'a, str>) -> Self {
        let escaped = raw.as_bytes().contains(&b'%');
        let segments = escaped
            .then(|| {
                raw.split('/')
                    .map(|segment| {
                        crate::factory_spa::percent_decode(segment)
                            .map(|segment| segment.into_owned())
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .flatten();
        Self {
            raw,
            segments,
            escaped,
        }
    }

    pub(crate) fn raw(&self) -> &str {
        &self.raw
    }

    pub(crate) fn segments(&self) -> Option<Segments<'_>> {
        if self.escaped && self.segments.is_none() {
            return None;
        }
        Some(match &self.segments {
            Some(segments) => Segments::Decoded(segments.iter()),
            None => Segments::Raw(self.raw.split('/')),
        })
    }
}

struct Candidate<'a, T> {
    route: &'a T,
    order: usize,
}

impl<T> Clone for Candidate<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Candidate<'_, T> {}

struct Node<'a, T> {
    literals: HashMap<&'a str, Node<'a, T>>,
    parameter: Option<Box<Node<'a, T>>>,
    optional_parameter: Option<Box<Node<'a, T>>>,
    wildcard: Vec<Candidate<'a, T>>,
    candidates: Vec<Candidate<'a, T>>,
}

impl<T> Default for Node<'_, T> {
    fn default() -> Self {
        Self {
            literals: HashMap::new(),
            parameter: None,
            optional_parameter: None,
            wildcard: Vec::new(),
            candidates: Vec::new(),
        }
    }
}

pub(crate) struct RouteIndex<'a, T> {
    by_method: HashMap<&'a str, Node<'a, T>>,
    all: Node<'a, T>,
    rules: MatchRules,
    compare: fn(&T, &T) -> Ordering,
}

impl<'a, T: IndexedRoute> RouteIndex<'a, T> {
    pub(crate) fn new(routes: &'a [T], rules: MatchRules, compare: fn(&T, &T) -> Ordering) -> Self {
        let mut by_method: HashMap<&'a str, Node<'a, T>> = HashMap::new();
        let mut all = Node::default();
        for (order, route) in routes.iter().enumerate() {
            let candidate = Candidate { route, order };
            if route.method() == "ALL" {
                insert(&mut all, route.path().split('/'), rules, candidate);
            } else {
                insert(
                    by_method.entry(route.method()).or_default(),
                    route.path().split('/'),
                    rules,
                    candidate,
                );
            }
        }
        Self {
            by_method,
            all,
            rules,
            compare,
        }
    }

    pub(crate) fn find<'s, I>(&self, method: &Method, segments: I) -> Option<&'a T>
    where
        I: Clone + Iterator<Item = &'s str>,
    {
        let lookup = if *method == Method::HEAD {
            "GET"
        } else {
            method.as_str()
        };
        let mut best = None;
        {
            let mut visit = |candidate: Candidate<'a, T>| {
                let replace = best.is_none_or(|current: Candidate<'a, T>| {
                    let ordering = (self.compare)(candidate.route, current.route);
                    ordering == Ordering::Greater
                        || ordering == Ordering::Equal && candidate.order > current.order
                });
                if replace {
                    best = Some(candidate);
                }
            };
            if self.rules == MatchRules::Registry {
                for (candidate_method, root) in &self.by_method {
                    if candidate_method.eq_ignore_ascii_case(method.as_str()) {
                        visit_node(root, segments.clone(), self.rules, &mut visit);
                    }
                }
            } else if let Some(root) = self.by_method.get(lookup) {
                visit_node(root, segments.clone(), self.rules, &mut visit);
            }
            visit_node(&self.all, segments, self.rules, &mut visit);
        }
        best.map(|candidate| candidate.route)
    }
}

fn insert<'a, T>(
    root: &mut Node<'a, T>,
    segments: std::str::Split<'a, char>,
    rules: MatchRules,
    candidate: Candidate<'a, T>,
) {
    let mut node = root;
    let mut segments = segments.peekable();
    while let Some(segment) = segments.next() {
        if is_wildcard(segment, rules) {
            if rules == MatchRules::Registry || segments.peek().is_none() {
                node.wildcard.push(candidate);
            }
            return;
        }
        node = if is_optional(segment, rules) {
            node.optional_parameter
                .get_or_insert_with(|| Box::new(Node::default()))
        } else if is_parameter(segment, rules) {
            node.parameter
                .get_or_insert_with(|| Box::new(Node::default()))
        } else {
            node.literals.entry(segment).or_default()
        };
    }
    node.candidates.push(candidate);
}

fn visit_node<'a, 's, T, I, F>(node: &Node<'a, T>, mut actual: I, rules: MatchRules, visit: &mut F)
where
    I: Clone + Iterator<Item = &'s str>,
    F: FnMut(Candidate<'a, T>),
{
    let exhausted = actual.clone().next().is_none();
    if exhausted {
        for candidate in &node.candidates {
            visit(*candidate);
        }
        if rules == MatchRules::Registry {
            for candidate in &node.wildcard {
                visit(*candidate);
            }
        }
        if let Some(optional) = &node.optional_parameter {
            visit_node(optional, actual, rules, visit);
        }
        return;
    }
    if rules == MatchRules::Registry {
        for candidate in &node.wildcard {
            visit(*candidate);
        }
    } else if actual.clone().all(|segment| !segment.is_empty()) {
        for candidate in &node.wildcard {
            visit(*candidate);
        }
    }
    let value = actual.next().unwrap_or_default();
    if let Some(literal) = node.literals.get(value) {
        visit_node(literal, actual.clone(), rules, visit);
    }
    if !value.is_empty() {
        if let Some(parameter) = &node.parameter {
            visit_node(parameter, actual.clone(), rules, visit);
        }
        if let Some(optional) = &node.optional_parameter {
            visit_node(optional, actual, rules, visit);
        }
    }
}

pub(crate) fn template_matches<'s, I>(template: &str, mut actual: I, rules: MatchRules) -> bool
where
    I: Clone + Iterator<Item = &'s str>,
{
    let mut expected = template.split('/');
    loop {
        let Some(segment) = expected.next() else {
            return actual.next().is_none();
        };
        if is_wildcard(segment, rules) {
            return if rules == MatchRules::Registry {
                true
            } else {
                expected.next().is_none()
                    && actual.clone().next().is_some()
                    && actual.all(|segment| !segment.is_empty())
            };
        }
        let Some(value) = actual.next() else {
            return is_optional(segment, rules)
                && expected.all(|segment| is_optional(segment, rules));
        };
        if is_parameter(segment, rules) {
            if value.is_empty() {
                return false;
            }
        } else if !is_wildcard(segment, rules) && segment != value {
            return false;
        }
    }
}

fn is_wildcard(segment: &str, rules: MatchRules) -> bool {
    match rules {
        MatchRules::Parity => segment == "*" || segment.starts_with("{*") && segment.ends_with('}'),
        MatchRules::Registry => segment == "*",
    }
}

fn is_optional(segment: &str, rules: MatchRules) -> bool {
    match rules {
        MatchRules::Parity => {
            segment.starts_with('{') && segment.ends_with("?}")
                || segment.starts_with(':') && segment.ends_with('?')
        }
        MatchRules::Registry => segment.starts_with(':') && segment.ends_with('?'),
    }
}

fn is_parameter(segment: &str, rules: MatchRules) -> bool {
    match rules {
        MatchRules::Parity => {
            !is_wildcard(segment, rules)
                && (segment.starts_with(':')
                    || segment.starts_with('{') && segment.ends_with('}') && segment.len() > 2)
        }
        MatchRules::Registry => segment.starts_with(':'),
    }
}

#[cfg(test)]
mod tests {
    use super::{DecodedPath, MatchRules, template_matches};

    #[test]
    fn decoded_path_preserves_encoded_separators_and_rejects_malformed_escapes() {
        let decoded = DecodedPath::new("/api/items/a%2Fb".to_owned());
        assert_eq!(
            decoded.segments().unwrap().collect::<Vec<_>>(),
            ["", "api", "items", "a/b"]
        );
        assert!(
            DecodedPath::new("/api/items/a%zz".to_owned())
                .segments()
                .is_none()
        );
        assert_eq!(
            DecodedPath::new("/api/items/plain".to_owned())
                .segments()
                .unwrap()
                .collect::<Vec<_>>(),
            ["", "api", "items", "plain"]
        );
    }

    #[test]
    fn template_matching_preserves_optional_and_wildcard_rules() {
        let matches = |template: &str, path: &str, rules: MatchRules| {
            template_matches(template, path.split('/'), rules)
        };
        assert!(matches("/api/items/:id?", "/api/items", MatchRules::Parity));
        assert!(!matches("/api/items/:id?", "/api/items/", MatchRules::Parity));
        assert!(matches(
            "/api/items/:id?/detail",
            "/api/items/value/detail",
            MatchRules::Parity
        ));
        assert!(!matches(
            "/api/items/:id?/detail",
            "/api/items",
            MatchRules::Parity
        ));
        assert!(!matches(
            "/api/items/*/tail",
            "/api/items/value/tail",
            MatchRules::Parity
        ));
        assert!(matches("/api/items/*", "/api/items", MatchRules::Registry));
        assert!(matches(
            "/api/items/*/tail",
            "/api/items/value/tail",
            MatchRules::Registry
        ));
    }
}
