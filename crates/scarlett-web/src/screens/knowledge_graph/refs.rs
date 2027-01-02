use super::types::KnowledgePage;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnowledgeRefLink {
    pub ref_: String,
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BodySegment {
    Text(String),
    Link(KnowledgeRefLink),
}

fn knowledge_link_parts(raw: &str) -> KnowledgeRefLink {
    let separator = raw.find_unescaped_pipe();
    let unescape = |text: &str| text.replace("\\|", "|");
    match separator {
        None => KnowledgeRefLink {
            ref_: unescape(raw).trim().to_owned(),
            label: None,
        },
        Some(index) => KnowledgeRefLink {
            ref_: unescape(&raw[..index]).trim().to_owned(),
            label: Some(unescape(&raw[index + 1..])),
        },
    }
}

trait UnescapedPipe {
    fn find_unescaped_pipe(&self) -> Option<usize>;
}

impl UnescapedPipe for str {
    fn find_unescaped_pipe(&self) -> Option<usize> {
        let bytes = self.as_bytes();
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'|' {
                if index > 0 && bytes[index - 1] == b'\\' {
                    index += 1;
                    continue;
                }
                return Some(index);
            }
            index += 1;
        }
        None
    }
}

fn strip_code(body: &str) -> String {
    let mut output = String::with_capacity(body.len());
    let mut in_fence: Option<String> = None;
    for line in body.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some(marker) = &in_fence {
            if trimmed.trim_end() == marker {
                in_fence = None;
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("```") {
            let marker = "`".repeat(
                rest.chars()
                    .take_while(|character| *character == '`')
                    .count()
                    + 3,
            );
            in_fence = Some(marker);
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("~~~") {
            let marker = "~".repeat(
                rest.chars()
                    .take_while(|character| *character == '~')
                    .count()
                    + 3,
            );
            in_fence = Some(marker);
            continue;
        }
        output.push_str(&strip_inline_code(line));
    }
    output
}

fn strip_inline_code(line: &str) -> String {
    let mut output = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(start) = rest.find('`') {
        output.push_str(&rest[..start]);
        let ticks = rest[start..]
            .chars()
            .take_while(|character| *character == '`')
            .count();
        let marker = "`".repeat(ticks);
        let after = &rest[start + ticks..];
        match after.find(&marker) {
            Some(end) => rest = &after[end + ticks..],
            None => {
                output.push_str(&rest[start..]);
                return output;
            }
        }
    }
    output.push_str(rest);
    output
}

pub fn body_links(body: &str) -> Vec<KnowledgeRefLink> {
    let prose = strip_code(body);
    let mut links = Vec::new();
    let mut rest = prose.as_str();
    while let Some(start) = rest.find("[[") {
        let after = &rest[start + 2..];
        match after.find("]]") {
            Some(end) => {
                let link = knowledge_link_parts(&after[..end]);
                if !link.ref_.is_empty() {
                    links.push(link);
                }
                rest = &after[end + 2..];
            }
            None => break,
        }
    }
    links
}

pub fn body_link_refs(body: &str) -> Vec<String> {
    body_links(body).into_iter().map(|link| link.ref_).collect()
}

pub fn render_body(body: &str) -> Vec<BodySegment> {
    let mut segments = Vec::new();
    let mut rest = body;
    while let Some(start) = rest.find("[[") {
        let after = &rest[start + 2..];
        match after.find("]]") {
            Some(end) => {
                let link = knowledge_link_parts(&after[..end]);
                if link.ref_.is_empty() {
                    rest = after;
                    continue;
                }
                if start > 0 {
                    segments.push(BodySegment::Text(rest[..start].to_owned()));
                }
                segments.push(BodySegment::Link(link));
                rest = &after[end + 2..];
            }
            None => break,
        }
    }
    if !rest.is_empty() {
        segments.push(BodySegment::Text(rest.to_owned()));
    }
    segments
}

pub fn canonical_name(name: &str) -> String {
    name.trim()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub struct KnowledgeRefIndex<'a> {
    pages: Vec<&'a KnowledgePage>,
    by_id: HashMap<String, usize>,
    scopes_by_address: HashMap<String, usize>,
    child_by_key: HashMap<(String, String), usize>,
    by_name: HashMap<String, Option<usize>>,
    by_ref: HashMap<String, usize>,
}

impl<'a> KnowledgeRefIndex<'a> {
    pub fn new<I>(pages: I, fetched_by_ref: impl IntoIterator<Item = (String, String)>) -> Self
    where
        I: IntoIterator<Item = &'a KnowledgePage>,
    {
        let pages: Vec<_> = pages
            .into_iter()
            .filter(|page| page.deleted_at.is_none() && page.merged_into.is_none())
            .collect();
        let mut index = Self {
            pages,
            by_id: HashMap::new(),
            scopes_by_address: HashMap::new(),
            child_by_key: HashMap::new(),
            by_name: HashMap::new(),
            by_ref: HashMap::new(),
        };
        for position in 0..index.pages.len() {
            let page = index.pages[position];
            index.by_id.insert(page.id.clone(), position);
            if page.is_scope {
                if let Some(address) = &page.address {
                    index.scopes_by_address.insert(address.clone(), position);
                }
            } else if let (Some(key), Some(parent_id)) = (&page.key, &page.parent_id) {
                index
                    .child_by_key
                    .insert((parent_id.clone(), key.clone()), position);
            }
            let name = canonical_name(&page.name);
            let previous = index.by_name.get(&name).copied().flatten();
            index.by_name.insert(
                name,
                match previous {
                    None => Some(position),
                    Some(existing) if index.pages[existing].id == page.id => Some(position),
                    Some(_) => None,
                },
            );
        }
        for (ref_, id) in fetched_by_ref {
            if let Some(position) = index.by_id.get(&id).copied() {
                index.by_ref.insert(ref_, position);
            }
        }
        index
    }

    pub fn resolve(&self, raw: &str) -> Option<&'a KnowledgePage> {
        let ref_ = raw.trim();
        if ref_.is_empty() {
            return None;
        }
        self.by_id
            .get(ref_)
            .copied()
            .or_else(|| self.by_ref.get(ref_).copied())
            .or_else(|| self.resolve_path(ref_))
            .or_else(|| self.scopes_by_address.get(ref_).copied())
            .or_else(|| self.by_name.get(&canonical_name(ref_)).copied().flatten())
            .map(|position| self.pages[position])
    }

    pub fn resolve_item(&self, raw: &str) -> Option<(&'a KnowledgePage, String)> {
        let ref_ = raw.trim();
        let at = ref_.rfind('@')?;
        if at == 0 || at + 1 == ref_.len() || self.resolve(ref_).is_some() {
            return None;
        }
        self.resolve(&ref_[..at])
            .map(|page| (page, ref_[at + 1..].to_owned()))
    }

    fn resolve_path(&self, ref_: &str) -> Option<usize> {
        let hash = ref_.find('#')?;
        if hash == 0 {
            return None;
        }
        let scope_position = *self.scopes_by_address.get(&ref_[..hash])?;
        let scope = self.pages[scope_position];
        let mut position = scope_position;
        for key in ref_[hash + 1..].split('/') {
            if key.is_empty() {
                continue;
            }
            position = *self
                .child_by_key
                .get(&(self.pages[position].id.clone(), key.to_owned()))?;
            if self.pages[position].scope_id != scope.id {
                return None;
            }
        }
        (position != scope_position).then_some(position)
    }
}

pub fn body_link_edges(pages: &[KnowledgePage]) -> Vec<(String, String, usize)> {
    let index = KnowledgeRefIndex::new(pages.iter(), []);
    let mut edges = Vec::new();
    for page in pages {
        let Some(body) = &page.body else { continue };
        if page.deleted_at.is_some() || page.merged_into.is_some() {
            continue;
        }
        let mut counts = std::collections::BTreeMap::new();
        for link in body_links(body) {
            let target = index.resolve(&link.ref_);
            if let Some(target) = target.filter(|target| target.id != page.id) {
                *counts.entry(target.id.clone()).or_insert(0) += 1;
            }
        }
        edges.extend(
            counts
                .into_iter()
                .map(|(target, count)| (page.id.clone(), target, count)),
        );
    }
    edges
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(
        id: &str,
        name: &str,
        is_scope: bool,
        address: Option<&str>,
        parent: Option<&str>,
    ) -> KnowledgePage {
        KnowledgePage {
            id: id.to_owned(),
            scope_id: parent.unwrap_or(id).to_owned(),
            name: name.to_owned(),
            is_scope,
            address: address.map(str::to_owned),
            parent_id: parent.map(str::to_owned),
            ..Default::default()
        }
    }

    #[test]
    fn resolves_by_id_address_path_and_unique_name() {
        let scope = page("s1", "Scarlett", true, Some("site:agent_api"), None);
        let mut child = page("p1", "Pricing", false, None, Some("s1"));
        child.key = Some("pricing".to_owned());
        let index = KnowledgeRefIndex::new([&scope, &child], []);
        assert_eq!(index.resolve("p1").map(|page| page.id.as_str()), Some("p1"));
        assert_eq!(
            index
                .resolve("site:agent_api#pricing")
                .map(|page| page.id.as_str()),
            Some("p1")
        );
        assert_eq!(
            index.resolve("site:agent_api").map(|page| page.id.as_str()),
            Some("s1")
        );
        assert_eq!(
            index.resolve("pricing").map(|page| page.id.as_str()),
            Some("p1")
        );
        assert!(index.resolve("missing").is_none());
    }

    #[test]
    fn ambiguous_names_do_not_resolve() {
        let first = page("p1", "Runbook", false, None, None);
        let second = page("p2", "runbook", false, None, None);
        let index = KnowledgeRefIndex::new([&first, &second], []);
        assert!(index.resolve("Runbook").is_none());
        assert_eq!(index.resolve("p1").unwrap().id, "p1");
    }

    #[test]
    fn item_ref_splits_at_last_at_only_when_no_page_answers() {
        let child = page("p1", "Run log", false, None, None);
        let index = KnowledgeRefIndex::new([&child], []);
        assert_eq!(index.resolve_item("Run log@item-1").unwrap().1, "item-1");
        assert!(index.resolve_item("p1").is_none());
    }

    #[test]
    fn body_links_skip_code_and_split_labels() {
        assert_eq!(
            body_links(
                "See [[Pricing|costs]] and [[site:agent_api#run]] in `[[Run log]]` code\n```\n[[hidden]]\n```"
            ),
            vec![
                KnowledgeRefLink {
                    ref_: "Pricing".into(),
                    label: Some("costs".into())
                },
                KnowledgeRefLink {
                    ref_: "site:agent_api#run".into(),
                    label: None
                },
            ]
        );
    }

    #[test]
    fn escaped_pipe_is_a_literal_in_refs() {
        assert_eq!(
            body_links("[[A\\|B]]"),
            vec![KnowledgeRefLink {
                ref_: "A|B".into(),
                label: None
            }]
        );
    }

    #[test]
    fn body_edges_count_each_target_once_per_source() {
        let mut source = page("p1", "Source", false, None, None);
        source.body = Some("[[Target]] and [[Target]]".into());
        let target = page("p2", "Target", false, None, None);
        assert_eq!(
            body_link_edges(&[source, target]),
            vec![("p1".into(), "p2".into(), 2)]
        );
    }
}
