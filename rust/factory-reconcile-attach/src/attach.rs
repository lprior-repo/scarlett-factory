//! `attachJiraIssueReconciler`: builds the Jira sweep from the reconciler and intake discovery. The
//! sweep is `None` when there is no runtime or the Jira intake cannot resolve dispatches.

use std::sync::Arc;

use async_trait::async_trait;
use factory_jira::binding_scope::IntakeBindingRules;
use factory_reconcile::intake_discovery::{
    DiscoverySummary, IntakeBatch, IntakeConfig, IntakeDiscovery, IntakeIngest, IssueSources,
    ProjectList, Sweep,
};
use factory_reconcile::issue_reconciler::{
    CardSource, Clock, IssueIntake, IssueReconciler, ReconcileSummary, WorkItemStore,
};

use crate::host::{ActiveIssues, Bindings, RuleIngest, TerminalPhase};
use crate::policy::JiraPolicy;
use crate::sources::{JiraSources, batch_input};

/// Everything the Jira sweep is built from (`context` and `jira` in the JS).
pub struct JiraAttachDeps<C, W, I, T, K, P, G, B, A, R, RI> {
    pub cards: C,
    pub storage: W,
    /// `jira.intake`; `None` when it cannot resolve dispatches, which refuses the attach.
    pub intake: Option<I>,
    pub terminal: T,
    pub clock: K,
    pub projects: P,
    pub config: G,
    pub bindings: B,
    pub active: A,
    pub binding_rules: R,
    pub rules: RI,
}

/// The base sweep: one `createIssueReconciler` run over every card (`targets` is `undefined`).
pub struct BaseSweep<C, W, I, T, K, RI> {
    reconciler: IssueReconciler<C, W, I, JiraPolicy<T, RI>, K>,
}

#[async_trait]
impl<C, W, I, T, K, RI> Sweep for BaseSweep<C, W, I, T, K, RI>
where
    C: CardSource,
    W: WorkItemStore,
    I: IssueIntake,
    T: TerminalPhase,
    K: Clock,
    RI: RuleIngest,
{
    async fn sweep(&self) -> Result<ReconcileSummary, String> {
        self.reconciler.run(None).await
    }
}

/// `ingest` of intake discovery: files each batch through the Jira rules.
pub struct RulesIngest<RI>(pub Arc<RI>);

#[async_trait]
impl<RI: RuleIngest> IntakeIngest for RulesIngest<RI> {
    async fn ingest(&self, batch: IntakeBatch<'_>) -> Result<(), String> {
        let input = batch_input(
            batch.org_id,
            batch.user_id,
            batch.factory_project_id,
            batch.issues,
        );
        self.0.ingest(&input).await
    }
}

/// The Jira sweep, as the JS hands it back: one `run` that does the base sweep, then discovery.
#[async_trait]
pub trait AttachedSweep: Send + Sync {
    async fn run(&self) -> Result<DiscoverySummary, String>;
}

#[async_trait]
impl<B, P, C, S, G> AttachedSweep for IntakeDiscovery<B, P, C, S, G>
where
    B: Sweep,
    P: ProjectList,
    C: IntakeConfig,
    S: IssueSources,
    G: IntakeIngest,
{
    async fn run(&self) -> Result<DiscoverySummary, String> {
        IntakeDiscovery::run(self).await
    }
}

impl<C, W, I, T, K, P, G, B, A, R, RI> JiraAttachDeps<C, W, I, T, K, P, G, B, A, R, RI>
where
    C: CardSource,
    W: WorkItemStore,
    I: IssueIntake,
    T: TerminalPhase,
    K: Clock,
    P: ProjectList,
    G: IntakeConfig,
    B: Bindings + 'static,
    A: ActiveIssues + 'static,
    R: IntakeBindingRules + Send + Sync + 'static,
    RI: RuleIngest,
{
    /// `attachJiraIssueReconciler(jira, context)` once the runtime is present: `None` when the Jira
    /// intake cannot resolve dispatches. A missing runtime is the caller's `None`, before this.
    pub fn attach(self) -> Option<impl AttachedSweep> {
        let intake = self.intake?;
        let rules = Arc::new(self.rules);
        let policy = JiraPolicy::new(self.terminal, Arc::clone(&rules));
        let reconciler =
            IssueReconciler::new("jira", self.cards, self.storage, intake, policy, self.clock);
        let sweep = BaseSweep { reconciler };
        let sources = JiraSources::new(self.bindings, Arc::new(self.active), self.binding_rules);
        Some(IntakeDiscovery::new(
            "jira",
            sweep,
            self.projects,
            self.config,
            sources,
            RulesIngest(rules),
        ))
    }
}
