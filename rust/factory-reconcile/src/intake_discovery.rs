//! Port of `@mastra/factory` `dist/integrations/intake-discovery.js`: extends a provider's
//! reconcile sweep so it also files issues that no card covers yet.
//!
//! After the base sweep, each project's intake selection is read. For an enabled integration,
//! every board source is paged (up to [`INTAKE_DISCOVERY_MAX_PAGES`] pages) and each non-empty
//! page is handed to ingest. A failing project, or a failing source within a project, is recorded
//! and the sweep moves on. A failure of the base sweep or of the project listing is returned.
//!
//! Errors arrive here already reduced to their message: the JavaScript `instanceof Error ? message
//! : String(error)` happens at the boundary. A cursor a page returns as empty is treated as no
//! cursor, as the JavaScript falsy check does.

use std::collections::{BTreeMap, HashSet};

use async_trait::async_trait;
use serde_json::Value;

use crate::issue_reconciler::{DISPATCHER_USER_ID, ReconcileError, ReconcileSummary};
use crate::kept_cards::Project;

/// Pages read per source when the caller does not set a limit.
pub const INTAKE_DISCOVERY_MAX_PAGES: usize = 5;

/// The base sweep this extends, returning its counts.
#[async_trait]
pub trait Sweep: Send + Sync {
    async fn sweep(&self) -> Result<ReconcileSummary, String>;
}

/// The project list, read once per sweep.
#[async_trait]
pub trait ProjectList: Send + Sync {
    async fn list_all(&self) -> Result<Vec<Project>, String>;
}

/// One project's intake selection for one integration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakeSelection {
    pub enabled: bool,
    pub source_ids: Option<Vec<String>>,
}

/// The intake service: readiness and per-org selections.
#[async_trait]
pub trait IntakeConfig: Send + Sync {
    async fn ensure_ready(&self) -> Result<(), String>;
    /// Selections keyed by integration id; an integration with no selection is absent.
    async fn get_config(
        &self,
        org_id: &str,
        integration_ids: &[String],
    ) -> Result<BTreeMap<String, IntakeSelection>, String>;
}

/// One page of a board source's issues.
#[derive(Clone, Debug, PartialEq)]
pub struct IssuePage {
    pub issues: Vec<Value>,
    pub next_cursor: Option<String>,
}

/// One source's page reader. `cursor` is `None` for the first page.
#[async_trait]
pub trait IssueListPage: Send + Sync {
    async fn page(&self, cursor: Option<&str>) -> Result<IssuePage, String>;
}

/// Opens each board source for a project's selected source ids.
#[async_trait]
pub trait IssueSources: Send + Sync {
    async fn open(
        &self,
        project: &Project,
        source_ids: &[String],
    ) -> Result<Vec<Box<dyn IssueListPage>>, String>;
}

/// One batch of issues to file for a project.
#[derive(Clone, Debug, PartialEq)]
pub struct IntakeBatch<'a> {
    pub org_id: &'a str,
    pub user_id: &'a str,
    pub factory_project_id: &'a str,
    pub issues: &'a [Value],
}

/// Files issues through the provider rules.
#[async_trait]
pub trait IntakeIngest: Send + Sync {
    async fn ingest(&self, batch: IntakeBatch<'_>) -> Result<(), String>;
}

/// The base sweep's counts plus the number of issues discovery observed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoverySummary {
    pub base: ReconcileSummary,
    pub observed: usize,
}

/// One integration's intake discovery, run after its base sweep.
pub struct IntakeDiscovery<B, P, C, S, G> {
    integration_id: String,
    max_pages: usize,
    sweep: B,
    projects: P,
    intake: C,
    sources: S,
    ingest: G,
}

impl<B, P, C, S, G> IntakeDiscovery<B, P, C, S, G>
where
    B: Sweep,
    P: ProjectList,
    C: IntakeConfig,
    S: IssueSources,
    G: IntakeIngest,
{
    pub fn new(
        integration_id: impl Into<String>,
        sweep: B,
        projects: P,
        intake: C,
        sources: S,
        ingest: G,
    ) -> Self {
        Self {
            integration_id: integration_id.into(),
            max_pages: INTAKE_DISCOVERY_MAX_PAGES,
            sweep,
            projects,
            intake,
            sources,
            ingest,
        }
    }

    /// Sets the pages read per source, in place of [`INTAKE_DISCOVERY_MAX_PAGES`].
    #[must_use]
    pub fn with_max_pages(mut self, max_pages: usize) -> Self {
        self.max_pages = max_pages;
        self
    }

    /// One sweep: the base sweep, then discovery over every project. A failure of the base sweep
    /// or of the project listing is returned; any other failure is recorded and the sweep moves on.
    pub async fn run(&self) -> Result<DiscoverySummary, String> {
        let mut summary = DiscoverySummary {
            base: self.sweep.sweep().await?,
            observed: 0,
        };
        for project in self.projects.list_all().await? {
            if let Err(error) = self.discover_project(&project, &mut summary).await {
                record_failure(&mut summary, &project.id, error);
            }
        }
        Ok(summary)
    }

    async fn discover_project(
        &self,
        project: &Project,
        summary: &mut DiscoverySummary,
    ) -> Result<(), String> {
        self.intake.ensure_ready().await?;
        let configs = self
            .intake
            .get_config(&project.org_id, std::slice::from_ref(&self.integration_id))
            .await?;
        let Some(selection) = configs
            .get(&self.integration_id)
            .filter(|selection| selection.enabled)
        else {
            return Ok(());
        };
        let source_ids = selection.source_ids.as_deref().unwrap_or(&[]);
        for source in self.sources.open(project, source_ids).await? {
            if let Err(error) = self.read_source(project, source.as_ref(), summary).await {
                record_failure(summary, &project.id, error);
            }
        }
        Ok(())
    }

    async fn read_source(
        &self,
        project: &Project,
        source: &dyn IssueListPage,
        summary: &mut DiscoverySummary,
    ) -> Result<(), String> {
        let mut cursor: Option<String> = None;
        let mut seen_cursors = HashSet::new();
        for _ in 0..self.max_pages {
            let page = source.page(cursor.as_deref()).await?;
            if !page.issues.is_empty() {
                self.ingest
                    .ingest(IntakeBatch {
                        org_id: &project.org_id,
                        user_id: DISPATCHER_USER_ID,
                        factory_project_id: &project.id,
                        issues: &page.issues,
                    })
                    .await?;
                summary.observed += page.issues.len();
            }
            let Some(next) = page.next_cursor.filter(|next| !next.is_empty()) else {
                break;
            };
            if !seen_cursors.insert(next.clone()) {
                return Err(format!("{} repeated a page cursor", self.integration_id));
            }
            cursor = Some(next);
        }
        Ok(())
    }
}

fn record_failure(summary: &mut DiscoverySummary, project_id: &str, error: String) {
    summary.base.failed += 1;
    summary.base.errors.push(ReconcileError {
        project_id: project_id.to_owned(),
        work_item_id: None,
        error,
    });
}
