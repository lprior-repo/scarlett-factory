use crate::cost_controls::{CostBudgets, Recommendation};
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
    pub fn loaded(&mut self, value: T) {
        *self = Self::Ready(value);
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

impl<T: Clone> RemoteData<T> {
    pub fn begin_loading(&mut self) {
        *self = Self::Loading {
            previous: self.value().cloned(),
        };
    }

    pub fn failed(&mut self, message: String) {
        *self = Self::Error {
            previous: self.value().cloned(),
            message,
        };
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
        let mut ids = self.rows.iter().map(|run| (run.kind.clone(), run.id.clone())).collect::<HashSet<_>>();
        self.rows.extend(runs.into_iter().filter(|run| ids.insert((run.kind.clone(), run.id.clone()))));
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
pub struct RecommendationPages {
    pub selection_project: String,
    pub status: String,
    pub rows: Vec<Recommendation>,
    pub next_cursor: Option<String>,
    pub loading: bool,
    pub error: Option<String>,
    pub loaded: bool,
    pub refresh_required: bool,
    pub in_flight: Option<Option<String>>,
}

impl RecommendationPages {
    pub fn reset(&mut self, project: &str, status: &str) {
        *self = Self {
            selection_project: project.into(),
            status: status.into(),
            ..Self::default()
        };
    }

    pub fn accepts(&self, project: &str, status: &str, before: Option<&str>) -> bool {
        self.selection_project == project
            && self.status == status
            && self.in_flight.as_ref().map(Option::as_deref) == Some(before)
    }

    pub fn accepts_response(
        &self,
        request: u64,
        latest_request: u64,
        project: &str,
        status: &str,
        before: Option<&str>,
    ) -> bool {
        request == latest_request && self.accepts(project, status, before)
    }

    pub fn begin_page(&mut self, before: Option<&str>) {
        self.loading = true;
        self.error = None;
        self.refresh_required = false;
        self.in_flight = Some(before.map(str::to_owned));
    }

    pub fn apply_page(
        &mut self,
        before: Option<&str>,
        recommendations: Vec<Recommendation>,
        next_cursor: Option<String>,
    ) {
        if before.is_none() {
            self.rows.clear();
        }
        for recommendation in recommendations {
            if let Some(existing) = self.rows.iter_mut().find(|row| {
                row.recommendation_id == recommendation.recommendation_id
            }) {
                *existing = recommendation;
            } else {
                self.rows.push(recommendation);
            }
        }
        self.next_cursor = next_cursor;
        self.loading = false;
        self.in_flight = None;
        self.loaded = true;
        self.error = None;
        self.refresh_required = false;
    }

    pub fn fail_page(&mut self, message: String) {
        self.loading = false;
        self.in_flight = None;
        self.error = Some(message);
    }

    pub fn list_changed(&mut self, message: String) {
        self.loading = false;
        self.in_flight = None;
        self.next_cursor = None;
        self.refresh_required = true;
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
    fn recommendation_pages_deduplicate_retain_failures_and_reject_stale_responses() {
        let first = "00000000-0000-0000-0000-000000000001";
        let second = "00000000-0000-0000-0000-000000000002";
        let row = |id: &str| Recommendation { recommendation_id: id.into(), ..Recommendation::default() };
        let mut pages = RecommendationPages::default();
        pages.reset("p1", "pending");
        pages.begin_page(None);
        assert!(pages.accepts("p1", "pending", None));
        assert!(!pages.accepts("p1", "pending", Some(first)));
        pages.apply_page(None, vec![row(first)], Some(first.into()));
        pages.begin_page(Some(first));
        assert!(pages.accepts("p1", "pending", Some(first)));
        assert!(!pages.accepts("p1", "pending", None));
        assert!(!pages.accepts("p2", "pending", Some(first)));
        assert!(!pages.accepts("p1", "applied", Some(first)));
        assert!(!pages.accepts("p1", "pending", Some(second)));
        let updated = Recommendation {
            recommendation_id: first.into(),
            revision: 9,
            ..Recommendation::default()
        };
        pages.apply_page(Some(first), vec![updated, row(second)], None);
        assert_eq!(pages.rows.len(), 2);
        assert_eq!(pages.rows[0].recommendation_id, first);
        assert_eq!(pages.rows[0].revision, 9);
        assert_eq!(pages.rows[1].recommendation_id, second);
        pages.next_cursor = Some(second.into());
        pages.begin_page(Some(second));
        pages.fail_page("offline".into());
        assert_eq!(pages.rows.len(), 2);
        assert_eq!(pages.next_cursor.as_deref(), Some(second));
        assert_eq!(pages.error.as_deref(), Some("offline"));
        assert!(!pages.accepts("p1", "pending", Some(second)));
        pages.begin_page(Some(second));
        pages.list_changed("invalid_query".into());
        assert_eq!(pages.rows.len(), 2);
        assert_eq!(pages.next_cursor, None);
        assert!(pages.refresh_required);
        pages.begin_page(None);
        assert!(pages.accepts("p1", "pending", None));
        pages.apply_page(None, vec![row(second)], None);
        assert_eq!(pages.rows.len(), 1);
        assert!(!pages.refresh_required);
    }

    #[test]
    fn recommendation_project_change_and_send_failure_reject_late_first_pages() {
        let mut pages = RecommendationPages::default();
        pages.reset("p1", "pending");
        pages.begin_page(None);
        assert!(pages.accepts_response(1, 1, "p1", "pending", None));
        pages.reset("p2", "pending");
        pages.begin_page(None);
        assert!(!pages.accepts_response(1, 2, "p1", "pending", None));
        assert!(pages.accepts_response(2, 2, "p2", "pending", None));
        pages.fail_page("Read queue is full; try again".into());
        assert!(!pages.accepts_response(2, 3, "p2", "pending", None));
        assert!(!pages.accepts_response(3, 3, "p2", "pending", None));
    }

    #[test]
    fn mixed_run_kinds_with_the_same_id_remain_distinct() {
        let mut pages = RunPages::default();
        let factory = FlowRun { id: "shared".into(), kind: "factory".into(), ..FlowRun::default() };
        let workflow = FlowRun { id: "shared".into(), kind: "workflow".into(), ..FlowRun::default() };
        pages.apply_page(None, vec![factory, workflow], None);
        assert_eq!(pages.rows.len(), 2);
    }

    #[test]
    fn project_filter_and_cursor_changes_reject_late_pages() {
        let mut pages = RunPages::default();
        pages.reset("p1", RunFilter::default());
        pages.apply_page(None, vec![run("r1")], Some("r1".into()));
        assert!(!pages.accepts("p2", &RunFilter::default(), Some("r1")));
        assert!(!pages.accepts("p1", &RunFilter { status: Some("failed".into()), date: String::new() }, Some("r1")));
        assert!(!pages.accepts("p1", &RunFilter::default(), Some("other")));
    }
}
