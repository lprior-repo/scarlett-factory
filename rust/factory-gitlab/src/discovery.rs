//! Port of `integrations/gitlab/discovery.js`: the first observation of merge requests and
//! issues GitLab sent no event for, run inside the reconcile sweep. A listed delivery that
//! every Factory has settled is remembered per project and skipped on the next sweep, so an
//! unchanged GitLab costs listings only. The memory holds what the last sweep listed.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/discovery.js` and
//! `routes.js` (`ingestListedEvents`). The reconciler's counters (`checked`, `updated`,
//! `closed`, `missing`) are always zero here; the reconciler merges them in.
//! See `rust/MAP.md`.

use std::collections::HashSet;

use factory_integration_core::Failure;
use mastra_contracts::gitlab_polling_events::{
    listed_issue_event, listed_merge_request_events, positive_id,
};
use serde_json::{Value, json};

use crate::routed_sources::{IntakeConfig, routed_source_ids};

/// `LINKED_BACKLOG_MAX_PAGES`: pages read per listing, per project or source.
const MAX_PAGES: u64 = 5;
const HEAD_PREFIX: &str = "poll:merge-request-head:";

/// A factory project, as `{ orgId, factoryProjectId }`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectScope {
    pub org_id: String,
    pub project_id: String,
}

/// The GitLab repository a project link points at.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkedRepository {
    pub host: String,
    pub repository_id: String,
    pub external_id: Value,
    pub slug: String,
}

/// One page of a GitLab listing; `next_cursor` `None` is the last page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub items: Vec<Value>,
    pub next_cursor: Option<String>,
}

/// The storage reads the sweep needs, beyond the intake configuration.
pub trait DiscoveryStore: IntakeConfig {
    fn list_projects(&self) -> Result<Vec<ProjectScope>, Failure>;
    /// Ids of the project's repository links.
    fn project_repository_ids(&self, scope: &ProjectScope) -> Result<Vec<String>, Failure>;
}

/// The GitLab reads the sweep needs.
pub trait GitLabReads {
    fn linked_repository(
        &self,
        scope: &ProjectScope,
        project_repository_id: &str,
    ) -> Result<Option<LinkedRepository>, Failure>;
    fn repository_target(&self, org_id: &str, repository_id: &str) -> Result<Value, Failure>;
    /// Lists open, non-draft merge requests. `target` is the repository target, sent with
    /// `includeDrafts: false` and `cursor`.
    fn list_pull_requests(&self, target: &Value, cursor: &str) -> Result<Page, Failure>;
    /// Lists issues of one GitLab source. The adapter sends the sweep's own connection.
    fn list_issues(&self, source_id: &str, cursor: Option<&str>) -> Result<Page, Failure>;
}

/// The rules ingest: `Ok(true)` when the event settled.
pub trait ListedIngest {
    fn ingest(&self, event: &Value) -> Result<bool, Failure>;
}

/// A per-project failure, as the sweep reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SweepError {
    pub project_id: String,
    pub error: String,
}

/// What one sweep did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub projects: u64,
    pub failed: u64,
    pub errors: Vec<SweepError>,
}

/// Sweep state: the ingest, the ports, and the events the last sweep listed.
pub struct Discovery<I, S, G> {
    ingest: I,
    store: S,
    reads: G,
    settled: HashSet<String>,
}

/// `None` when rules ingest is not attached, as in the original.
pub fn attach_gitlab_discovery<I, S, G>(
    ingest: Option<I>,
    store: S,
    reads: G,
) -> Option<Discovery<I, S, G>> {
    Some(Discovery {
        ingest: ingest?,
        store,
        reads,
        settled: HashSet::new(),
    })
}

impl<I: ListedIngest, S: DiscoveryStore, G: GitLabReads> Discovery<I, S, G> {
    /// Runs one sweep. A failed project listing rejects the sweep and keeps the old memory.
    pub fn sweep(&mut self) -> Result<Summary, Failure> {
        let projects = self.store.list_projects()?;
        let mut pass = Pass {
            ingest: &self.ingest,
            store: &self.store,
            reads: &self.reads,
            settled: &self.settled,
            listed: HashSet::new(),
            summary: Summary::default(),
        };
        for project in &projects {
            pass.summary.projects += 1;
            pass.project(project);
        }
        let Pass {
            listed, summary, ..
        } = pass;
        self.settled = listed;
        Ok(summary)
    }
}

