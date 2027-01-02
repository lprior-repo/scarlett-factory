use crate::cost_controls::{CostBudgets, RoutingRecommendations};
use crate::model::{DailyCost, FlowRun, Goal, Project, RunFilter};
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq)]
pub enum RemoteData<T> {
    Idle,
    Loading { previous: Option<T> },
    Ready(T),
    Error { previous: Option<T>, message: String },
}

impl<T> Default for RemoteData<T> {
    fn default() -> Self {
        Self::Idle
    }
}

impl<T> RemoteData<T> {
    pub fn begin_loading(&mut self) {
        *self = Self::Loading {
            previous: self.value().cloned(),
        };
    }

    pub fn loaded(&mut self, value: T) {
        *self = Self::Ready(value);
    }

    pub fn failed(&mut self, message: String) {
        *self = Self::Error {
            previous: self.value().cloned(),
            message,
        };
    }

    pub fn value(&self) -> Option<&T> {
        match self {
            Self::Idle => None,
            Self::Loading { previous } | Self::Error { previous, .. } => previous.as_ref(),
            Self::Ready(value) => Some(value),
        }
    }

    pub fn error(&self) -> Option<&str> {
        match self {
            Self::Error { message, .. } => Some(message),
            _ => None,
        }
    }

    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }
}

#[derive(Default)]
pub struct RunPages {
    pub selection_project: String,
    pub filter: RunFilter,
    pub rows: Vec<FlowRun>,
    pub next_cursor: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
}

impl RunPages {
    pub fn reset(&mut self, project: &str, filter: RunFilter) {
        *self = Self {
            selection_project: project.into(),
            filter,
            ..Self::default()
        };
    }

    pub fn accepts(
        &self,
        selection_project: &str,
        filter: &RunFilter,
        before: Option<&str>,
    ) -> bool {
        self.selection_project == selection_project
            && self.filter.matches(filter)
            && ((before.is_none() && self.rows.is_empty()) || before == self.next_cursor.as_deref())
    }

    pub fn begin_page(&mut self) {
        self.loading = true;
        self.error = None;
    }

    pub fn apply_page(
        &mut self,
        before: Option<&str>,
        runs: Vec<FlowRun>,
        next_cursor: Option<String>,
    ) {
        if before.is_none() {
            self.rows.clear();
        }
        let mut ids = self.rows.iter().map(|run| run.id.clone()).collect::<HashSet<_>>();
        self.rows.extend(runs.into_iter().filter(|run| ids.insert(run.id.clone())));
        self.next_cursor = next_cursor;
        self.loading = false;
        self.error = None;
    }

    pub fn fail_page(&mut self, message: String) {
        self.loading = false;
        self.error = Some(message);
    }
}

#[derive(Default)]
pub struct ReadState {
    pub projects: RemoteData<Vec<Project>>,
    pub goals: RemoteData<Vec<Goal>>,
    pub daily: RemoteData<DailyCost>,
    pub run_detail: RemoteData<String>,
    pub budgets: RemoteData<CostBudgets>,
    pub recommendations: RemoteData<RoutingRecommendations>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_refresh_keeps_last_good_value() {
        let mut remote = RemoteData::Ready(vec![1]);
        remote.begin_loading();
        assert!(remote.is_loading());
        remote.failed("offline".into());
        assert_eq!(remote.value(), Some(&vec![1]));
        assert_eq!(remote.error(), Some("offline"));
    }

    #[test]
    fn empty_success_is_not_an_error() {
        let mut remote = RemoteData::default();
        remote.begin_loading();
        remote.loaded(Vec::<Project>::new());
        assert!(remote.value().unwrap().is_empty());
        assert!(remote.error().is_none());
    }

    fn run(id: &str) -> FlowRun {
        FlowRun {
            id: id.into(),
            ..FlowRun::default()
        }
    }

    #[test]
    fn next_page_deduplicates_and_failure_keeps_existing_rows() {
        let mut pages = RunPages::default();
        pages.reset("p1", RunFilter::default());
        pages.apply_page(None, vec![run("r1"), run("r2")], Some("r2".into()));
        pages.begin_page();
        assert!(pages.accepts("p1", &RunFilter::default(), Some("r2")));
        pages.apply_page(Some("r2"), vec![run("r2"), run("r3")], None);
        assert_eq!(pages.rows.iter().map(|run| run.id.as_str()).collect::<Vec<_>>(), ["r1", "r2", "r3"]);
        pages.next_cursor = Some("r3".into());
        pages.begin_page();
        pages.fail_page("offline".into());
        assert_eq!(pages.rows.len(), 3);
        assert_eq!(pages.next_cursor.as_deref(), Some("r3"));
        assert_eq!(pages.error.as_deref(), Some("offline"));
    }

    #[test]
    fn project_filter_and_cursor_changes_reject_late_pages() {
        let mut pages = RunPages::default();
        pages.reset("p1", RunFilter::default());
        pages.apply_page(None, vec![run("r1")], Some("r1".into()));
        assert!(!pages.accepts("p2", &RunFilter::default(), Some("r1")));
        assert!(!pages.accepts("p1", &RunFilter { status: Some("failed".into()) }, Some("r1")));
        assert!(!pages.accepts("p1", &RunFilter::default(), Some("other")));
    }
}
