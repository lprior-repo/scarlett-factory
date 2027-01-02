use super::client::{ActivityRequest, ClientError, PageRequest, SequenceRequest, TreeRequest};
use super::types::*;
use super::url::{ExplorerUrl, ExplorerView};
use std::collections::{BTreeMap, BTreeSet};

pub const MIN_SEARCH_LENGTH: usize = 2;
pub const SEARCH_LIMIT: u32 = 20;
pub const LINK_COUNT_BATCH: usize = 200;
pub const FOCUS_HISTORY_CAP: usize = 50;
pub const TIMELINE_CARD_ITEMS: u32 = 5;

#[derive(Clone, Debug, Default)]
pub struct Remote<T> {
    pub data: Option<T>,
    pub loading: bool,
    pub error: Option<ClientError>,
    pub generation: u64,
}

impl<T> Remote<T> {
    pub fn start(&mut self, generation: u64) {
        self.generation = generation;
        self.loading = true;
        self.error = None;
    }

    pub fn needs_load(&self, generation: u64) -> bool {
        self.data.is_none() && (self.generation != generation || !self.loading)
    }

    pub fn finish(&mut self, result: Result<T, ClientError>) {
        self.loading = false;
        match result {
            Ok(data) => {
                self.data = Some(data);
                self.error = None;
            }
            Err(error) => {
                self.data = None;
                self.error = Some(error);
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TreeLevel {
    pub pages: Vec<KnowledgePage>,
    pub next_cursor: Option<String>,
    pub truncated: bool,
    pub loading: bool,
    pub error: Option<ClientError>,
}

#[derive(Clone, Debug, Default)]
pub struct TreeState {
    pub levels: BTreeMap<Option<String>, TreeLevel>,
    pub expanded: BTreeSet<String>,
}

impl TreeState {
    pub fn toggle(&mut self, page_id: String) -> bool {
        if self.expanded.remove(&page_id) {
            self.levels.remove(&Some(page_id));
            false
        } else {
            self.expanded.insert(page_id);
            true
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LiveState {
    #[default]
    Connecting,
    Live,
    Polling,
    Reconnecting,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TypeFilter {
    #[default]
    All,
    Untyped,
    Type(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SequenceFilters {
    pub query: String,
    pub from: String,
    pub to: String,
    pub reversed: bool,
    pub type_filter: TypeFilter,
}

#[derive(Clone, Debug, Default)]
pub struct SequenceState {
    pub pages: Vec<Remote<KnowledgeSequenceResponse>>,
    pub cursors: Vec<String>,
    pub focused: Remote<KnowledgeSequenceResponse>,
}

impl SequenceState {
    pub fn clear(&mut self) {
        self.pages.clear();
        self.cursors.clear();
        self.focused = Remote::default();
    }

    pub fn items(&self) -> impl Iterator<Item = &KnowledgeSequenceItem> {
        self.pages
            .iter()
            .take_while(|page| page.data.is_some())
            .flat_map(|page| {
                page.data
                    .as_ref()
                    .into_iter()
                    .flat_map(|data| data.items.iter())
            })
    }

    pub fn next_cursor(&self) -> Option<String> {
        let mut next_cursor = None;
        for page in &self.pages {
            let Some(data) = page.data.as_ref() else {
                break;
            };
            next_cursor = data.next_cursor.clone();
        }
        next_cursor
    }

    pub fn loading(&self) -> bool {
        self.pages.iter().any(|page| page.loading)
    }

    /// The cursor a reload of `index` must use, or `None` when the pages before
    /// `index` do not form a contiguous chain (reloading then would silently
    /// restart the sequence at page 0 and desynchronise cursors from pages).
    pub fn cursor_for(&self, index: usize) -> Option<Option<String>> {
        if index == 0 {
            return Some(None);
        }
        let previous = self.pages.get(index - 1)?.data.as_ref()?;
        previous.next_cursor.clone().map(Some)
    }

    pub fn failed_page_index(&self) -> Option<usize> {
        self.pages
            .iter()
            .position(|page| page.data.is_none())
            .filter(|index| self.pages[*index].error.is_some())
    }

    pub fn load_error(&self) -> Option<&ClientError> {
        self.failed_page_index()
            .and_then(|index| self.pages[index].error.as_ref())
    }

    fn reload_index(&self, generation: u64) -> Option<usize> {
        self.pages
            .iter()
            .position(|page| page.needs_load(generation))
            .filter(|index| self.cursor_for(*index).is_some())
    }
}

#[derive(Clone, Debug, Default)]
pub struct TimelineState {
    pub page_id: Option<String>,
    pub items: Remote<KnowledgeSequenceResponse>,
    pub links: Remote<KnowledgeItemLinks>,
    pub loaded_cursors: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WorkKind {
    Instances,
    Graph,
    Tree,
    Page,
    MoreNotes,
    Activity,
    Search,
    Sequence,
    FocusedItem,
    TimelineItems,
    TimelineLinks,
    LinkCounts,
    PageLinks,
    LinkedPage,
}

#[derive(Clone, Debug)]
pub enum Work {
    Instances,
    Graph {
        key: String,
        cursor: Option<String>,
    },
    Tree {
        key: String,
        parent_id: Option<String>,
        cursor: Option<String>,
        request: TreeRequest,
    },
    Page {
        key: String,
        page_id: String,
        request: PageRequest,
    },
    MoreNotes {
        key: String,
        page_id: String,
        request: PageRequest,
    },
    Activity {
        key: String,
        request: ActivityRequest,
    },
    Search {
        key: String,
        query: String,
    },
    Sequence {
        key: String,
        page_id: String,
        index: usize,
        request: SequenceRequest,
    },
    FocusedItem {
        key: String,
        page_id: String,
        item_id: String,
    },
    TimelineItems {
        key: String,
        page_id: String,
        request: SequenceRequest,
        append: bool,
    },
    TimelineLinks {
        key: String,
        page_id: String,
        item_ids: Vec<String>,
    },
    LinkCounts {
        key: String,
        batches: Vec<Vec<String>>,
    },
    PageLinks {
        key: String,
        page_id: String,
    },
    LinkedPage {
        key: String,
        reference: String,
        request: PageRequest,
    },
}

fn sequence_ticket_key(key: &str, page_id: &str, index: usize) -> String {
    format!("sequence:{key}:{page_id}:{index}")
}

impl Work {
    pub fn ticket_key(&self) -> String {
        match self {
            Self::Page { key, page_id, .. } => format!("page:{key}:{page_id}"),
            Self::MoreNotes { key, page_id, .. } => {
                format!("more-notes:{key}:{page_id}")
            }
            Self::LinkedPage { key, reference, .. } => format!("linked:{key}:{reference}"),
            Self::Tree { key, parent_id, .. } => format!("tree:{key}:{parent_id:?}"),
            Self::Sequence {
                key,
                page_id,
                index,
                ..
            } => sequence_ticket_key(key, page_id, *index),
            Self::FocusedItem {
                key,
                page_id,
                item_id,
            } => format!("focused:{key}:{page_id}:{item_id}"),
            Self::TimelineItems {
                key,
                page_id,
                request,
                append,
            } => format!(
                "timeline-items:{key}:{page_id}:{append}:{:?}",
                request.cursor
            ),
            Self::TimelineLinks {
                key,
                page_id,
                item_ids,
            } => format!("timeline-links:{key}:{page_id}:{item_ids:?}"),
            Self::Activity { key, request } => {
                format!("activity:{key}:{:?}", request.page_id)
            }
            Self::Search { key, query } => format!("search:{key}:{query}"),
            Self::LinkCounts { key, batches } => {
                format!("link-counts:{key}:{batches:?}")
            }
            Self::PageLinks { key, page_id } => format!("page-links:{key}:{page_id}"),
            Self::Instances => "instances".to_owned(),
            Self::Graph { key, .. } => format!("graph:{key}"),
        }
    }

    pub fn kind(&self) -> WorkKind {
        match self {
            Self::Instances => WorkKind::Instances,
            Self::Graph { .. } => WorkKind::Graph,
            Self::Tree { .. } => WorkKind::Tree,
            Self::Page { .. } => WorkKind::Page,
            Self::MoreNotes { .. } => WorkKind::MoreNotes,
            Self::Activity { .. } => WorkKind::Activity,
            Self::Search { .. } => WorkKind::Search,
            Self::Sequence { .. } => WorkKind::Sequence,
            Self::FocusedItem { .. } => WorkKind::FocusedItem,
            Self::TimelineItems { .. } => WorkKind::TimelineItems,
            Self::TimelineLinks { .. } => WorkKind::TimelineLinks,
            Self::LinkCounts { .. } => WorkKind::LinkCounts,
            Self::PageLinks { .. } => WorkKind::PageLinks,
            Self::LinkedPage { .. } => WorkKind::LinkedPage,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TicketedWork {
    pub generation: u64,
    pub ticket: u64,
    pub work: Work,
}

#[derive(Clone, Debug)]
pub enum WorkResult {
    Instances(Result<KnowledgeInstances, ClientError>),
    Graph(Result<KnowledgeGraph, ClientError>),
    Tree {
        parent_id: Option<String>,
        cursor: Option<String>,
        result: Result<KnowledgeTreeChildren, ClientError>,
    },
    Page(Result<KnowledgePageView, ClientError>),
    MoreNotes(Result<KnowledgePageView, ClientError>),
    Activity(Result<KnowledgeActivity, ClientError>),
    Search(Result<KnowledgeSearchResults, ClientError>),
    Sequence {
        index: usize,
        result: Result<KnowledgeSequenceResponse, ClientError>,
    },
    FocusedItem(Result<KnowledgeSequenceResponse, ClientError>),
    TimelineItems {
        append: bool,
        result: Result<KnowledgeSequenceResponse, ClientError>,
    },
    TimelineLinks(Result<KnowledgeItemLinks, ClientError>),
    LinkCounts(Vec<Result<KnowledgeLinkCounts, ClientError>>),
    PageLinks(Result<KnowledgePageLinks, ClientError>),
    LinkedPage {
        reference: String,
        result: Result<KnowledgePageView, ClientError>,
    },
}
impl WorkResult {
    fn kind(&self) -> WorkKind {
        match self {
            Self::Instances(_) => WorkKind::Instances,
            Self::Graph(_) => WorkKind::Graph,
            Self::Tree { .. } => WorkKind::Tree,
            Self::Page(_) => WorkKind::Page,
            Self::MoreNotes(_) => WorkKind::MoreNotes,
            Self::Activity(_) => WorkKind::Activity,
            Self::Search(_) => WorkKind::Search,
            Self::Sequence { .. } => WorkKind::Sequence,
            Self::FocusedItem(_) => WorkKind::FocusedItem,
            Self::TimelineItems { .. } => WorkKind::TimelineItems,
            Self::TimelineLinks(_) => WorkKind::TimelineLinks,
            Self::LinkCounts(_) => WorkKind::LinkCounts,
            Self::PageLinks(_) => WorkKind::PageLinks,
            Self::LinkedPage { .. } => WorkKind::LinkedPage,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Controller {
    pub project: String,
    pub organization: String,
    pub url: ExplorerUrl,
    pub instances: Remote<KnowledgeInstances>,
    pub graph: Remote<KnowledgeGraph>,
    pub tree: TreeState,
    pub page: Remote<KnowledgePageView>,
    pub activity: Remote<KnowledgeActivity>,
    pub search: Remote<KnowledgeSearchResults>,
    pub search_query: String,
    pub sequence: SequenceState,
    pub filters: SequenceFilters,
    pub timeline: TimelineState,
    pub link_counts: Remote<KnowledgeLinkCounts>,
    pub page_links: Remote<KnowledgePageLinks>,
    pub linked_pages: BTreeMap<String, Remote<KnowledgePageView>>,
    pub all_links: bool,
    pub show_link_counts: bool,
    pub graph_zoom: f64,
    pub live: LiveState,
    pub live_error: Option<ClientError>,
    pub focus_history: Vec<String>,
    pub generation: u64,
    tickets: BTreeMap<String, u64>,
}

impl Default for Controller {
    fn default() -> Self {
        Self {
            project: String::new(),
            organization: String::new(),
            url: ExplorerUrl::default(),
            instances: Remote::default(),
            graph: Remote::default(),
            tree: TreeState::default(),
            page: Remote::default(),
            activity: Remote::default(),
            search: Remote::default(),
            search_query: String::new(),
            sequence: SequenceState::default(),
            filters: SequenceFilters::default(),
            timeline: TimelineState::default(),
            link_counts: Remote::default(),
            page_links: Remote::default(),
            linked_pages: BTreeMap::new(),
            all_links: false,
            show_link_counts: false,
            graph_zoom: 1.0,
            live: LiveState::Connecting,
            live_error: None,
            focus_history: Vec::new(),
            generation: 0,
            tickets: BTreeMap::new(),
        }
    }
}

impl Controller {
    pub fn selected_instance(&self) -> Option<&str> {
        let instances = self.instances.data.as_ref()?.instances.as_slice();
        self.url
            .instance
            .as_deref()
            .and_then(|key| instances.iter().find(|instance| instance.key == key))
            .or_else(|| instances.first())
            .map(|instance| instance.key.as_str())
    }

    pub fn advance_generation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn set_url(&mut self, url: ExplorerUrl) {
        let instance_changed = self.url.instance != url.instance;
        let page_changed = self.url.page != url.page;
        let item_changed = self.url.item != url.item;
        self.advance_generation();
        self.url = url;
        if instance_changed {
            self.graph = Remote::default();
            self.tree = TreeState::default();
            self.page = Remote::default();
            self.activity = Remote::default();
            self.search = Remote::default();
            self.search_query.clear();
            self.sequence.clear();
            self.timeline = TimelineState::default();
            self.link_counts = Remote::default();
            self.page_links = Remote::default();
            self.linked_pages.clear();
            self.focus_history.clear();
        }
        if page_changed {
            self.page = Remote::default();
            self.activity = Remote::default();
            self.sequence.clear();
            self.timeline = TimelineState::default();
            self.page_links = Remote::default();
            self.linked_pages.clear();
        } else if item_changed {
            self.sequence.focused = Remote::default();
        }
    }

    pub fn select_instance(&mut self, key: &str) {
        let url = self.url.select_instance(key);
        self.set_url(url);
    }

    pub fn select_page(&mut self, page_id: &str, item_id: Option<&str>) {
        if self.url.page.as_deref() != Some(page_id) {
            if let Some(current) = &self.url.page {
                self.focus_history.retain(|id| id != page_id);
                self.focus_history.push(current.clone());
                if self.focus_history.len() > FOCUS_HISTORY_CAP {
                    self.focus_history.remove(0);
                }
            }
        }
        let url = self.url.select_page(page_id, item_id);
        self.set_url(url);
    }

    pub fn select_view(&mut self, view: ExplorerView) {
        let url = self.url.select_view(view);
        self.set_url(url);
    }

    pub fn clear_page(&mut self) {
        let url = self.url.clear_page();
        self.set_url(url);
    }

    pub fn back(&mut self) -> bool {
        let Some(previous) = self.focus_history.pop() else {
            return false;
        };
        let url = self.url.select_page(&previous, None);
        self.set_url(url);
        true
    }

    fn next_ticket(&mut self, key: &str) -> u64 {
        let ticket = self.tickets.get(key).copied().unwrap_or(0) + 1;
        self.tickets.insert(key.to_owned(), ticket);
        ticket
    }

    fn invalidate_sequence(&mut self, key: &str, page_id: &str) {
        let prefix = format!("sequence:{key}:{page_id}:");
        let keys = self
            .tickets
            .keys()
            .filter(|ticket| ticket.starts_with(&prefix))
            .cloned()
            .collect::<Vec<_>>();
        for ticket in keys {
            self.next_ticket(&ticket);
        }
    }

    pub fn enqueue(&mut self, work: Work) -> Option<TicketedWork> {
        let ticket = self.next_ticket(&work.ticket_key());
        let generation = self.generation;
        let accepted = match &work {
            Work::Instances => {
                self.instances.start(generation);
                true
            }
            Work::Graph { key, .. } if Some(key.as_str()) == self.selected_instance() => {
                self.graph.start(generation);
                true
            }
            Work::Tree {
                key,
                parent_id,
                cursor,
                ..
            } if Some(key.as_str()) == self.selected_instance() => {
                let level = self.tree.levels.entry(parent_id.clone()).or_default();
                if cursor.is_some() {
                    level.loading = true;
                    level.error = None;
                } else {
                    *level = TreeLevel {
                        loading: true,
                        ..TreeLevel::default()
                    };
                }
                true
            }
            Work::Page { key, page_id, .. }
                if Some(key.as_str()) == self.selected_instance()
                    && self.url.page.as_deref() == Some(page_id.as_str()) =>
            {
                self.page.start(generation);
                true
            }
            Work::MoreNotes { key, page_id, .. }
                if Some(key.as_str()) == self.selected_instance()
                    && self.url.page.as_deref() == Some(page_id.as_str()) =>
            {
                self.page.start(generation);
                true
            }
            Work::Activity { key, request } => {
                if Some(key.as_str()) != self.selected_instance()
                    || request.page_id.as_deref() != self.url.page.as_deref()
                {
                    false
                } else {
                    self.activity.start(generation);
                    true
                }
            }
            Work::Search { key, query } => {
                if Some(key.as_str()) == self.selected_instance()
                    && query.trim().chars().count() >= MIN_SEARCH_LENGTH
                    && query == &self.search_query
                {
                    self.search.start(generation);
                    true
                } else {
                    false
                }
            }
            Work::Sequence {
                key,
                page_id,
                index,
                ..
            } if Some(key.as_str()) == self.selected_instance()
                && self.url.page.as_deref() == Some(page_id.as_str()) =>
            {
                if *index > self.sequence.pages.len() {
                    return None;
                }
                if *index == self.sequence.pages.len() {
                    self.sequence.pages.push(Remote::default());
                }
                self.sequence.pages[*index].start(generation);
                true
            }
            Work::FocusedItem {
                key,
                page_id,
                item_id,
            } if Some(key.as_str()) == self.selected_instance()
                && self.url.page.as_deref() == Some(page_id.as_str())
                && self.url.item.as_deref() == Some(item_id.as_str()) =>
            {
                self.sequence.focused.start(generation);
                true
            }
            Work::TimelineItems {
                key,
                page_id,
                append,
                ..
            } if Some(key.as_str()) == self.selected_instance() => {
                if *append && self.timeline.items.data.is_none() {
                    false
                } else if self.timeline.page_id.as_deref() == Some(page_id.as_str()) {
                    self.timeline.items.start(generation);
                    true
                } else {
                    false
                }
            }
            Work::TimelineLinks { key, page_id, .. }
                if Some(key.as_str()) == self.selected_instance() =>
            {
                if self.timeline.page_id.as_deref() == Some(page_id.as_str()) {
                    self.timeline.links.start(generation);
                    true
                } else {
                    false
                }
            }
            Work::LinkCounts { key, .. } if Some(key.as_str()) == self.selected_instance() => {
                self.link_counts.start(generation);
                true
            }
            Work::PageLinks { key, page_id, .. }
                if Some(key.as_str()) == self.selected_instance()
                    && self.url.page.as_deref() == Some(page_id.as_str()) =>
            {
                self.page_links.start(generation);
                true
            }
            Work::LinkedPage { key, reference, .. }
                if Some(key.as_str()) == self.selected_instance() =>
            {
                self.linked_pages
                    .entry(reference.clone())
                    .or_default()
                    .start(generation);
                true
            }
            _ => false,
        };
        accepted.then_some(TicketedWork {
            generation: self.generation,
            ticket,
            work,
        })
    }

    pub fn is_current(&self, ticketed: &TicketedWork) -> bool {
        ticketed.generation == self.generation
            && self.tickets.get(&ticketed.work.ticket_key()) == Some(&ticketed.ticket)
    }
}
impl Controller {
    pub fn apply(&mut self, ticketed: &TicketedWork, result: WorkResult) -> bool {
        if !self.is_current(ticketed) || result.kind() != ticketed.work.kind() {
            return false;
        }
        match result {
            WorkResult::Instances(result) => {
                self.instances.finish(result);
                if self.url.instance.is_none() {
                    if let Some(key) = self.selected_instance().map(str::to_owned) {
                        self.url.instance = Some(key);
                    }
                }
            }
            WorkResult::Graph(result) => {
                if matches!(ticketed.work, Work::Graph { cursor: Some(_), .. }) {
                    self.graph.loading = false;
                    match result {
                        Ok(page) => {
                            if let Some(graph) = self.graph.data.as_mut() {
                                graph.merge(page);
                            }
                        }
                        Err(error) => self.graph.error = Some(error),
                    }
                } else {
                    self.graph.finish(result);
                }
            }
            WorkResult::Tree {
                parent_id,
                cursor,
                result,
            } => {
                let level = self.tree.levels.entry(parent_id).or_default();
                level.loading = false;
                match result {
                    Ok(page) => {
                        if cursor.is_some() {
                            level.pages.extend(page.pages);
                        } else {
                            level.pages = page.pages;
                        }
                        level.next_cursor = page.next_cursor;
                        level.truncated = page.truncated;
                        level.error = None;
                    }
                    Err(error) => level.error = Some(error),
                }
            }
            WorkResult::Page(result) => {
                let Work::Page { request, .. } = &ticketed.work else {
                    return false;
                };
                let previous = self.page.data.take();
                self.page.finish(result);
                if request.note_cursor.is_none()
                    && let (Some(current), Some(previous)) =
                        (self.page.data.as_mut(), previous.as_ref())
                    && previous.page.id == current.page.id
                {
                    let first_count = current.notes.len();
                    let loaded_count = previous
                        .notes
                        .len()
                        .saturating_sub(first_count)
                        .min(previous.notes.len());
                    let appended = previous
                        .notes
                        .split_at(first_count.min(previous.notes.len()))
                        .1;
                    current
                        .notes
                        .extend_from_slice(&appended[appended.len() - loaded_count..]);
                    current.notes_next_cursor = previous.notes_next_cursor.clone();
                }
                if let Some(view) = &self.page.data {
                    let canonical = view.page.id.clone();
                    if self.url.page.as_deref() != Some(canonical.as_str()) {
                        self.url.page = Some(canonical);
                    }
                }
            }
            WorkResult::MoreNotes(result) => {
                self.page.loading = false;
                match result {
                    Ok(next) => {
                        if let Some(current) = &mut self.page.data {
                            current.notes.extend(next.notes);
                            current.notes_next_cursor = next.notes_next_cursor;
                        } else {
                            self.page.data = Some(next);
                        }
                        self.page.error = None;
                    }
                    Err(error) => self.page.error = Some(error),
                }
            }
            WorkResult::Activity(result) => self.activity.finish(result),
            WorkResult::Search(result) => self.search.finish(result),
            WorkResult::Sequence { index, result } => {
                let Work::Sequence { page_id, .. } = &ticketed.work else {
                    return false;
                };
                if self.url.page.as_deref() != Some(page_id.as_str()) {
                    return false;
                }
                if let Some(page) = self.sequence.pages.get_mut(index) {
                    page.finish(result);
                }
            }
            WorkResult::FocusedItem(result) => {
                let Work::FocusedItem {
                    page_id, item_id, ..
                } = &ticketed.work
                else {
                    return false;
                };
                if self.url.page.as_deref() != Some(page_id.as_str())
                    || self.url.item.as_deref() != Some(item_id.as_str())
                {
                    return false;
                }
                self.sequence.focused.finish(result);
            }
            WorkResult::TimelineItems { append, result } => {
                let Work::TimelineItems { page_id, .. } = &ticketed.work else {
                    return false;
                };
                if self.timeline.page_id.as_deref() != Some(page_id.as_str()) {
                    return false;
                }
                if append {
                    self.timeline.items.loading = false;
                    match result {
                        Ok(next) => {
                            if let Some(current) = self.timeline.items.data.as_mut() {
                                current.items.extend(next.items);
                                current.next_cursor = next.next_cursor;
                            } else {
                                self.timeline.items.data = Some(next);
                            }
                            if let Work::TimelineItems { request, .. } = &ticketed.work
                                && let Some(cursor) = request.cursor.as_ref()
                            {
                                self.timeline.loaded_cursors.insert(cursor.clone());
                            }
                            self.timeline.items.error = None;
                        }
                        Err(error) => self.timeline.items.error = Some(error),
                    }
                } else {
                    self.timeline.loaded_cursors.clear();
                    self.timeline.items.finish(result);
                }
            }
            WorkResult::TimelineLinks(result) => {
                let Work::TimelineLinks { page_id, .. } = &ticketed.work else {
                    return false;
                };
                if self.timeline.page_id.as_deref() != Some(page_id.as_str()) {
                    return false;
                }
                self.timeline.links.finish(result);
            }
            WorkResult::LinkCounts(results) => {
                self.link_counts.loading = false;
                let mut merged = KnowledgeLinkCounts::default();
                let mut first_error = None;
                for result in results {
                    match result {
                        Ok(counts) => merged.counts.extend(counts.counts),
                        Err(error) => {
                            if first_error.is_none() {
                                first_error = Some(error);
                            }
                        }
                    }
                }
                if let Some(error) = first_error {
                    self.link_counts.error = Some(error);
                } else {
                    self.link_counts.data = Some(merged);
                    self.link_counts.error = None;
                }
            }
            WorkResult::PageLinks(result) => self.page_links.finish(result),
            WorkResult::LinkedPage { reference, result } => {
                self.linked_pages
                    .entry(reference)
                    .or_default()
                    .finish(result);
            }
        }
        true
    }
}

pub fn link_count_batches<'a>(ids: impl IntoIterator<Item = &'a String>) -> Vec<Vec<String>> {
    let mut ids: Vec<String> = ids.into_iter().cloned().collect();
    ids.sort();
    ids.dedup();
    ids.chunks(LINK_COUNT_BATCH)
        .map(<[String]>::to_vec)
        .collect()
}

pub fn sequence_request(
    filters: &SequenceFilters,
    cursor: Option<String>,
    position: bool,
) -> Option<SequenceRequest> {
    let mut request = SequenceRequest {
        cursor,
        ..SequenceRequest::default()
    };
    if filters.reversed {
        request.order = Some(if position { "desc" } else { "asc" }.to_owned());
    }
    if !position {
        if !filters.from.trim().is_empty() {
            request.since = local_datetime_to_utc(&filters.from);
        }
        if !filters.to.trim().is_empty() {
            request.until = local_datetime_to_utc(&filters.to);
        }
    }
    match &filters.type_filter {
        TypeFilter::All => {}
        TypeFilter::Untyped => request.untyped = true,
        TypeFilter::Type(kind) => request.types = vec![kind.clone()],
    }
    if !filters.query.is_empty() {
        request.q = Some(filters.query.clone());
    }
    if !position
        && ((!filters.from.trim().is_empty() && request.since.is_none())
            || (!filters.to.trim().is_empty() && request.until.is_none()))
    {
        return None;
    }
    Some(request)
}

pub fn valid_datetime_filters(filters: &SequenceFilters) -> bool {
    (filters.from.trim().is_empty() || valid_local_datetime(&filters.from))
        && (filters.to.trim().is_empty() || valid_local_datetime(&filters.to))
}

/// The components of a `datetime-local` value, shared by validation and
/// conversion so the two can never disagree about what is accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LocalDateTime {
    year: u32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    millisecond: u32,
}

/// Builds the instant from the parsed components instead of reparsing the raw
/// string, so validation and conversion accept exactly the same values and
/// `Date` interprets every field as local time like `datetime-local` does.
#[cfg(target_arch = "wasm32")]
pub fn local_datetime_to_utc(value: &str) -> Option<String> {
    let local = parse_local_datetime(value)?;
    let date = js_sys::Date::new_with_year_month_day_hr_min_sec_milli(
        local.year,
        (local.month - 1) as i32,
        local.day as i32,
        local.hour as i32,
        local.minute as i32,
        local.second as i32,
        local.millisecond as i32,
    );
    date.set_full_year(local.year);
    (date.get_time().is_finite())
        .then(|| date.to_iso_string().as_string())
        .flatten()
}

/// Non-wasm builds have no browser timezone; the native conversion treats the
/// local value as UTC so the same parser drives tests and the wasm build.
#[cfg(not(target_arch = "wasm32"))]
pub fn local_datetime_to_utc(value: &str) -> Option<String> {
    let local = parse_local_datetime(value)?;
    let days = days_from_civil(local.year as i64, local.month, local.day);
    let seconds = days * 86_400
        + i64::from(local.hour) * 3_600
        + i64::from(local.minute) * 60
        + i64::from(local.second);
    let (year, month, day, hour, minute, second) = civil_from_unix(seconds)?;
    Some(format!(
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{:03}Z",
        local.millisecond
    ))
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`), used by the native conversion.
#[cfg(not(target_arch = "wasm32"))]
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month = i64::from(month);
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(not(target_arch = "wasm32"))]
fn civil_from_unix(seconds: i64) -> Option<(i64, u32, u32, u32, u32, u32)> {
    let days = seconds.div_euclid(86_400);
    let seconds_of_day = seconds.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    let year = year + i64::from(month <= 2);
    Some((
        year,
        month as u32,
        day as u32,
        (seconds_of_day / 3_600) as u32,
        ((seconds_of_day % 3_600) / 60) as u32,
        (seconds_of_day % 60) as u32,
    ))
}

fn valid_local_datetime(value: &str) -> bool {
    parse_local_datetime(value).is_some()
}

fn parse_local_datetime(value: &str) -> Option<LocalDateTime> {
    let (date, time) = value.split_once('T')?;
    let mut date_parts = date.split('-');
    let (Some(year), Some(month), Some(day), None) = (
        date_parts.next(),
        date_parts.next(),
        date_parts.next(),
        date_parts.next(),
    ) else {
        return None;
    };
    let numeric = |part: &str, width: usize| {
        part.len() == width && part.bytes().all(|byte| byte.is_ascii_digit())
    };
    if !numeric(year, 4) || !numeric(month, 2) || !numeric(day, 2) {
        return None;
    }
    let year = year.parse::<u32>().ok()?;
    let month = month.parse::<u32>().ok()?;
    let day = day.parse::<u32>().ok()?;
    // `datetime-local` carries four-digit years; year 0000 has no meaningful
    // browser-local instant and is rejected rather than silently reinterpreted.
    if !(1..=9_999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=days_in_month(year, month)).contains(&day)
    {
        return None;
    }
    let (time, fraction) = match time.split_once('.') {
        Some((time, fraction)) => (time, Some(fraction)),
        None => (time, None),
    };
    let time_parts = time.split(':').collect::<Vec<_>>();
    if !(2..=3).contains(&time_parts.len())
        || !time_parts.iter().all(|part| numeric(part, 2))
        // A fractional second is only meaningful once seconds are present.
        || (fraction.is_some() && time_parts.len() != 3)
    {
        return None;
    }
    let hour = time_parts[0].parse::<u32>().ok()?;
    let minute = time_parts[1].parse::<u32>().ok()?;
    let second = match time_parts.get(2) {
        Some(part) => part.parse::<u32>().ok()?,
        None => 0,
    };
    if hour >= 24 || minute >= 60 || second >= 60 {
        return None;
    }
    let millisecond = match fraction {
        // Millisecond precision is what `Date` keeps; extra digits are truncated
        // rather than rejected, matching the input's own precision rules.
        Some(fraction)
            if !fraction.is_empty()
                && fraction.len() <= 9
                && fraction.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            let mut padded = fraction.to_owned();
            while padded.len() < 3 {
                padded.push('0');
            }
            padded[..3].parse::<u32>().ok()?
        }
        Some(_) => return None,
        None => 0,
    };
    Some(LocalDateTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
        millisecond,
    })
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 400 == 0 || (year % 4 == 0 && year % 100 != 0) => 29,
        2 => 28,
        _ => 0,
    }
}

pub fn focus_request(item_id: String) -> SequenceRequest {
    SequenceRequest {
        item_id: Some(item_id),
        ..SequenceRequest::default()
    }
}

pub fn timeline_request(cursor: Option<String>) -> SequenceRequest {
    SequenceRequest {
        cursor,
        limit: Some(TIMELINE_CARD_ITEMS),
        include_deleted: Some(false),
        ..SequenceRequest::default()
    }
}

pub fn timeline_item_ids(items: &KnowledgeSequenceResponse) -> Vec<String> {
    items.items.iter().map(|item| item.id.clone()).collect()
}

pub fn initial_work(_url: &ExplorerUrl) -> Vec<Work> {
    vec![Work::Instances]
}

pub fn navigation_work(controller: &Controller) -> Vec<Work> {
    let Some(key) = controller.selected_instance().map(str::to_owned) else {
        return Vec::new();
    };
    let mut work = vec![
        Work::Graph { key: key.clone(), cursor: None },
        Work::Tree {
            key: key.clone(),
            parent_id: None,
            cursor: None,
            request: TreeRequest::default(),
        },
    ];
    if let Some(page_id) = &controller.url.page {
        work.push(Work::Page {
            key,
            page_id: page_id.clone(),
            request: PageRequest::default(),
        });
    }
    work
}

pub fn page_work(controller: &mut Controller) -> Vec<TicketedWork> {
    let Some(key) = controller.selected_instance().map(str::to_owned) else {
        return Vec::new();
    };
    let Some(page_id) = controller.url.page.clone() else {
        return Vec::new();
    };
    let generation = controller.generation;
    let sequence = {
        let Some(view) = controller.page.data.as_ref() else {
            return Vec::new();
        };
        if view.page.id != page_id || controller.url.effective_view() != ExplorerView::Page {
            return Vec::new();
        }
        view.sequence
            .as_ref()
            .map(|sequence| sequence.order_by == SequenceOrder::Position)
    };
    let mut work = Vec::new();
    if controller.activity.needs_load(generation) {
        if let Some(ticketed) = controller.enqueue(Work::Activity {
            key: key.clone(),
            request: ActivityRequest {
                page_id: Some(page_id.clone()),
                ..ActivityRequest::default()
            },
        }) {
            work.push(ticketed);
        }
    }
    if controller.page_links.needs_load(generation) {
        if let Some(ticketed) = controller.enqueue(Work::PageLinks {
            key: key.clone(),
            page_id: page_id.clone(),
        }) {
            work.push(ticketed);
        }
    }
    if let Some(position) = sequence {
        work.extend(reanchor_sequence(controller, position));
        let reload = controller.sequence.reload_index(generation);
        let cursor = match reload {
            Some(index) => controller
                .sequence
                .cursor_for(index)
                .map(|cursor| (index, cursor)),
            None if controller.sequence.pages.is_empty() => Some((0, None)),
            None => None,
        };
        if let Some((index, cursor)) = cursor {
            let Some(request) = sequence_request(&controller.filters, cursor, position) else {
                return work;
            };
            if let Some(ticketed) = controller.enqueue(Work::Sequence {
                key: key.clone(),
                page_id: page_id.clone(),
                index,
                request,
            }) {
                work.push(ticketed);
            }
        }
    }
    work.extend(linked_page_work(controller));
    work.extend(focused_item_work(controller));
    work
}

pub fn set_search_query(controller: &mut Controller, query: &str) -> Option<TicketedWork> {
    let trimmed = query.trim();
    if trimmed.chars().count() < MIN_SEARCH_LENGTH {
        let previous = Work::Search {
            key: controller
                .selected_instance()
                .unwrap_or_default()
                .to_owned(),
            query: controller.search_query.clone(),
        }
        .ticket_key();
        controller.next_ticket(&previous);
        controller.search = Remote::default();
        controller.search_query.clear();
        return None;
    }
    controller.search_query = query.to_owned();
    let key = controller.selected_instance()?.to_owned();
    controller.enqueue(Work::Search {
        key,
        query: query.to_owned(),
    })
}

pub fn toggle_tree(controller: &mut Controller, page_id: &str) -> Option<TicketedWork> {
    if !controller.tree.toggle(page_id.to_owned()) {
        return None;
    }
    let key = controller.selected_instance()?.to_owned();
    controller.enqueue(Work::Tree {
        key,
        parent_id: Some(page_id.to_owned()),
        cursor: None,
        request: TreeRequest {
            parent_id: Some(page_id.to_owned()),
            ..TreeRequest::default()
        },
    })
}

pub fn more_tree(controller: &mut Controller, parent_id: Option<&str>) -> Option<TicketedWork> {
    let level = controller.tree.levels.get(&parent_id.map(str::to_owned))?;
    let cursor = level.next_cursor.clone()?;
    let key = controller.selected_instance()?.to_owned();
    controller.enqueue(Work::Tree {
        key,
        parent_id: parent_id.map(str::to_owned),
        cursor: Some(cursor.clone()),
        request: TreeRequest {
            parent_id: parent_id.map(str::to_owned),
            cursor: Some(cursor),
            ..TreeRequest::default()
        },
    })
}

pub fn more_notes(controller: &mut Controller) -> Option<TicketedWork> {
    let page = controller.page.data.as_ref()?;
    let cursor = page.notes_next_cursor.clone()?;
    let page_id = controller.url.page.clone()?;
    let key = controller.selected_instance()?.to_owned();
    controller.enqueue(Work::MoreNotes {
        key,
        page_id,
        request: PageRequest {
            note_cursor: Some(cursor),
            ..PageRequest::default()
        },
    })
}

pub fn apply_filters(controller: &mut Controller, position: bool) -> Option<TicketedWork> {
    if !position && !valid_datetime_filters(&controller.filters) {
        return None;
    }
    let key = controller.selected_instance()?.to_owned();
    let page_id = controller.url.page.clone()?;
    controller.invalidate_sequence(&key, &page_id);
    controller.sequence.clear();
    controller.sequence.pages.push(Remote::default());
    let request = sequence_request(&controller.filters, None, position)?;
    controller.enqueue(Work::Sequence {
        key,
        page_id,
        index: 0,
        request,
    })
}

pub fn retry_sequence_page(controller: &mut Controller, position: bool) -> Option<TicketedWork> {
    let index = controller.sequence.failed_page_index()?;
    let cursor = controller.sequence.cursor_for(index)?;
    let key = controller.selected_instance()?.to_owned();
    let page_id = controller.url.page.clone()?;
    let request = sequence_request(&controller.filters, cursor, position)?;
    controller.enqueue(Work::Sequence {
        key,
        page_id,
        index,
        request,
    })
}

pub fn more_sequence(controller: &mut Controller, position: bool) -> Option<TicketedWork> {
    // Never enqueue the same index twice: a second click would bump the ticket
    // and orphan the request already in flight.
    if controller.sequence.loading() {
        return None;
    }
    let cursor = controller.sequence.next_cursor()?;
    let index = controller
        .sequence
        .pages
        .iter()
        .position(|page| page.data.is_none())
        .unwrap_or(controller.sequence.pages.len());
    let key = controller.selected_instance()?.to_owned();
    let page_id = controller.url.page.clone()?;
    // Validate the filters and build the request before touching any state, so
    // an invalid datetime-local filter cannot discard already-loaded pages.
    let request = sequence_request(&controller.filters, Some(cursor.clone()), position)?;
    if index + 1 < controller.sequence.pages.len() {
        for page_index in index + 1..controller.sequence.pages.len() {
            controller.next_ticket(&sequence_ticket_key(&key, &page_id, page_index));
        }
        controller.sequence.pages.truncate(index + 1);
        controller
            .sequence
            .cursors
            .truncate(index.min(controller.sequence.cursors.len()));
    }
    let ticketed = controller.enqueue(Work::Sequence {
        key,
        page_id,
        index,
        request,
    })?;
    controller.sequence.cursors.push(cursor);
    Some(ticketed)
}

pub fn focus_item(controller: &mut Controller, item_id: &str) -> Option<TicketedWork> {
    let key = controller.selected_instance()?.to_owned();
    let page_id = controller.url.page.clone()?;
    let url = ExplorerUrl {
        item: Some(item_id.to_owned()),
        ..controller.url.clone()
    };
    controller.set_url(url);
    controller.enqueue(Work::FocusedItem {
        key,
        page_id,
        item_id: item_id.to_owned(),
    })
}

pub fn clear_focus(controller: &mut Controller) {
    let url = ExplorerUrl {
        item: None,
        ..controller.url.clone()
    };
    controller.set_url(url);
    controller.sequence.focused = Remote::default();
}

pub fn ensure_timeline(controller: &mut Controller) -> Option<TicketedWork> {
    if controller.page.loading {
        return None;
    }
    let page_id = controller.url.page.clone()?;
    let sequence = controller
        .page
        .data
        .as_ref()
        .and_then(|view| view.page.sequence.as_ref())?;
    if controller.page.data.as_ref()?.page.id != page_id
        || sequence.order_by != SequenceOrder::Timeline
    {
        return None;
    }
    if controller.timeline.page_id.as_deref() == Some(page_id.as_str())
        && (controller.timeline.items.data.is_some() || controller.timeline.items.loading)
    {
        return None;
    }
    let key = controller.selected_instance()?.to_owned();
    controller.timeline = TimelineState {
        page_id: Some(page_id.clone()),
        ..TimelineState::default()
    };
    controller.enqueue(Work::TimelineItems {
        key,
        page_id,
        request: timeline_request(None),
        append: false,
    })
}

pub fn timeline_links_work(controller: &mut Controller) -> Option<TicketedWork> {
    let ids = timeline_item_ids(controller.timeline.items.data.as_ref()?);
    let key = controller.selected_instance()?.to_owned();
    let page_id = controller.timeline.page_id.clone()?;
    controller.enqueue(Work::TimelineLinks {
        key,
        page_id,
        item_ids: ids,
    })
}

pub fn link_counts_work(controller: &mut Controller) -> Option<TicketedWork> {
    let key = controller.selected_instance()?.to_owned();
    let ids = controller
        .graph
        .data
        .as_ref()?
        .pages
        .iter()
        .map(|page| page.id.clone())
        .collect::<Vec<_>>();
    let batches = link_count_batches(&ids);
    if batches.is_empty() {
        return None;
    }
    controller.enqueue(Work::LinkCounts { key, batches })
}

pub fn live_message(controller: &mut Controller, key: &str, event: &str) {
    if controller.selected_instance() != Some(key) {
        return;
    }
    controller.live = LiveState::Live;
    controller.live_error = None;
    if event == "connected" {
        return;
    }
    controller.advance_generation();
}

pub fn refresh_work(controller: &Controller) -> Vec<Work> {
    let Some(key) = controller.selected_instance().map(str::to_owned) else {
        return Vec::new();
    };
    let mut work = navigation_work(controller);
    for parent_id in &controller.tree.expanded {
        let level = controller.tree.levels.get(&Some(parent_id.clone()));
        if level.is_some_and(|level| !level.loading) {
            work.push(Work::Tree {
                key: key.clone(),
                parent_id: Some(parent_id.clone()),
                cursor: None,
                request: TreeRequest {
                    parent_id: Some(parent_id.clone()),
                    ..TreeRequest::default()
                },
            });
        }
    }
    let Some(page_id) = controller.url.page.clone() else {
        return work;
    };
    if controller
        .sequence
        .pages
        .first()
        .is_some_and(|page| page.data.is_some() && !page.loading)
    {
        if let Some(request) = sequence_request(&controller.filters, None, true) {
            work.push(Work::Sequence {
                key: key.clone(),
                page_id: page_id.clone(),
                index: 0,
                request,
            });
        }
    }
    if controller.sequence.focused.data.is_some()
        && !controller.sequence.focused.loading
        && let Some(item_id) = controller.url.item.clone()
    {
        work.push(Work::FocusedItem {
            key: key.clone(),
            page_id: page_id.clone(),
            item_id,
        });
    }
    if controller.timeline.page_id.as_deref() == Some(page_id.as_str())
        && controller.timeline.items.data.is_some()
        && !controller.timeline.items.loading
    {
        work.push(Work::TimelineItems {
            key: key.clone(),
            page_id: page_id.clone(),
            request: timeline_request(None),
            append: false,
        });
    }
    if controller.activity.data.is_some() && !controller.activity.loading {
        work.push(Work::Activity {
            key: key.clone(),
            request: ActivityRequest {
                page_id: Some(page_id.clone()),
                ..ActivityRequest::default()
            },
        });
    }
    if controller.page_links.data.is_some() && !controller.page_links.loading {
        work.push(Work::PageLinks {
            key: key.clone(),
            page_id: page_id.clone(),
        });
    }
    for (reference, page) in &controller.linked_pages {
        if page.data.is_some() && !page.loading {
            work.push(Work::LinkedPage {
                key: key.clone(),
                reference: reference.clone(),
                request: PageRequest::default(),
            });
        }
    }
    if controller.show_link_counts
        && controller.graph.data.is_some()
        && controller.link_counts.data.is_some()
        && !controller.link_counts.loading
    {
        work.push(Work::LinkCounts {
            key,
            batches: link_count_batches(
                controller
                    .graph
                    .data
                    .iter()
                    .flat_map(|graph| graph.pages.iter())
                    .map(|page| &page.id),
            ),
        });
    }
    work
}

pub fn live_error(controller: &mut Controller, error: ClientError) {
    controller.live = LiveState::Reconnecting;
    controller.live_error = Some(error);
}

pub fn polling(controller: &mut Controller) {
    controller.live = LiveState::Polling;
}

pub fn visible_error(error: &ClientError) -> String {
    error.to_string()
}

pub fn linked_refs(controller: &Controller) -> Vec<String> {
    let mut refs = Vec::new();
    let mut push = |reference: String| {
        if !refs.contains(&reference) {
            refs.push(reference);
        }
    };
    if let Some(body) = controller
        .page
        .data
        .as_ref()
        .and_then(|view| view.page.body.as_deref())
    {
        for reference in super::refs::body_link_refs(body) {
            push(reference);
        }
    }
    for item in controller.sequence.items().chain(
        controller
            .sequence
            .focused
            .data
            .iter()
            .flat_map(|page| page.items.iter()),
    ) {
        if let Some(body) = item.body.as_deref() {
            for reference in super::refs::body_link_refs(body) {
                push(reference.clone());
                if let Some(at) = reference.rfind('@') {
                    if at > 0 {
                        push(reference[..at].to_owned());
                    }
                }
            }
        }
    }
    refs.into_iter()
        .filter(|reference| {
            reference.contains(':')
                || reference.len() == 26
                    && reference.chars().all(|character| {
                        character.is_ascii_uppercase() || character.is_ascii_digit()
                    })
                || is_uuid(reference)
        })
        .take(super::graph::FOCUS_LINK_CAP * 2)
        .collect()
}

fn is_uuid(reference: &str) -> bool {
    let parts = reference.split('-').collect::<Vec<_>>();
    if parts.len() != 5 {
        return false;
    }
    let lengths = [8, 4, 4, 4, 12];
    parts.iter().zip(lengths).all(|(part, length)| {
        part.len() == length && part.chars().all(|character| character.is_ascii_hexdigit())
    })
}

pub fn linked_page_work(controller: &mut Controller) -> Vec<TicketedWork> {
    let Some(key) = controller.selected_instance().map(str::to_owned) else {
        return Vec::new();
    };
    let mut work = Vec::new();
    for reference in linked_refs(controller) {
        if controller
            .linked_pages
            .get(&reference)
            .is_some_and(|remote| remote.data.is_some() || remote.loading || remote.error.is_some())
        {
            continue;
        }
        if let Some(ticketed) = controller.enqueue(Work::LinkedPage {
            key: key.clone(),
            reference,
            request: PageRequest::default(),
        }) {
            work.push(ticketed);
        }
    }
    work
}

pub fn focused_outside_list(controller: &Controller) -> bool {
    let Some(item_id) = controller.url.item.as_deref() else {
        return false;
    };
    !controller.sequence.items().any(|item| item.id == item_id)
}

pub fn focused_item_work(controller: &mut Controller) -> Option<TicketedWork> {
    if !focused_outside_list(controller)
        || controller.sequence.focused.loading
        || controller.sequence.focused.data.is_some()
        || controller.sequence.focused.error.is_some()
    {
        return None;
    }
    let item_id = controller.url.item.clone()?;
    let key = controller.selected_instance()?.to_owned();
    let page_id = controller.url.page.clone()?;
    controller.enqueue(Work::FocusedItem {
        key,
        page_id,
        item_id,
    })
}

pub fn more_timeline(controller: &mut Controller) -> Option<TicketedWork> {
    if controller.timeline.items.loading {
        return None;
    }
    let cursor = controller
        .timeline
        .items
        .data
        .as_ref()?
        .next_cursor
        .clone()?;
    let key = controller.selected_instance()?.to_owned();
    let page_id = controller.timeline.page_id.clone()?;
    controller.enqueue(Work::TimelineItems {
        key,
        page_id,
        request: timeline_request(Some(cursor)),
        append: true,
    })
}

pub fn reanchor_sequence(controller: &mut Controller, position: bool) -> Vec<TicketedWork> {
    let Some(key) = controller.selected_instance().map(str::to_owned) else {
        return Vec::new();
    };
    let Some(page_id) = controller.url.page.clone() else {
        return Vec::new();
    };
    let mut work = Vec::new();
    for index in 0..controller.sequence.cursors.len() {
        let Some(previous) = controller
            .sequence
            .pages
            .get(index)
            .and_then(|page| page.data.as_ref())
        else {
            break;
        };
        if previous.next_cursor.as_deref() == Some(controller.sequence.cursors[index].as_str()) {
            continue;
        }
        let next_index = index + 1;
        let Some(next_cursor) = previous.next_cursor.clone() else {
            controller.sequence.cursors.truncate(index);
            for page_index in next_index..controller.sequence.pages.len() {
                controller.next_ticket(&sequence_ticket_key(&key, &page_id, page_index));
            }
            controller.sequence.pages.truncate(next_index);
            break;
        };
        if next_index > controller.sequence.pages.len() {
            break;
        }
        // Build and validate the replacement request before mutating anything,
        // so an invalid filter leaves the loaded pages and their tickets alone.
        let Some(request) =
            sequence_request(&controller.filters, Some(next_cursor.clone()), position)
        else {
            break;
        };
        controller.sequence.cursors[index] = next_cursor;
        if next_index < controller.sequence.pages.len() {
            controller.next_ticket(&sequence_ticket_key(&key, &page_id, next_index));
            controller.sequence.pages[next_index] = Remote::default();
        } else {
            controller.sequence.pages.push(Remote::default());
        }
        if let Some(ticketed) = controller.enqueue(Work::Sequence {
            key: key.clone(),
            page_id: page_id.clone(),
            index: next_index,
            request,
        }) {
            work.push(ticketed);
        }
        break;
    }
    work
}

pub fn known_pages(controller: &Controller) -> Vec<KnowledgePage> {
    let mut pages = BTreeMap::new();
    if let Some(graph) = controller.graph.data.as_ref() {
        for page in &graph.pages {
            pages.insert(page.id.clone(), page.clone());
        }
    }
    for level in controller.tree.levels.values() {
        for page in &level.pages {
            pages.insert(page.id.clone(), page.clone());
        }
    }
    if let Some(view) = controller.page.data.as_ref() {
        pages.insert(view.page.id.clone(), view.page.clone());
        for page in &view.ancestors {
            pages.insert(page.id.clone(), page.clone());
        }
        for page in &view.related {
            pages.insert(page.id.clone(), page.clone());
        }
    }
    if let Some(links) = controller.page_links.data.as_ref() {
        for page in &links.pages {
            pages.insert(page.id.clone(), page.clone());
        }
    }
    if let Some(links) = controller.timeline.links.data.as_ref() {
        for page in &links.pages {
            pages.insert(page.id.clone(), page.clone());
        }
    }
    for remote in controller.linked_pages.values() {
        if let Some(view) = remote.data.as_ref() {
            pages.insert(view.page.id.clone(), view.page.clone());
        }
    }
    pages.into_values().collect()
}

pub fn fetched_by_ref(controller: &Controller) -> Vec<(String, String)> {
    controller
        .linked_pages
        .iter()
        .filter_map(|(reference, remote)| {
            remote
                .data
                .as_ref()
                .map(|view| (reference.clone(), view.page.id.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn controller_with_instance() -> Controller {
        let mut controller = Controller::default();
        controller.instances.data = Some(KnowledgeInstances {
            instances: vec![KnowledgeInstance {
                key: "main".to_owned(),
                id: "i1".to_owned(),
            }],
        });
        controller.url.instance = Some("main".to_owned());
        controller
    }

    fn page_view(id: &str) -> KnowledgePageView {
        KnowledgePageView {
            page: KnowledgePage {
                id: id.to_owned(),
                scope_id: id.to_owned(),
                name: format!("Page {id}"),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn sequence_page(
        items: Vec<KnowledgeSequenceItem>,
        next_cursor: Option<String>,
    ) -> KnowledgeSequenceResponse {
        KnowledgeSequenceResponse { items, next_cursor }
    }

    fn item(id: &str) -> KnowledgeSequenceItem {
        KnowledgeSequenceItem {
            id: id.to_owned(),
            title: Some(format!("Item {id}")),
            ..Default::default()
        }
    }

    #[test]
    fn sequence_items_stop_at_first_data_less_page() {
        let mut controller = controller_with_instance();
        controller.sequence.pages = vec![
            Remote {
                data: Some(sequence_page(vec![item("a")], Some("c1".to_owned()))),
                loading: false,
                error: None,
                ..Remote::default()
            },
            Remote::default(),
            Remote {
                data: Some(sequence_page(vec![item("b")], None)),
                loading: false,
                error: None,
                ..Remote::default()
            },
        ];
        let ids = controller
            .sequence
            .items()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, vec!["a"]);
        assert_eq!(controller.sequence.next_cursor().as_deref(), Some("c1"));
    }

    #[test]
    fn sequence_next_cursor_stops_at_first_data_less_page() {
        let mut controller = controller_with_instance();
        controller.sequence.pages = vec![
            Remote {
                data: Some(sequence_page(vec![], Some("c1".to_owned()))),
                loading: false,
                error: None,
                ..Remote::default()
            },
            Remote::default(),
            Remote {
                data: Some(sequence_page(vec![], Some("c2".to_owned()))),
                loading: false,
                error: None,
                ..Remote::default()
            },
        ];
        assert_eq!(controller.sequence.next_cursor().as_deref(), Some("c1"));
    }

    #[test]
    fn sequence_next_cursor_uses_last_of_contiguous_loaded_pages() {
        let mut controller = controller_with_instance();
        controller.sequence.pages = vec![
            Remote {
                data: Some(sequence_page(vec![], Some("c1".to_owned()))),
                loading: false,
                error: None,
                ..Remote::default()
            },
            Remote {
                data: Some(sequence_page(vec![], Some("c2".to_owned()))),
                loading: false,
                error: None,
                ..Remote::default()
            },
        ];
        assert_eq!(controller.sequence.next_cursor().as_deref(), Some("c2"));
    }

    #[test]
    fn stale_ticket_is_rejected() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        let first = controller
            .enqueue(Work::Page {
                key: "main".to_owned(),
                page_id: "p1".to_owned(),
                request: PageRequest::default(),
            })
            .unwrap();
        let second = controller
            .enqueue(Work::Page {
                key: "main".to_owned(),
                page_id: "p1".to_owned(),
                request: PageRequest::default(),
            })
            .unwrap();
        assert!(!controller.is_current(&first));
        assert!(controller.is_current(&second));
    }

    #[test]
    fn generation_change_invalidates_all_tickets() {
        let mut controller = controller_with_instance();
        let ticketed = controller
            .enqueue(Work::Graph {
                cursor: None,
                key: "main".to_owned(),
            })
            .unwrap();
        assert!(controller.is_current(&ticketed));
        controller.generation += 1;
        assert!(!controller.is_current(&ticketed));
    }

    #[test]
    fn tree_append_extends_existing_pages() {
        let mut controller = controller_with_instance();
        let ticketed = controller
            .enqueue(Work::Tree {
                key: "main".to_owned(),
                parent_id: None,
                cursor: None,
                request: TreeRequest::default(),
            })
            .unwrap();
        controller.apply(
            &ticketed,
            WorkResult::Tree {
                parent_id: None,
                cursor: None,
                result: Ok(KnowledgeTreeChildren {
                    pages: vec![KnowledgePage {
                        id: "p1".to_owned(),
                        ..Default::default()
                    }],
                    next_cursor: Some("c1".to_owned()),
                    truncated: false,
                }),
            },
        );
        let ticketed = controller
            .enqueue(Work::Tree {
                key: "main".to_owned(),
                parent_id: None,
                cursor: Some("c1".to_owned()),
                request: TreeRequest {
                    cursor: Some("c1".to_owned()),
                    ..Default::default()
                },
            })
            .unwrap();
        controller.apply(
            &ticketed,
            WorkResult::Tree {
                parent_id: None,
                cursor: Some("c1".to_owned()),
                result: Ok(KnowledgeTreeChildren {
                    pages: vec![KnowledgePage {
                        id: "p2".to_owned(),
                        ..Default::default()
                    }],
                    next_cursor: None,
                    truncated: false,
                }),
            },
        );
        let level = controller.tree.levels.get(&None).unwrap();
        assert_eq!(level.pages.len(), 2);
        assert_eq!(level.pages[0].id, "p1");
        assert_eq!(level.pages[1].id, "p2");
        assert_eq!(level.next_cursor, None);
    }

    #[test]
    fn more_notes_appends_and_updates_cursor() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.page.data = Some(KnowledgePageView {
            page: KnowledgePage {
                id: "p1".to_owned(),
                ..Default::default()
            },
            notes: vec![KnowledgeNote {
                id: "n1".to_owned(),
                ..Default::default()
            }],
            notes_next_cursor: Some("nc1".to_owned()),
            ..Default::default()
        });
        let ticketed = more_notes(&mut controller).unwrap();
        controller.apply(
            &ticketed,
            WorkResult::MoreNotes(Ok(KnowledgePageView {
                page: KnowledgePage {
                    id: "p1".to_owned(),
                    ..Default::default()
                },
                notes: vec![KnowledgeNote {
                    id: "n2".to_owned(),
                    ..Default::default()
                }],
                notes_next_cursor: None,
                ..Default::default()
            })),
        );
        let view = controller.page.data.as_ref().unwrap();
        assert_eq!(view.notes.len(), 2);
        assert_eq!(view.notes_next_cursor, None);
    }

    #[test]
    fn timeline_append_merges_items() {
        let mut controller = controller_with_instance();
        controller.timeline.page_id = Some("p1".to_owned());
        controller.timeline.items.data =
            Some(sequence_page(vec![item("a")], Some("c1".to_owned())));
        let ticketed = controller
            .enqueue(Work::TimelineItems {
                key: "main".to_owned(),
                page_id: "p1".to_owned(),
                request: timeline_request(Some("c1".to_owned())),
                append: true,
            })
            .unwrap();
        controller.apply(
            &ticketed,
            WorkResult::TimelineItems {
                append: true,
                result: Ok(sequence_page(vec![item("b")], None)),
            },
        );
        let data = controller.timeline.items.data.as_ref().unwrap();
        assert_eq!(data.items.len(), 2);
        assert_eq!(data.next_cursor, None);
    }

    #[test]
    fn link_count_batches_are_sorted_deduped_and_capped() {
        let ids = (0..450)
            .map(|index| format!("p{index:03}"))
            .collect::<Vec<_>>();
        let mut shuffled = ids.clone();
        shuffled.reverse();
        shuffled.push(ids[0].clone());
        let batches = link_count_batches(&shuffled);
        assert_eq!(batches.len(), 3);
        assert_eq!(batches[0].len(), LINK_COUNT_BATCH);
        assert_eq!(batches[2].len(), 50);
        assert_eq!(batches[0][0], "p000");
    }

    #[test]
    fn sequence_request_maps_filters_to_wire_params() {
        let filters = SequenceFilters {
            query: "deploy".to_owned(),
            from: "2027-01-01T10:00".to_owned(),
            to: "2027-01-02T10:00".to_owned(),
            reversed: true,
            type_filter: TypeFilter::Type("deploy".to_owned()),
        };
        let request = sequence_request(&filters, Some("cursor1".to_owned()), false).unwrap();
        assert_eq!(request.q.as_deref(), Some("deploy"));
        assert_eq!(
            request.since.as_deref(),
            local_datetime_to_utc(&filters.from).as_deref()
        );
        assert_eq!(
            request.until.as_deref(),
            local_datetime_to_utc(&filters.to).as_deref()
        );
        assert_eq!(request.order.as_deref(), Some("asc"));
        assert_eq!(request.types, vec!["deploy".to_owned()]);
        assert_eq!(request.cursor.as_deref(), Some("cursor1"));
    }

    #[test]
    fn position_sequence_ignores_date_filters() {
        let filters = SequenceFilters {
            from: "2027-01-01T10:00".to_owned(),
            to: "2027-01-02T10:00".to_owned(),
            reversed: true,
            ..Default::default()
        };
        let request = sequence_request(&filters, None, true).unwrap();
        assert_eq!(request.since, None);
        assert_eq!(request.until, None);
        assert_eq!(request.order.as_deref(), Some("desc"));
    }

    #[test]
    fn untyped_filter_sets_untyped_flag() {
        let filters = SequenceFilters {
            type_filter: TypeFilter::Untyped,
            ..Default::default()
        };
        let request = sequence_request(&filters, None, false).unwrap();
        assert!(request.untyped);
        assert!(request.types.is_empty());
    }

    #[test]
    fn focus_item_updates_url_and_enqueues_fetch() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        let ticketed = focus_item(&mut controller, "item1").unwrap();
        assert_eq!(controller.url.item.as_deref(), Some("item1"));
        assert!(matches!(ticketed.work, Work::FocusedItem { .. }));
    }

    #[test]
    fn clear_focus_resets_url_and_focused_remote() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.url.item = Some("item1".to_owned());
        controller.sequence.focused.data = Some(sequence_page(vec![item("item1")], None));
        clear_focus(&mut controller);
        assert_eq!(controller.url.item, None);
        assert!(controller.sequence.focused.data.is_none());
    }

    #[test]
    fn focused_outside_list_detects_missing_item() {
        let mut controller = controller_with_instance();
        controller.url.item = Some("missing".to_owned());
        controller.sequence.pages = vec![Remote {
            data: Some(sequence_page(vec![item("present")], None)),
            loading: false,
            error: None,
            ..Remote::default()
        }];
        assert!(focused_outside_list(&controller));
        controller.url.item = Some("present".to_owned());
        assert!(!focused_outside_list(&controller));
    }

    #[test]
    fn linked_refs_extracts_addresses_and_item_refs() {
        let mut controller = controller_with_instance();
        controller.page.data = Some(KnowledgePageView {
            page: KnowledgePage {
                id: "p1".to_owned(),
                body: Some("See [[site:docs#intro]] and [[01ARZ3NDEKTSV4RRFFQ69G5FAV]]".to_owned()),
                ..Default::default()
            },
            ..Default::default()
        });
        let refs = linked_refs(&controller);
        assert!(refs.contains(&"site:docs#intro".to_owned()));
        assert!(refs.contains(&"01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned()));
    }

    #[test]
    fn linked_refs_splits_item_reference_into_page_ref() {
        let mut controller = controller_with_instance();
        controller.sequence.pages = vec![Remote {
            data: Some(sequence_page(
                vec![KnowledgeSequenceItem {
                    id: "i1".to_owned(),
                    body: Some("See [[site:docs#intro@item1]]".to_owned()),
                    ..Default::default()
                }],
                None,
            )),
            loading: false,
            error: None,
            ..Remote::default()
        }];
        let refs = linked_refs(&controller);
        assert!(refs.contains(&"site:docs#intro@item1".to_owned()));
        assert!(refs.contains(&"site:docs#intro".to_owned()));
    }

    #[test]
    fn linked_page_work_skips_already_loaded() {
        let mut controller = controller_with_instance();
        controller.page.data = Some(KnowledgePageView {
            page: KnowledgePage {
                id: "p1".to_owned(),
                body: Some("See [[site:docs#intro]]".to_owned()),
                ..Default::default()
            },
            ..Default::default()
        });
        let first = linked_page_work(&mut controller);
        assert_eq!(first.len(), 1);
        for ticketed in &first {
            controller.apply(
                ticketed,
                WorkResult::LinkedPage {
                    reference: "site:docs#intro".to_owned(),
                    result: Ok(page_view("p2")),
                },
            );
        }
        let second = linked_page_work(&mut controller);
        assert!(second.is_empty());
    }

    #[test]
    fn known_pages_dedupes_across_sources() {
        let mut controller = controller_with_instance();
        let page = KnowledgePage {
            id: "p1".to_owned(),
            name: "Page".to_owned(),
            ..Default::default()
        };
        controller.graph.data = Some(KnowledgeGraph {
            pages: vec![page.clone()],
            ..Default::default()
        });
        controller.page.data = Some(KnowledgePageView {
            page: page.clone(),
            ..Default::default()
        });
        let pages = known_pages(&controller);
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].id, "p1");
    }

    #[test]
    fn fetched_by_ref_maps_reference_to_page_id() {
        let mut controller = controller_with_instance();
        controller.linked_pages.insert(
            "site:docs".to_owned(),
            Remote {
                data: Some(page_view("p2")),
                loading: false,
                error: None,
                ..Remote::default()
            },
        );
        let fetched = fetched_by_ref(&controller);
        assert_eq!(fetched, vec![("site:docs".to_owned(), "p2".to_owned())]);
    }

    #[test]
    fn live_message_ignores_other_instances() {
        let mut controller = controller_with_instance();
        controller.live = LiveState::Connecting;
        live_message(&mut controller, "other", "change");
        assert_eq!(controller.live, LiveState::Connecting);
        assert_eq!(controller.generation, 0);
    }

    #[test]
    fn live_message_connected_does_not_bump_generation() {
        let mut controller = controller_with_instance();
        live_message(&mut controller, "main", "connected");
        assert_eq!(controller.live, LiveState::Live);
        assert_eq!(controller.generation, 0);
    }

    #[test]
    fn live_message_change_bumps_generation() {
        let mut controller = controller_with_instance();
        live_message(&mut controller, "main", "change");
        assert_eq!(controller.live, LiveState::Live);
        assert_eq!(controller.generation, 1);
    }

    #[test]
    fn select_page_pushes_focus_history() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.select_page("p2", None);
        assert_eq!(controller.focus_history, vec!["p1".to_owned()]);
        assert_eq!(controller.url.page.as_deref(), Some("p2"));
    }

    #[test]
    fn back_pops_focus_history() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.select_page("p2", None);
        assert!(controller.back());
        assert_eq!(controller.url.page.as_deref(), Some("p1"));
        assert!(controller.focus_history.is_empty());
        assert!(!controller.back());
    }

    #[test]
    fn focus_history_is_capped() {
        let mut controller = controller_with_instance();
        for index in 0..60 {
            controller.url.page = Some(format!("p{index}"));
            controller.select_page(&format!("p{}", index + 1), None);
        }
        assert_eq!(controller.focus_history.len(), FOCUS_HISTORY_CAP);
    }

    #[test]
    fn set_url_clears_page_state_on_page_change() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.page.data = Some(page_view("p1"));
        controller.sequence.pages = vec![Remote {
            data: Some(sequence_page(vec![item("a")], None)),
            loading: false,
            error: None,
            ..Remote::default()
        }];
        controller.set_url(ExplorerUrl {
            instance: Some("main".to_owned()),
            page: Some("p2".to_owned()),
            item: None,
            view: Some(ExplorerView::Page),
        });
        assert!(controller.page.data.is_none());
        assert!(controller.sequence.pages.is_empty());
    }

    #[test]
    fn set_url_clears_all_state_on_instance_change() {
        let mut controller = controller_with_instance();
        controller.graph.data = Some(KnowledgeGraph::default());
        controller.page.data = Some(page_view("p1"));
        controller.select_instance("other");
        assert!(controller.graph.data.is_none());
        assert!(controller.page.data.is_none());
        assert!(controller.tree.levels.is_empty());
        assert!(controller.focus_history.is_empty());
    }

    #[test]
    fn apply_rejects_mismatched_result_kind() {
        let mut controller = controller_with_instance();
        let ticketed = controller
            .enqueue(Work::Graph {
                cursor: None,
                key: "main".to_owned(),
            })
            .unwrap();
        let applied = controller.apply(
            &ticketed,
            WorkResult::Instances(Ok(KnowledgeInstances::default())),
        );
        assert!(!applied);
    }

    #[test]
    fn ensure_timeline_requires_a_loaded_timeline_page() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        assert!(ensure_timeline(&mut controller).is_none());
        controller.page.data = Some(KnowledgePageView {
            page: KnowledgePage {
                id: "p1".to_owned(),
                sequence: Some(PageSequence {
                    order_by: SequenceOrder::Timeline,
                    item_count: None,
                }),
                ..Default::default()
            },
            ..Default::default()
        });
        let first = ensure_timeline(&mut controller);
        assert!(first.is_some());
        controller.timeline.items.data = Some(sequence_page(vec![], None));
        let second = ensure_timeline(&mut controller);
        assert!(second.is_none());
    }

    #[test]
    fn more_timeline_appends_with_cursor() {
        let mut controller = controller_with_instance();
        controller.timeline.page_id = Some("p1".to_owned());
        controller.timeline.items.data =
            Some(sequence_page(vec![item("a")], Some("c1".to_owned())));
        let ticketed = more_timeline(&mut controller).unwrap();
        match &ticketed.work {
            Work::TimelineItems {
                append, request, ..
            } => {
                assert!(*append);
                assert_eq!(request.cursor.as_deref(), Some("c1"));
                assert_eq!(request.limit, Some(TIMELINE_CARD_ITEMS));
            }
            other => panic!("unexpected work: {other:?}"),
        }
    }

    #[test]
    fn toggle_tree_collapse_removes_level() {
        let mut controller = controller_with_instance();
        controller
            .tree
            .levels
            .insert(Some("p1".to_owned()), TreeLevel::default());
        controller.tree.expanded.insert("p1".to_owned());
        let result = toggle_tree(&mut controller, "p1");
        assert!(result.is_none());
        assert!(!controller.tree.expanded.contains("p1"));
        assert!(!controller.tree.levels.contains_key(&Some("p1".to_owned())));
    }

    #[test]
    fn reanchor_sequence_truncates_when_cursor_disappears() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.sequence.pages = vec![
            Remote {
                data: Some(sequence_page(vec![item("a")], None)),
                loading: false,
                error: None,
                ..Remote::default()
            },
            Remote {
                data: Some(sequence_page(vec![item("b")], None)),
                loading: false,
                error: None,
                ..Remote::default()
            },
        ];
        controller.sequence.cursors = vec!["old-cursor".to_owned()];
        let work = reanchor_sequence(&mut controller, false);
        assert!(work.is_empty());
        assert_eq!(controller.sequence.pages.len(), 1);
        assert!(controller.sequence.cursors.is_empty());
    }

    #[test]
    fn more_sequence_fills_first_unloaded_page() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.sequence.pages = vec![
            Remote {
                data: Some(sequence_page(vec![item("a")], Some("c1".to_owned()))),
                ..Remote::default()
            },
            Remote {
                error: Some(ClientError::Failed("failed".to_owned())),
                ..Remote::default()
            },
            Remote {
                data: Some(sequence_page(vec![item("stale")], None)),
                ..Remote::default()
            },
        ];
        let work = more_sequence(&mut controller, false).unwrap();
        let Work::Sequence { index, request, .. } = work.work else {
            unreachable!()
        };
        assert_eq!(index, 1);
        assert_eq!(request.cursor.as_deref(), Some("c1"));
        assert_eq!(controller.sequence.pages.len(), 2);
    }

    #[test]
    fn reanchor_replaces_existing_page_and_rejects_its_old_ticket() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.sequence.pages = vec![
            Remote {
                data: Some(sequence_page(
                    vec![item("a")],
                    Some("new-cursor".to_owned()),
                )),
                ..Remote::default()
            },
            Remote {
                data: Some(sequence_page(vec![item("stale")], None)),
                ..Remote::default()
            },
        ];
        controller.sequence.cursors = vec!["old-cursor".to_owned()];
        let old = controller
            .enqueue(Work::Sequence {
                key: "main".to_owned(),
                page_id: "p1".to_owned(),
                index: 1,
                request: SequenceRequest {
                    cursor: Some("old-cursor".to_owned()),
                    ..SequenceRequest::default()
                },
            })
            .unwrap();
        let work = reanchor_sequence(&mut controller, false);
        assert_eq!(work.len(), 1);
        assert!(!controller.is_current(&old));
        assert!(controller.is_current(&work[0]));
        assert!(controller.sequence.pages[1].data.is_none());
        let Work::Sequence { request, index, .. } = &work[0].work else {
            unreachable!()
        };
        assert_eq!(*index, 1);
        assert_eq!(request.cursor.as_deref(), Some("new-cursor"));
    }

    #[test]
    fn invalid_datetime_filter_preserves_pages_and_sends_no_request() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.filters.from = "invalid".to_owned();
        controller.sequence.pages.push(Remote {
            data: Some(sequence_page(vec![item("a")], None)),
            ..Remote::default()
        });
        assert!(apply_filters(&mut controller, false).is_none());
        assert_eq!(controller.sequence.pages.len(), 1);
        assert!(controller.sequence.pages[0].data.is_some());
    }

    #[test]
    fn changing_filters_invalidates_old_sequence_tickets() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        let ticketed = controller
            .enqueue(Work::Sequence {
                key: "main".to_owned(),
                page_id: "p1".to_owned(),
                index: 0,
                request: SequenceRequest::default(),
            })
            .unwrap();
        apply_filters(&mut controller, false);
        assert!(!controller.is_current(&ticketed));
    }

    #[test]
    fn search_query_below_minimum_clears_results() {
        let mut controller = controller_with_instance();
        controller.search.data = Some(KnowledgeSearchResults::default());
        controller.search_query = "ab".to_owned();
        let result = set_search_query(&mut controller, "a");
        assert!(result.is_none());
        assert!(controller.search.data.is_none());
        assert!(controller.search_query.is_empty());
    }

    #[test]
    fn page_work_retries_failed_sequence_and_stale_activity() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.url.view = Some(ExplorerView::Page);
        controller.page.data = Some(KnowledgePageView {
            page: KnowledgePage {
                id: "p1".to_owned(),
                sequence: Some(PageSequence {
                    order_by: SequenceOrder::Position,
                    item_count: None,
                }),
                ..Default::default()
            },
            sequence: Some(PageSequenceInfo {
                order_by: SequenceOrder::Position,
                item_schema: None,
            }),
            ..Default::default()
        });
        controller.sequence.pages.push(Remote {
            error: Some(ClientError::Failed("failed".to_owned())),
            ..Remote::default()
        });
        controller.activity = Remote {
            loading: true,
            generation: controller.generation.wrapping_sub(1),
            error: Some(ClientError::Failed("failed".to_owned())),
            data: None,
        };
        let work = page_work(&mut controller);
        assert!(
            work.iter()
                .any(|ticketed| matches!(ticketed.work, Work::Sequence { index: 0, .. }))
        );
        assert!(
            work.iter()
                .any(|ticketed| matches!(ticketed.work, Work::Activity { .. }))
        );
    }

    #[test]
    fn page_work_waits_for_page_order_before_loading_items() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.url.view = Some(ExplorerView::Page);
        assert!(page_work(&mut controller).is_empty());
        controller.page.data = Some(KnowledgePageView {
            page: KnowledgePage {
                id: "p1".to_owned(),
                sequence: Some(PageSequence {
                    order_by: SequenceOrder::Position,
                    item_count: None,
                }),
                ..Default::default()
            },
            sequence: Some(PageSequenceInfo {
                order_by: SequenceOrder::Position,
                item_schema: None,
            }),
            ..Default::default()
        });
        let work = page_work(&mut controller);
        let sequence = work
            .iter()
            .find(|ticketed| matches!(ticketed.work, Work::Sequence { .. }))
            .unwrap();
        let Work::Sequence { request, .. } = &sequence.work else {
            unreachable!()
        };
        assert_eq!(request.order, None);
        assert!(
            work.iter()
                .any(|ticketed| matches!(ticketed.work, Work::Activity { .. }))
        );
        assert!(
            work.iter()
                .any(|ticketed| matches!(ticketed.work, Work::PageLinks { .. }))
        );
    }

    #[test]
    fn local_datetime_values_are_validated_before_conversion() {
        assert!(valid_local_datetime("2027-01-01T12:30"));
        assert!(valid_local_datetime("2027-01-01T12:30:45"));
        assert!(!valid_local_datetime("2027-01-01T12:30:45:00"));
        assert!(!valid_local_datetime("2027-02-29T12:30"));
        assert!(!valid_local_datetime("2027-01-01T24:00"));
        assert!(!valid_local_datetime("invalid"));
        assert_eq!(local_datetime_to_utc("invalid"), None);
        assert_eq!(local_datetime_to_utc("2027-01-01T12:30:45:00"), None);
        // Validation and conversion share one parser, so they agree on every value.
        for value in [
            "2027-01-01T12:30",
            "2027-01-01T12:30:45",
            "2027-01-01T12:30:45.5",
            "2027-01-01T12:30:45.123",
            "2027-01-01T12:30:45.123456",
            "0000-01-01T12:30",
            "9999-12-31T23:59:59.999",
            "2027-01-01T12:30.123",
            "2027-01-01T12:30:45.",
            "2027-01-01T12:30:45.abc",
            "2027-01-01T12:30:45.1234567890",
        ] {
            assert_eq!(
                valid_local_datetime(value),
                local_datetime_to_utc(value).is_some(),
                "validation and conversion disagree on {value:?}"
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn local_datetime_accepts_fractional_seconds_and_rejects_year_zero() {
        assert!(valid_local_datetime("2027-01-01T12:30:45.5"));
        assert!(valid_local_datetime("2027-01-01T12:30:45.123"));
        assert!(!valid_local_datetime("0000-01-01T12:30"));
        assert!(!valid_local_datetime("2027-01-01T12:30.123"));
        assert_eq!(
            local_datetime_to_utc("2027-01-01T12:30").as_deref(),
            Some("2027-01-01T12:30:00.000Z")
        );
        assert_eq!(
            local_datetime_to_utc("2027-01-01T12:30:45.5").as_deref(),
            Some("2027-01-01T12:30:45.500Z")
        );
        assert_eq!(
            local_datetime_to_utc("2027-01-01T12:30:45.123456").as_deref(),
            Some("2027-01-01T12:30:45.123Z")
        );
        assert_eq!(
            local_datetime_to_utc("0001-01-01T00:00").as_deref(),
            Some("0001-01-01T00:00:00.000Z")
        );
        assert_eq!(
            local_datetime_to_utc("1970-01-01T00:00").as_deref(),
            Some("1970-01-01T00:00:00.000Z")
        );
        assert_eq!(
            local_datetime_to_utc("2000-02-29T23:59:59.999").as_deref(),
            Some("2000-02-29T23:59:59.999Z")
        );
        assert_eq!(local_datetime_to_utc("0000-01-01T00:00"), None);
    }

    #[test]
    fn failed_remote_drops_stale_data_and_becomes_reloadable() {
        let mut remote = Remote {
            data: Some(sequence_page(vec![item("stale")], Some("c1".to_owned()))),
            loading: true,
            generation: 3,
            ..Remote::default()
        };
        remote.finish(Err(ClientError::Failed("failed".to_owned())));
        assert!(remote.data.is_none());
        assert!(remote.error.is_some());
        assert!(!remote.loading);
        assert!(remote.needs_load(3));
    }

    #[test]
    fn sequence_loading_covers_pages_beyond_the_first() {
        let mut controller = controller_with_instance();
        controller.sequence.pages = vec![
            Remote {
                data: Some(sequence_page(vec![item("a")], Some("c1".to_owned()))),
                ..Remote::default()
            },
            Remote {
                loading: true,
                ..Remote::default()
            },
        ];
        assert!(controller.sequence.loading());
    }

    #[test]
    fn more_sequence_is_suppressed_while_a_page_is_in_flight() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.sequence.pages.push(Remote {
            data: Some(sequence_page(vec![item("a")], Some("c1".to_owned()))),
            ..Remote::default()
        });
        let first = more_sequence(&mut controller, false).unwrap();
        assert!(controller.sequence.loading());
        assert!(more_sequence(&mut controller, false).is_none());
        assert_eq!(controller.sequence.pages.len(), 2);
        // The request already in flight keeps its ticket.
        assert!(controller.is_current(&first));
    }

    #[test]
    fn more_sequence_with_invalid_filter_keeps_pages_and_tickets() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.filters.from = "not-a-datetime".to_owned();
        controller.sequence.pages = vec![
            Remote {
                data: Some(sequence_page(vec![item("a")], Some("c1".to_owned()))),
                ..Remote::default()
            },
            Remote {
                error: Some(ClientError::Failed("failed".to_owned())),
                ..Remote::default()
            },
            Remote {
                data: Some(sequence_page(vec![item("b")], None)),
                ..Remote::default()
            },
        ];
        controller.sequence.cursors = vec!["c1".to_owned()];
        assert!(more_sequence(&mut controller, false).is_none());
        assert_eq!(controller.sequence.pages.len(), 3);
        assert!(controller.sequence.pages[1].error.is_some());
        assert!(controller.sequence.pages[2].data.is_some());
        assert_eq!(controller.sequence.cursors.len(), 1);
    }

    #[test]
    fn reanchor_with_invalid_filter_keeps_pages_cursor_and_ticket() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.filters.to = "not-a-datetime".to_owned();
        controller.sequence.pages = vec![
            Remote {
                data: Some(sequence_page(
                    vec![item("a")],
                    Some("new-cursor".to_owned()),
                )),
                ..Remote::default()
            },
            Remote {
                data: Some(sequence_page(vec![item("b")], None)),
                ..Remote::default()
            },
        ];
        controller.sequence.cursors = vec!["old-cursor".to_owned()];
        let old = controller
            .enqueue(Work::Sequence {
                key: "main".to_owned(),
                page_id: "p1".to_owned(),
                index: 1,
                request: SequenceRequest {
                    cursor: Some("old-cursor".to_owned()),
                    ..SequenceRequest::default()
                },
            })
            .unwrap();
        assert!(reanchor_sequence(&mut controller, false).is_empty());
        assert_eq!(controller.sequence.pages.len(), 2);
        assert!(controller.sequence.pages[1].data.is_some());
        assert_eq!(
            controller.sequence.cursors.as_slice(),
            &["old-cursor".to_owned()]
        );
        assert!(controller.is_current(&old));
    }

    #[test]
    fn reload_refuses_an_index_whose_cursor_is_absent() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.url.view = Some(ExplorerView::Page);
        controller.page.data = Some(KnowledgePageView {
            page: KnowledgePage {
                id: "p1".to_owned(),
                sequence: Some(PageSequence {
                    order_by: SequenceOrder::Position,
                    item_count: None,
                }),
                ..Default::default()
            },
            sequence: Some(PageSequenceInfo {
                order_by: SequenceOrder::Position,
                item_schema: None,
            }),
            ..Default::default()
        });
        // Page 0 is the last page (no next cursor) but page 1 lost its data.
        controller.sequence.pages = vec![
            Remote {
                data: Some(sequence_page(vec![item("a")], None)),
                ..Remote::default()
            },
            Remote {
                error: Some(ClientError::Failed("failed".to_owned())),
                ..Remote::default()
            },
        ];
        let work = page_work(&mut controller);
        assert!(
            !work
                .iter()
                .any(|ticketed| matches!(ticketed.work, Work::Sequence { .. })),
            "reloading index 1 without a cursor would fetch page 0 again"
        );
        assert!(retry_sequence_page(&mut controller, true).is_none());
        assert_eq!(controller.sequence.pages.len(), 2);
    }

    #[test]
    fn reload_uses_the_cursor_before_the_failed_page() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.url.view = Some(ExplorerView::Page);
        controller.page.data = Some(KnowledgePageView {
            page: KnowledgePage {
                id: "p1".to_owned(),
                sequence: Some(PageSequence {
                    order_by: SequenceOrder::Position,
                    item_count: None,
                }),
                ..Default::default()
            },
            sequence: Some(PageSequenceInfo {
                order_by: SequenceOrder::Position,
                item_schema: None,
            }),
            ..Default::default()
        });
        controller.sequence.pages = vec![
            Remote {
                data: Some(sequence_page(vec![item("a")], Some("c1".to_owned()))),
                ..Remote::default()
            },
            Remote {
                error: Some(ClientError::Failed("failed".to_owned())),
                ..Remote::default()
            },
        ];
        let work = page_work(&mut controller);
        let sequence = work
            .iter()
            .find(|ticketed| matches!(ticketed.work, Work::Sequence { .. }))
            .unwrap();
        let Work::Sequence { index, request, .. } = &sequence.work else {
            unreachable!()
        };
        assert_eq!(*index, 1);
        assert_eq!(request.cursor.as_deref(), Some("c1"));
    }

    #[test]
    fn page_work_includes_focused_item_when_item_selected() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.url.item = Some("i1".to_owned());
        controller.url.view = Some(ExplorerView::Page);
        controller.page.data = Some(page_view("p1"));
        let work = page_work(&mut controller);
        assert!(
            work.iter()
                .any(|item| matches!(item.work, Work::FocusedItem { .. }))
        );
    }

    #[test]
    fn timeline_request_excludes_deleted() {
        let request = timeline_request(None);
        assert_eq!(request.include_deleted, Some(false));
        assert_eq!(request.limit, Some(TIMELINE_CARD_ITEMS));
    }

    #[test]
    fn apply_page_canonicalizes_url_to_returned_id() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("site:docs#intro".to_owned());
        let ticketed = controller
            .enqueue(Work::Page {
                key: "main".to_owned(),
                page_id: "site:docs#intro".to_owned(),
                request: PageRequest::default(),
            })
            .unwrap();
        controller.apply(&ticketed, WorkResult::Page(Ok(page_view("p1"))));
        assert_eq!(controller.url.page.as_deref(), Some("p1"));
    }

    #[test]
    fn link_counts_merge_batches_and_keep_first_error() {
        let mut controller = controller_with_instance();
        let ticketed = controller
            .enqueue(Work::LinkCounts {
                key: "main".to_owned(),
                batches: vec![vec!["p1".to_owned()], vec!["p2".to_owned()]],
            })
            .unwrap();
        let mut first = KnowledgeLinkCounts::default();
        first.counts.insert(
            "p1".to_owned(),
            LinkCount {
                incoming: 1,
                outgoing: 2,
            },
        );
        let mut second = KnowledgeLinkCounts::default();
        second.counts.insert(
            "p2".to_owned(),
            LinkCount {
                incoming: 3,
                outgoing: 4,
            },
        );
        controller.apply(
            &ticketed,
            WorkResult::LinkCounts(vec![Ok(first), Ok(second)]),
        );
        let counts = controller.link_counts.data.as_ref().unwrap();
        assert_eq!(counts.counts.len(), 2);
        assert_eq!(counts.counts["p1"].incoming, 1);
        assert_eq!(counts.counts["p2"].outgoing, 4);
    }

    #[test]
    fn root_tree_pagination_uses_the_root_level() {
        let mut controller = controller_with_instance();
        controller.tree.levels.insert(
            None,
            TreeLevel {
                next_cursor: Some("root-cursor".to_owned()),
                ..Default::default()
            },
        );
        let ticketed = more_tree(&mut controller, None).unwrap();
        match ticketed.work {
            Work::Tree {
                parent_id,
                cursor,
                request,
                ..
            } => {
                assert_eq!(parent_id, None);
                assert_eq!(cursor.as_deref(), Some("root-cursor"));
                assert_eq!(request.parent_id, None);
                assert_eq!(request.cursor.as_deref(), Some("root-cursor"));
            }
            other => panic!("unexpected work: {other:?}"),
        }
    }

    #[test]
    fn more_notes_does_not_clear_the_loaded_page() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.page.data = Some(page_view("p1"));
        let ticketed = controller
            .enqueue(Work::MoreNotes {
                key: "main".to_owned(),
                page_id: "p1".to_owned(),
                request: PageRequest::default(),
            })
            .unwrap();
        assert!(controller.page.data.is_some());
        assert!(controller.page.loading);
        assert!(controller.is_current(&ticketed));
    }

    #[test]
    fn changing_items_preserves_the_timeline() {
        let mut controller = controller_with_instance();
        controller.url.page = Some("p1".to_owned());
        controller.timeline.page_id = Some("p1".to_owned());
        controller.set_url(ExplorerUrl {
            instance: Some("main".to_owned()),
            page: Some("p1".to_owned()),
            item: Some("i1".to_owned()),
            view: Some(ExplorerView::Graph),
        });
        assert_eq!(controller.timeline.page_id.as_deref(), Some("p1"));
    }

    #[test]
    fn initial_work_waits_for_instances_before_selecting_data() {
        let url = ExplorerUrl {
            instance: Some("main".to_owned()),
            ..Default::default()
        };
        let work = initial_work(&url);
        assert_eq!(work.len(), 1);
        assert!(matches!(work[0], Work::Instances));
    }

    #[test]
    fn initial_work_without_instance_only_loads_instances() {
        let work = initial_work(&ExplorerUrl::default());
        assert_eq!(work.len(), 1);
        assert!(matches!(work[0], Work::Instances));
    }
}
