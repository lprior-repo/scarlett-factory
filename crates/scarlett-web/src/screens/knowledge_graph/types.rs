use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeInstance {
    pub key: String,
    pub id: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeActor {
    pub author: String,
    #[serde(default)]
    pub source_thread_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SequenceOrder {
    #[default]
    Timeline,
    Position,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageSequence {
    pub order_by: SequenceOrder,
    #[serde(default)]
    pub item_count: Option<usize>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgePage {
    pub id: String,
    pub scope_id: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub is_scope: bool,
    #[serde(default)]
    pub address: Option<String>,
    #[serde(default)]
    pub declaration: Option<String>,
    #[serde(default)]
    pub display_label: Option<String>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub position: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub version: u64,
    #[serde(default)]
    pub merged_into: Option<String>,
    #[serde(default)]
    pub created_by: Option<KnowledgeActor>,
    #[serde(default)]
    pub updated_by: Option<KnowledgeActor>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub deleted_at: Option<String>,
    #[serde(default)]
    pub child_count: Option<usize>,
    #[serde(default)]
    pub child_count_capped: Option<bool>,
    #[serde(default)]
    pub sequence: Option<PageSequence>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeNote {
    pub id: String,
    pub page_id: String,
    pub text: String,
    #[serde(default)]
    pub when: Option<String>,
    #[serde(default)]
    pub stamp_scope_ids: Vec<String>,
    #[serde(default)]
    pub mentions: Vec<String>,
    #[serde(default)]
    pub provenance: KnowledgeActor,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgePin {
    pub id: String,
    pub page_id: String,
    #[serde(default)]
    pub audience: Vec<String>,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemType {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub properties_schema: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedItemSchema {
    #[serde(default)]
    pub types: BTreeMap<String, ItemType>,
    #[serde(default)]
    pub properties_schema: Option<serde_json::Value>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeItemSchema {
    pub name: String,
    #[serde(default)]
    pub resolved: Option<ResolvedItemSchema>,
    #[serde(default)]
    pub schema_missing: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageSequenceInfo {
    pub order_by: SequenceOrder,
    #[serde(default)]
    pub item_schema: Option<KnowledgeItemSchema>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgePageView {
    pub page: KnowledgePage,
    #[serde(default)]
    pub ancestors: Vec<KnowledgePage>,
    #[serde(default)]
    pub notes: Vec<KnowledgeNote>,
    #[serde(default)]
    pub notes_next_cursor: Option<String>,
    #[serde(default)]
    pub pin: Option<KnowledgePin>,
    #[serde(default)]
    pub related: Vec<KnowledgePage>,
    #[serde(default)]
    pub mentioned_by: Vec<KnowledgeNote>,
    #[serde(default)]
    pub sequence: Option<PageSequenceInfo>,
}

pub type KnowledgeTreePage = KnowledgePage;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeTreeChildren {
    #[serde(default)]
    pub pages: Vec<KnowledgeTreePage>,
    #[serde(default)]
    pub next_cursor: Option<String>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeSequenceItemLink {
    pub url: String,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeSequenceItem {
    pub id: String,
    #[serde(default)]
    pub sequence_id: String,
    #[serde(default)]
    pub external_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub links: Vec<KnowledgeSequenceItemLink>,
    #[serde(default)]
    pub properties: Option<serde_json::Value>,
    #[serde(rename = "type", default)]
    pub item_type: Option<String>,
    #[serde(default)]
    pub occurred_at: Option<String>,
    #[serde(default)]
    pub position: Option<String>,
    #[serde(default)]
    pub written_at: String,
    #[serde(default)]
    pub edited_at: Option<String>,
    #[serde(default)]
    pub deleted_at: Option<String>,
    #[serde(default)]
    pub page_id: Option<String>,
    #[serde(default)]
    pub placement_identity: Option<String>,
    #[serde(default)]
    pub stamp_scope_ids: Option<Vec<String>>,
    #[serde(default)]
    pub version: u64,
    #[serde(default)]
    pub written_by: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeSequenceResponse {
    #[serde(default)]
    pub items: Vec<KnowledgeSequenceItem>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeGraphEdge {
    pub source: String,
    pub target: String,
    pub kind: String,
    #[serde(default)]
    pub count: Option<usize>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeScopeGrant {
    pub principal: String,
    #[serde(default)]
    pub principal_id: Option<String>,
    #[serde(default)]
    pub principal_label: Option<String>,
    pub target: String,
    pub role: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeScopeDenial {
    pub principal: String,
    #[serde(default)]
    pub principal_id: Option<String>,
    #[serde(default)]
    pub principal_label: Option<String>,
    pub target: String,
    pub declared_on: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeGraph {
    #[serde(default)]
    pub next_cursor: Option<String>,
    #[serde(default)]
    pub pages: Vec<KnowledgePage>,
    #[serde(default)]
    pub outside_ids: Vec<String>,
    #[serde(default)]
    pub edges: Vec<KnowledgeGraphEdge>,
    #[serde(default)]
    pub pinned_ids: Vec<String>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub grants: Vec<KnowledgeScopeGrant>,
    #[serde(default)]
    pub denials: Vec<KnowledgeScopeDenial>,
}

impl KnowledgeGraph {
    pub(super) fn merge(&mut self, page: Self) {
        extend_unique(&mut self.pages, page.pages, |page| page.id.clone());
        extend_unique(&mut self.edges, page.edges, |edge| {
            (edge.source.clone(), edge.target.clone(), edge.kind.clone())
        });
        extend_unique(&mut self.outside_ids, page.outside_ids, String::clone);
        extend_unique(&mut self.pinned_ids, page.pinned_ids, String::clone);
        for grant in page.grants {
            if !self.grants.contains(&grant) {
                self.grants.push(grant);
            }
        }
        for denial in page.denials {
            if !self.denials.contains(&denial) {
                self.denials.push(denial);
            }
        }
        self.next_cursor = page.next_cursor;
        self.truncated = page.truncated;
    }
}

fn extend_unique<T, K: Eq + std::hash::Hash>(target: &mut Vec<T>, incoming: Vec<T>, key: impl Fn(&T) -> K) {
    let mut seen: std::collections::HashSet<_> = target.iter().map(&key).collect();
    target.extend(incoming.into_iter().filter(|item| seen.insert(key(item))));
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct LinkCount {
    #[serde(rename = "in")]
    pub incoming: usize,
    #[serde(rename = "out")]
    pub outgoing: usize,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct KnowledgeLinkCounts {
    #[serde(default)]
    pub counts: BTreeMap<String, LinkCount>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgePageLink {
    pub from_page_id: String,
    pub to_page_id: String,
    pub kind: String,
    #[serde(default)]
    pub count: usize,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgePageLinks {
    #[serde(default)]
    pub edges: Vec<KnowledgePageLink>,
    #[serde(default)]
    pub pages: Vec<KnowledgePage>,
    #[serde(default)]
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeItemEndpoint {
    pub page_id: String,
    #[serde(default)]
    pub item_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeItemLink {
    pub from: KnowledgeItemEndpoint,
    pub to: KnowledgeItemEndpoint,
    #[serde(default)]
    pub count: usize,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeItemLinkDirection {
    #[serde(default)]
    pub edges: Vec<KnowledgeItemLink>,
    #[serde(default)]
    pub more: bool,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeItemLinkWindow {
    pub item_id: String,
    #[serde(rename = "in", default)]
    pub incoming: KnowledgeItemLinkDirection,
    #[serde(rename = "out", default)]
    pub outgoing: KnowledgeItemLinkDirection,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeEndItem {
    pub page_id: String,
    pub item_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(rename = "type", default)]
    pub item_type: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeItemLinks {
    #[serde(default)]
    pub items: Vec<KnowledgeItemLinkWindow>,
    #[serde(default)]
    pub pages: Vec<KnowledgePage>,
    #[serde(default)]
    pub end_items: Vec<KnowledgeEndItem>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum KnowledgeSearchHit {
    Page {
        page: KnowledgePage,
    },
    Note {
        note: KnowledgeNote,
        page: KnowledgePage,
    },
}

impl KnowledgeSearchHit {
    pub fn page(&self) -> &KnowledgePage {
        match self {
            Self::Page { page } | Self::Note { page, .. } => page,
        }
    }

    pub fn note(&self) -> Option<&KnowledgeNote> {
        match self {
            Self::Page { .. } => None,
            Self::Note { note, .. } => Some(note),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeSearchResults {
    #[serde(default)]
    pub results: Vec<KnowledgeSearchHit>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeActivityEvent {
    pub id: String,
    pub action: String,
    pub scope_id: String,
    pub page_id: String,
    #[serde(default)]
    pub note_id: Option<String>,
    #[serde(default)]
    pub provenance: KnowledgeActor,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub position: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeActivity {
    #[serde(default)]
    pub events: Vec<KnowledgeActivityEvent>,
    #[serde(default)]
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeChangeNotice {
    pub kind: String,
    pub op: String,
    #[serde(default)]
    pub page_id: Option<String>,
    #[serde(default)]
    pub scope_id: Option<String>,
    pub at: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct KnowledgeInstances {
    #[serde(default)]
    pub instances: Vec<KnowledgeInstance>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_response_keeps_sequence_separate_from_page() {
        let view: KnowledgePageView = serde_json::from_value(serde_json::json!({
            "page": {"id":"p1","scopeId":"s1","position":"a","name":"Runbook"},
            "ancestors": [], "notes": [], "related": [], "mentionedBy": [],
            "sequence": {"orderBy":"timeline","itemSchema":{"name":"run","resolved":null,"schemaMissing":true}}
        })).unwrap();
        assert!(view.page.sequence.is_none());
        assert_eq!(view.sequence.unwrap().item_schema.unwrap().name, "run");
    }

    #[test]
    fn note_search_hits_keep_note_and_page() {
        let response: KnowledgeSearchResults = serde_json::from_value(serde_json::json!({
            "results": [{"type":"note","page":{"id":"p1","scopeId":"s1","position":"a","name":"Runbook"},
                "note":{"id":"n1","pageId":"p1","text":"deploy","stampScopeIds":[],"mentions":[],"provenance":{"author":"agent"},"createdAt":"now","updatedAt":"now"}}]
        })).unwrap();
        assert_eq!(response.results[0].page().id, "p1");
        assert_eq!(response.results[0].note().unwrap().text, "deploy");
    }

    #[test]
    fn item_link_directions_use_wire_names() {
        let links: KnowledgeItemLinks = serde_json::from_value(serde_json::json!({
            "items": [{"itemId":"i1","in":{"edges":[],"more":true},"out":{"edges":[],"more":false}}],
            "pages": [], "endItems": []
        })).unwrap();
        assert!(links.items[0].incoming.more);
        assert!(!links.items[0].outgoing.more);
    }

    #[test]
    fn graph_merge_deduplicates_overlapping_pages() {
        let mut graph: KnowledgeGraph = serde_json::from_value(serde_json::json!({
            "pages": [], "nextCursor": "next",
            "edges": [{"source":"a","target":"b","kind":"parent"}]
        })).unwrap();
        let node = KnowledgePage { id: "b".to_owned(), ..Default::default() };
        graph.pages.push(node.clone());
        let mut edges = graph.edges.clone();
        edges.push(KnowledgeGraphEdge { kind: "mention".to_owned(), ..edges[0].clone() });
        graph.merge(KnowledgeGraph { pages: vec![node.clone(), node], edges, ..Default::default() });
        assert_eq!(graph.pages.iter().map(|page| page.id.as_str()).collect::<Vec<_>>(), ["b"]);
        assert_eq!(graph.edges.iter().map(|edge| edge.kind.as_str()).collect::<Vec<_>>(), ["parent", "mention"]);
        assert!(graph.next_cursor.is_none());
    }

    #[test]
    fn graph_rules_keep_principal_and_target() {
        let graph: KnowledgeGraph = serde_json::from_value(serde_json::json!({
            "pages":[],"outsideIds":[],"edges":[],"pinnedIds":[],"truncated":false,
            "grants":[{"principal":"role:acme","principalId":"s2","target":"s1","role":"viewer"}],
            "denials":[{"principal":"agent:$id","target":"s1","declaredOn":"team"}]
        }))
        .unwrap();
        assert_eq!(graph.grants[0].target, "s1");
        assert_eq!(graph.denials[0].declared_on, "team");
    }
}