struct Pass<'a, I, S, G> {
    ingest: &'a I,
    store: &'a S,
    reads: &'a G,
    settled: &'a HashSet<String>,
    listed: HashSet<String>,
    summary: Summary,
}

impl<I: ListedIngest, S: DiscoveryStore, G: GitLabReads> Pass<'_, I, S, G> {
    fn project(&mut self, scope: &ProjectScope) {
        match self.store.project_repository_ids(scope) {
            Ok(ids) => {
                for id in ids {
                    let result = self.repository(scope, &id);
                    self.guard(scope, result);
                }
            }
            Err(error) => self.fail(scope, error),
        }
        match routed_source_ids(self.store, &scope.org_id, &scope.project_id) {
            Ok(Some(source_ids)) => {
                for source_id in source_ids {
                    let result = self.issues(scope, &source_id);
                    self.guard(scope, result);
                }
            }
            Ok(None) => {}
            Err(error) => self.fail(scope, error),
        }
    }

    fn repository(&mut self, scope: &ProjectScope, link_id: &str) -> Result<(), Failure> {
        let Some(linked) = self.reads.linked_repository(scope, link_id)? else {
            return Ok(());
        };
        let Some(project_id) = positive_id(&linked.external_id) else {
            return Ok(());
        };
        let target = self
            .reads
            .repository_target(&scope.org_id, &linked.repository_id)?;
        let project =
            json!({ "host": linked.host, "projectId": project_id, "projectPath": linked.slug });
        for page in 1..=MAX_PAGES {
            let result = self.reads.list_pull_requests(&target, &page.to_string())?;
            let events = result
                .items
                .iter()
                .flat_map(|merge_request| listed_merge_request_events(&project, merge_request))
                .collect();
            self.ingest_listed(scope, events);
            if result.next_cursor.is_none() {
                break;
            }
        }
        Ok(())
    }

    fn issues(&mut self, scope: &ProjectScope, source_id: &str) -> Result<(), Failure> {
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let page = self.reads.list_issues(source_id, cursor.as_deref())?;
            let events = page.items.iter().filter_map(listed_issue_event).collect();
            self.ingest_listed(scope, events);
            match page.next_cursor {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        Ok(())
    }

    /// Drops events already settled last sweep (keeping them listed), then ingests the rest:
    /// openings first, head updates second.
    fn ingest_listed(&mut self, scope: &ProjectScope, events: Vec<Value>) {
        let unsettled: Vec<Value> = events
            .into_iter()
            .filter(|event| {
                let key = delivery_key(&scope.project_id, event);
                if self.settled.contains(&key) {
                    self.listed.insert(key);
                    false
                } else {
                    true
                }
            })
            .collect();
        let (openings, heads): (Vec<Value>, Vec<Value>) =
            unsettled.into_iter().partition(|event| !is_head(event));
        for event in openings.iter().chain(&heads) {
            match self.ingest.ingest(event) {
                Ok(true) => {
                    self.listed.insert(delivery_key(&scope.project_id, event));
                }
                Ok(false) => {}
                Err(error) => self.fail(scope, error),
            }
        }
    }

    fn guard(&mut self, scope: &ProjectScope, result: Result<(), Failure>) {
        if let Err(error) = result {
            self.fail(scope, error);
        }
    }

    fn fail(&mut self, scope: &ProjectScope, error: Failure) {
        self.summary.failed += 1;
        self.summary.errors.push(SweepError {
            project_id: scope.project_id.clone(),
            error: error.0,
        });
    }
}

fn delivery_key(project_id: &str, event: &Value) -> String {
    let delivery_id = event
        .get("deliveryId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    format!("{project_id}\u{0}{delivery_id}")
}

fn is_head(event: &Value) -> bool {
    event
        .get("deliveryId")
        .and_then(Value::as_str)
        .is_some_and(|id| id.starts_with(HEAD_PREFIX))
}
