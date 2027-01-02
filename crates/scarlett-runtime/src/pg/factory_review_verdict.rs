use crate::boards::{Board, StoredBoard, board_flow, stored_board_config};
use scarlett_core::board_engine::factory_contract::{
    has_pull_request, source_external_id, work_item_branch_source,
};
use scarlett_core::board_engine::pull_requests::{
    PullRequestItem, pull_request_source_number, working_pull_request,
};
use scarlett_core::review_rubric::ReviewRubric;
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row, types::Json};
use thiserror::Error;

#[path = "acceptance_test_review.rs"]
mod acceptance;
pub use acceptance::{AcceptanceTestCheck, AcceptanceTestReview};
#[path = "review_discoveries.rs"]
pub(crate) mod discoveries;
pub use discoveries::{DiscoveryKind, ReviewDiscovery};

const TOOL: &str = "factory_record_review_verdict";
const MAX_FINDINGS_UTF16: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewVerdict {
    Approve,
    RequestChanges,
}

impl ReviewVerdict {
    fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::RequestChanges => "request changes",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ReviewVerdictRequest<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub work_item_id: &'a str,
    pub binding_id: &'a str,
    pub thread_id: &'a str,
    pub resource_id: &'a str,
    pub session_id: &'a str,
    pub tool_call_id: Option<&'a str>,
    pub verdict: ReviewVerdict,
    pub reviewed_head_sha: &'a str,
    pub reviewed_contract_version: Option<i32>,
    pub findings: Option<&'a str>,
    pub acceptance_tests: AcceptanceTestReview,
    pub rubric: &'a ReviewRubric,
    pub discoveries: &'a [ReviewDiscovery],
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedReviewVerdict {
    pub status: &'static str,
    pub verdict: String,
    pub reviewed_head_sha: String,
    pub reviewed_at: String,
    pub acceptance_tests: AcceptanceTestReview,
    pub rubric: ReviewRubric,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub self_review_rounds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(skip)]
    pub card_revision: i32,
}

#[derive(Debug, Error)]
pub enum ReviewVerdictError {
    #[error("review verdict database operation failed: {0}")]
    Sql(#[from] sqlx::Error),
    #[error("review verdict board definition is invalid: {0}")]
    Board(String),
    #[error("Factory review binding is unavailable, revoked, or no longer matches this session.")]
    BindingUnavailable,
    #[error("Bound Factory work item not found.")]
    WorkItemNotFound,
    #[error(
        "This session does not review the card in its current phase ({0}); it cannot record a verdict."
    )]
    PhaseNotGranted(String),
    #[error("Self-review verdicts require an authenticated bound agent tool call.")]
    MissingToolCall,
    #[error("Only a card with a pull request in {0} records a verdict; this one is in {1}.")]
    NotPullRequestReview(String, String),
    #[error("The {0} board reviews no pull requests, so this card in {1} records no verdict.")]
    NoPullRequestReviewPhase(String, String),
    #[error("reviewedHeadSha must be the full 40- or 64-character hexadecimal commit SHA.")]
    InvalidHeadSha,
    #[error("The locked review contract is missing, changed or superseded.")]
    StaleReviewContract,
    #[error("findings must contain non-whitespace text.")]
    InvalidFindings,
    #[error("review discoveries are invalid or exceed their limits.")]
    InvalidDiscoveries,
    #[error("Approval requires clear checks for weakened, skipped, and special-cased tests.")]
    AcceptanceTestsNotClear,
    #[error("Approval requires a yes on every review question.")]
    RubricNotApproved,
    #[error(
        "reviewedHeadSha {provided} is not the current head of this pull request. Review and record the verdict on {current}."
    )]
    StalePullRequestHead { provided: String, current: String },
    #[error(
        "The Review card changed while recording the verdict; call again to record it on the current card."
    )]
    ReviewRevisionConflict,
    #[error(
        "The card changed while recording the verdict; call again to record it on the current card."
    )]
    SelfReviewRevisionConflict,
}

struct ReviewContext<'a> {
    request: ReviewVerdictRequest<'a>,
    card: &'a CardRow,
    board: &'a Board,
    flow: &'a crate::boards::BoardFlow,
    stage: &'a str,
    head_sha: &'a str,
}

struct CardRow {
    id: String,
    project: String,
    board: String,
    stages: Vec<String>,
    metadata: Value,
    revision: i32,
    parent_work_item_id: Option<String>,
    source_metadata: Value,
    sources: Vec<Value>,
}

pub async fn record_review_verdict(
    pool: &PgPool,
    request: ReviewVerdictRequest<'_>,
) -> Result<RecordedReviewVerdict, ReviewVerdictError> {
    let head_sha = normalized_head_sha(request.reviewed_head_sha)?;
    if request.verdict == ReviewVerdict::Approve && !request.acceptance_tests.permits_approval() {
        return Err(ReviewVerdictError::AcceptanceTestsNotClear);
    }
    if request.verdict == ReviewVerdict::Approve && !request.rubric.permits_approval() {
        return Err(ReviewVerdictError::RubricNotApproved);
    }
    if request
        .findings
        .is_some_and(|findings| findings.trim().is_empty())
    {
        return Err(ReviewVerdictError::InvalidFindings);
    }
    if !discoveries::valid(request.discoveries) {
        return Err(ReviewVerdictError::InvalidDiscoveries);
    }
    let mut transaction = pool.begin().await?;
    let card = load_card(&mut transaction, request).await?;
    let (role, locked) = lock_active_binding(&mut transaction, request).await?;
    if locked.as_ref().map(|contract| contract.version) != request.reviewed_contract_version {
        return Err(ReviewVerdictError::StaleReviewContract);
    }
    if locked.is_some() || (role == "review" && card.metadata["language"] == "rust") {
        let current = super::clause_contracts::lock_for_dispatch(
            &mut transaction, request.org_id, &card.project, &card.id, Some("factory-review"),
        ).await?.map_err(|_| ReviewVerdictError::StaleReviewContract)?;
        if locked.is_none() || current != locked {
            return Err(ReviewVerdictError::StaleReviewContract);
        }
    }
    let board = load_board(&mut transaction, request.org_id, &card.project, &card.board).await?;
    let stage = granted_review_phase(&board, &card.stages, &role)?;
    let flow = board_flow(&board);
    let item = contract_work_item(&card);
    let has_pull_request = has_pull_request(&item);
    let self_review = is_self_review(&card, &flow, stage, &item);
    let self_findings = if self_review {
        normalize_findings(request.findings)?
    } else {
        None
    };
    let context = ReviewContext {
        request,
        card: &card,
        board: &board,
        flow: &flow,
        stage,
        head_sha: &head_sha,
    };
    let recorded = if self_review {
        record_self_review(&mut transaction, &context, self_findings.as_deref()).await?
    } else {
        record_pull_request_review(&mut transaction, &context, has_pull_request).await?
    };
    discoveries::file(&mut transaction, request.org_id, &card.project, &card.id, &head_sha, board.initial_phase(), request.discoveries).await?;
    bump_board_version(&mut transaction, request.org_id, &card.project).await?;
    transaction.commit().await?;
    Ok(recorded)
}

async fn lock_active_binding(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    request: ReviewVerdictRequest<'_>,
) -> Result<(String, Option<super::clause_contracts::LockedContract>), ReviewVerdictError> {
    let binding = sqlx::query(
        "SELECT work_item_id, role, locked_contract FROM factory_run_bindings \
         WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3 \
           AND thread_id = $4 AND resource_id = $5 AND session_id = $6 AND status = 'active' \
         FOR UPDATE",
    )
    .bind(request.binding_id)
    .bind(request.org_id)
    .bind(request.factory_project_id)
    .bind(request.thread_id)
    .bind(request.resource_id)
    .bind(request.session_id)
    .fetch_optional(&mut **transaction)
    .await?
    .ok_or(ReviewVerdictError::BindingUnavailable)?;
    let bound_work_item: String = binding.try_get("work_item_id")?;
    let role: String = binding.try_get("role")?;
    if bound_work_item != request.work_item_id {
        return Err(ReviewVerdictError::BindingUnavailable);
    }
    let contract: Option<Json<super::clause_contracts::LockedContract>> = binding.try_get("locked_contract")?;
    Ok((role, contract.map(|value| value.0)))
}

fn is_self_review(
    card: &CardRow,
    flow: &crate::boards::BoardFlow,
    stage: &str,
    item: &Value,
) -> bool {
    let source_is_pr_card =
        scarlett_core::board_engine::factory_contract::is_pull_request_card(item);
    let open_pr_number = match card.metadata.get("openPullRequestNumber") {
        Some(value) => value.as_f64(),
        None => None,
    };
    flow.self_review.as_deref() == Some(stage) && !source_is_pr_card && open_pr_number.is_none()
}

async fn load_card(
    connection: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    request: ReviewVerdictRequest<'_>,
) -> Result<CardRow, ReviewVerdictError> {
    let row = sqlx::query(
        "SELECT b.id::text AS id, b.work_item_id, b.factory_project_id, COALESCE(b.board, 'work') AS board, \
                b.stages, COALESCE(b.metadata, '{}'::jsonb) AS board_metadata, b.revision, \
                b.parent_board_item_id AS parent_work_item_id \
         FROM factory_board_items b JOIN factory_work_items w \
           ON w.id::text = b.work_item_id AND w.org_id = b.org_id \
             AND w.factory_project_id = b.factory_project_id \
         WHERE b.id::text = $1 AND b.org_id = $2 AND b.factory_project_id = $3 \
         FOR UPDATE OF b",
    )
    .bind(request.work_item_id)
    .bind(request.org_id)
    .bind(request.factory_project_id)
    .fetch_optional(&mut **connection)
    .await?
    .ok_or(ReviewVerdictError::WorkItemNotFound)?;
    let id: String = row.try_get("id")?;
    let project: String = row.try_get("factory_project_id")?;
    let board: String = row.try_get("board")?;
    let Json(stages): Json<Vec<String>> = row.try_get("stages")?;
    let metadata: Value = row.try_get("board_metadata")?;
    let revision: i32 = row.try_get("revision")?;
    let parent_work_item_id: Option<String> = row.try_get("parent_work_item_id")?;
    let work_item_id: String = row.try_get("work_item_id")?;
    let Json(sources): Json<Vec<Value>> = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY s.role IS NOT DISTINCT FROM 'attached', s.created_at, s.id), '[]'::jsonb) \
         FROM factory_work_item_sources s \
         WHERE s.org_id = $1 AND s.factory_project_id = $2 AND s.work_item_id = $3",
    )
    .bind(request.org_id)
    .bind(&project)
    .bind(&work_item_id)
    .fetch_one(&mut **connection)
    .await?;
    let primary = primary_source(&sources);
    let source_metadata = match primary
        .and_then(|source| source.get("metadata"))
        .filter(|value| value.is_object())
    {
        Some(value) => value.clone(),
        None => json!({}),
    };
    Ok(CardRow {
        id,
        project,
        board,
        stages,
        metadata: if metadata.is_object() {
            metadata
        } else {
            json!({})
        },
        revision,
        parent_work_item_id,
        source_metadata,
        sources,
    })
}

fn primary_source(sources: &[Value]) -> Option<&Value> {
    sources.iter().find(|source| match source.get("role") {
        Some(role) => role.as_str() != Some("attached"),
        None => true,
    })
}

async fn load_board(
    connection: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: &str,
    project_id: &str,
    board_key: &str,
) -> Result<Board, ReviewVerdictError> {
    let definition: Option<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object(\
           'key', b.board_key, 'name', b.name, 'description', b.description, \
           'revision', b.revision, 'createdBy', b.created_by, 'updatedBy', b.updated_by, \
           'phases', COALESCE((SELECT jsonb_agg(jsonb_build_object( \
             'key', p.phase_key, 'position', p.position, 'name', p.name, 'description', p.description, \
             'kind', p.kind, 'nextPhases', p.next_phases, 'runner', p.runner, \
             'autoStart', p.auto_start, 'autoStartWhen', p.auto_start_when, \
             'exitTool', p.exit_tool, 'tools', p.tools, 'outcomes', p.outcomes) ORDER BY p.position) \
             FROM board_phases p WHERE p.org_id = b.org_id \
               AND p.factory_project_id = b.factory_project_id AND p.board_key = b.board_key), '[]'::jsonb)) \
         FROM factory_boards b WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.board_key = $3",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(board_key)
    .fetch_optional(&mut **connection)
    .await?;
    let definition = definition
        .ok_or_else(|| ReviewVerdictError::Board(format!("board {board_key} is not installed")))?;
    let stored: StoredBoard = serde_json::from_value(definition)
        .map_err(|error| ReviewVerdictError::Board(error.to_string()))?;
    let config = stored_board_config(&stored)
        .map_err(|error| ReviewVerdictError::Board(error.to_string()))?;
    Board::define(&config).map_err(|error| ReviewVerdictError::Board(error.to_string()))
}

fn granted_review_phase<'a>(
    board: &'a Board,
    stages: &'a [String],
    role: &str,
) -> Result<&'a str, ReviewVerdictError> {
    let [stage] = stages else {
        return Err(ReviewVerdictError::PhaseNotGranted(stages.join(", ")));
    };
    let granted = board.phase(stage).is_some_and(|phase| {
        phase.kind.as_str() == "working"
            && phase.role() == Some(role)
            && phase.tools.iter().any(|tool| tool == TOOL)
    });
    if !granted {
        return Err(ReviewVerdictError::PhaseNotGranted(stages.join(", ")));
    }
    Ok(stage)
}

async fn record_pull_request_review(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    context: &ReviewContext<'_>,
    has_pull_request: bool,
) -> Result<RecordedReviewVerdict, ReviewVerdictError> {
    let ReviewContext {
        request,
        card,
        head_sha,
        ..
    } = *context;
    require_pull_request_review_phase(context, has_pull_request)?;
    ensure_head_is_current(context)?;
    let reviewed_number = reviewed_pull_request_number(card);
    let findings = normalize_findings(request.findings)?;
    let recorded_at = db_timestamp(transaction).await?;
    let metadata = pull_request_review_metadata(context, &recorded_at, findings, reviewed_number);
    write_card_metadata(transaction, request, card, metadata, false).await?;
    update_parent_verdict(
        transaction,
        request,
        card,
        &recorded_at,
        head_sha,
        reviewed_number,
    )
    .await?;
    Ok(RecordedReviewVerdict {
        status: "recorded",
        verdict: request.verdict.as_str().to_owned(),
        reviewed_head_sha: head_sha.to_owned(),
        reviewed_at: recorded_at,
        acceptance_tests: request.acceptance_tests,
        rubric: request.rubric.clone(),
        self_review_rounds: None,
        note: None,
        card_revision: card.revision.saturating_add(1),
    })
}

fn require_pull_request_review_phase<'a>(
    context: &ReviewContext<'a>,
    has_pull_request: bool,
) -> Result<&'a str, ReviewVerdictError> {
    let Some(review_phase) = context.flow.pull_request_review.as_deref() else {
        return Err(ReviewVerdictError::NoPullRequestReviewPhase(
            context.board.name().to_owned(),
            context.card.stages.join(", "),
        ));
    };
    if context.stage != review_phase || !has_pull_request {
        let where_name = match context.board.phase(review_phase) {
            Some(phase) => phase.name.as_str(),
            None => review_phase,
        };
        return Err(ReviewVerdictError::NotPullRequestReview(
            where_name.to_owned(),
            context.card.stages.join(", "),
        ));
    }
    Ok(review_phase)
}

fn ensure_head_is_current(context: &ReviewContext<'_>) -> Result<(), ReviewVerdictError> {
    let current_head = known_head_sha(
        context
            .card
            .metadata
            .get("pullRequestHeadSha")
            .and_then(Value::as_str),
    );
    if let Some(current_head) = current_head.filter(|current| *current != context.head_sha) {
        return Err(ReviewVerdictError::StalePullRequestHead {
            provided: context.request.reviewed_head_sha.to_owned(),
            current: current_head,
        });
    }
    Ok(())
}

fn pull_request_review_metadata(
    context: &ReviewContext<'_>,
    recorded_at: &str,
    findings: Option<String>,
    reviewed_number: Option<i64>,
) -> Value {
    let mut metadata = match context.card.metadata.as_object() {
        Some(metadata) => metadata.clone(),
        None => Map::new(),
    };
    metadata.insert(
        "reviewVerdict".into(),
        context.request.verdict.as_str().into(),
    );
    metadata.insert("reviewedHeadSha".into(), context.head_sha.into());
    metadata.insert("reviewedContractVersion".into(), json!(context.request.reviewed_contract_version));
    metadata.insert("reviewedAt".into(), recorded_at.into());
    metadata.insert("reviewFindings".into(), findings.into());
    metadata.insert("reviewRubric".into(), json!(context.request.rubric));
    metadata.insert(
        "reviewAcceptanceTests".into(),
        json!(context.request.acceptance_tests),
    );
    metadata.remove("reviewCommentPosted");
    if let Some(number) = reviewed_number {
        metadata.insert("reviewedPullRequestNumber".into(), json!(number));
    }
    Value::Object(metadata)
}

async fn record_self_review(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    context: &ReviewContext<'_>,
    findings: Option<&str>,
) -> Result<RecordedReviewVerdict, ReviewVerdictError> {
    let ReviewContext {
        request,
        card,
        head_sha,
        ..
    } = *context;
    if request.tool_call_id.is_none_or(str::is_empty) {
        return Err(ReviewVerdictError::MissingToolCall);
    }
    let recorded_at = db_timestamp(transaction).await?;
    let rounds = self_review_rounds(context);
    let parked = request.verdict == ReviewVerdict::RequestChanges && rounds % 3.0 == 0.0;
    let to = self_review_target(context, parked);
    let metadata = self_review_metadata(context, &recorded_at, findings, rounds, parked, to);
    let mut merged = match card.metadata.as_object() {
        Some(metadata) => metadata.clone(),
        None => Map::new(),
    };
    merged.extend(metadata);
    write_card_metadata(transaction, request, card, Value::Object(merged), true).await?;
    Ok(RecordedReviewVerdict {
        status: "recorded",
        verdict: request.verdict.as_str().to_owned(),
        reviewed_head_sha: head_sha.to_owned(),
        reviewed_at: recorded_at,
        acceptance_tests: request.acceptance_tests,
        rubric: request.rubric.clone(),
        self_review_rounds: Some(rounds),
        note: (request.verdict == ReviewVerdict::RequestChanges)
            .then(|| format!("Factory moves the card to {to} once this run ends.")),
        card_revision: card.revision.saturating_add(1),
    })
}

fn self_review_rounds(context: &ReviewContext<'_>) -> f64 {
    let previous = match context
        .card
        .metadata
        .get("selfReviewRounds")
        .and_then(Value::as_f64)
    {
        Some(previous) => previous,
        None => 0.0,
    };
    if context.request.verdict == ReviewVerdict::RequestChanges {
        previous + 1.0
    } else {
        previous
    }
}

fn self_review_target<'a>(context: &ReviewContext<'a>, parked: bool) -> &'a str {
    let initial = context.board.initial_phase();
    if parked {
        return initial;
    }
    match context.flow.build.as_deref() {
        Some(build) => build,
        None => initial,
    }
}

fn self_review_metadata(
    context: &ReviewContext<'_>,
    recorded_at: &str,
    findings: Option<&str>,
    rounds: f64,
    parked: bool,
    to: &str,
) -> Map<String, Value> {
    let request = context.request;
    let mut metadata = Map::new();
    metadata.insert("selfReviewVerdict".into(), request.verdict.as_str().into());
    metadata.insert("selfReviewedHeadSha".into(), context.head_sha.into());
    metadata.insert("selfReviewedAt".into(), recorded_at.into());
    metadata.insert("selfReviewRubric".into(), json!(request.rubric));
    metadata.insert(
        "selfReviewAcceptanceTests".into(),
        json!(request.acceptance_tests),
    );
    metadata.insert(
        "selfReviewFindings".into(),
        findings.map_or(Value::Null, Value::from),
    );
    metadata.insert("selfReviewRounds".into(), json!(rounds));
    metadata.insert("selfReviewNeedsHuman".into(), json!(parked));
    if request.verdict == ReviewVerdict::RequestChanges {
        let reason = self_review_reason(context.head_sha, rounds, parked);
        metadata.insert(
            "phaseOutcome".into(),
            json!({
                "phase": context.stage,
                "outcome": if parked { "park" } else { "request-changes" },
                "to": to,
                "reason": reason,
                "source": "verdict",
                "at": recorded_at,
                "bindingId": request.binding_id
            }),
        );
    }
    metadata
}

fn self_review_reason(head_sha: &str, rounds: f64, parked: bool) -> String {
    if parked {
        format!(
            "Self-review requested changes {rounds} times; parked for a person to decide how to proceed."
        )
    } else {
        format!("Self-review requested changes on {head_sha} (round {rounds}).")
    }
}

async fn update_parent_verdict(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    request: ReviewVerdictRequest<'_>,
    card: &CardRow,
    recorded_at: &str,
    head_sha: &str,
    reviewed_number: Option<i64>,
) -> Result<(), ReviewVerdictError> {
    let Some(parent_id) = card.parent_work_item_id.as_deref() else {
        return Ok(());
    };
    let Some(parent) = lock_parent_card(transaction, request, card, parent_id).await? else {
        return Ok(());
    };
    let parent_board: String = parent.try_get("board")?;
    if !parent_board_exists(transaction, request, card, &parent_board).await? {
        return Ok(());
    }
    let parent_board =
        load_board(transaction, request.org_id, &card.project, &parent_board).await?;
    if board_flow(&parent_board).build.is_none() {
        return Ok(());
    }
    let metadata = parent_verdict_metadata(request, recorded_at, head_sha, reviewed_number);
    let parent_id: String = parent.try_get("id")?;
    sqlx::query(
        "UPDATE factory_board_items SET metadata = \
           (CASE WHEN jsonb_typeof(metadata) = 'object' THEN metadata ELSE '{}'::jsonb END) || $4::jsonb, \
           revision = revision + 1, updated_at = date_trunc('milliseconds', statement_timestamp()), \
           changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()), \
             date_trunc('milliseconds', changed_at) + interval '1 millisecond') \
         WHERE id::text = $1 AND org_id = $2 AND factory_project_id = $3",
    )
    .bind(parent_id)
    .bind(request.org_id)
    .bind(&card.project)
    .bind(Json(metadata))
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

async fn lock_parent_card(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    request: ReviewVerdictRequest<'_>,
    card: &CardRow,
    parent_id: &str,
) -> Result<Option<sqlx::postgres::PgRow>, ReviewVerdictError> {
    let parent = sqlx::query(
        "SELECT p.id::text AS id, COALESCE(p.board, 'work') AS board \
         FROM factory_board_items p WHERE p.id::text = $1 AND p.org_id = $2 \
           AND p.factory_project_id = $3 FOR UPDATE",
    )
    .bind(parent_id)
    .bind(request.org_id)
    .bind(&card.project)
    .fetch_optional(&mut **transaction)
    .await?;
    Ok(parent)
}

async fn parent_board_exists(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    request: ReviewVerdictRequest<'_>,
    card: &CardRow,
    parent_board: &str,
) -> Result<bool, ReviewVerdictError> {
    let has_parent_board: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_boards \
         WHERE org_id = $1 AND factory_project_id = $2 AND board_key = $3)",
    )
    .bind(request.org_id)
    .bind(&card.project)
    .bind(parent_board)
    .fetch_one(&mut **transaction)
    .await?;
    Ok(has_parent_board)
}

fn parent_verdict_metadata(
    request: ReviewVerdictRequest<'_>,
    recorded_at: &str,
    head_sha: &str,
    reviewed_number: Option<i64>,
) -> Value {
    let mut metadata = json!({
        "reviewVerdict": request.verdict.as_str(),
        "reviewedHeadSha": head_sha,
        "reviewedAt": recorded_at,
        "reviewAcceptanceTests": request.acceptance_tests,
        "reviewRubric": request.rubric
    });
    if let (Some(number), Some(metadata)) = (reviewed_number, metadata.as_object_mut()) {
        metadata.insert("reviewedPullRequestNumber".into(), json!(number));
    }
    metadata
}

async fn write_card_metadata(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    request: ReviewVerdictRequest<'_>,
    card: &CardRow,
    metadata: Value,
    self_review: bool,
) -> Result<(), ReviewVerdictError> {
    let updated = sqlx::query(
        "UPDATE factory_board_items SET metadata = $4, revision = revision + 1, \
           updated_at = date_trunc('milliseconds', statement_timestamp()), \
           changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()), \
             date_trunc('milliseconds', changed_at) + interval '1 millisecond') \
         WHERE id::text = $1 AND org_id = $2 AND factory_project_id = $3 AND revision = $5",
    )
    .bind(&card.id)
    .bind(request.org_id)
    .bind(&card.project)
    .bind(Json(metadata))
    .bind(card.revision)
    .execute(&mut **transaction)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(if self_review {
            ReviewVerdictError::SelfReviewRevisionConflict
        } else {
            ReviewVerdictError::ReviewRevisionConflict
        });
    }
    Ok(())
}

async fn db_timestamp(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT to_char(date_trunc('milliseconds', clock_timestamp()) AT TIME ZONE 'UTC', \
           'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')",
    )
    .fetch_one(&mut **transaction)
    .await
}

async fn bump_board_version(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: &str,
    project_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_board_versions (id, org_id, factory_project_id, version, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, gen_random_uuid()::text, \
           date_trunc('milliseconds', clock_timestamp())) \
         ON CONFLICT (org_id, factory_project_id) DO UPDATE \
           SET version = EXCLUDED.version, updated_at = EXCLUDED.updated_at",
    )
    .bind(org_id)
    .bind(project_id)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

fn contract_work_item(card: &CardRow) -> Value {
    let external_source = primary_source(&card.sources).map_or(Value::Null, |source| {
        let source_wire = json!({
            "sourceType": source["source_type"],
            "workspaceId": source["workspace_id"],
            "externalId": source["external_id"]
        });
        json!({
            "integrationId": source["integration_id"],
            "type": source["source_type"],
            "externalId": source_external_id(&source_wire),
            "workspaceId": source["workspace_id"]
        })
    });
    let sources = card
        .sources
        .iter()
        .map(|source| {
            json!({
                "sourceType": source["source_type"],
                "integrationId": source["integration_id"],
                "provider": source["provider"],
                "externalId": source["external_id"],
                "workspaceId": source["workspace_id"],
                "url": source["url"],
                "state": source["state"],
                "metadata": source["metadata"]
            })
        })
        .collect::<Vec<_>>();
    json!({
        "id": card.id,
        "source": work_item_branch_source(Some(&external_source)),
        "externalSource": external_source,
        "metadata": card.metadata,
        "parentWorkItemId": card.parent_work_item_id,
        "workItem": {
            "sources": sources,
            "metadata": card.source_metadata
        }
    })
}

fn reviewed_pull_request_number(card: &CardRow) -> Option<i64> {
    let item = contract_work_item(card);
    if scarlett_core::board_engine::factory_contract::is_pull_request_card(&item) {
        return crate::boards::semantics::reviewed_change_request(&item)?
            .get("number")
            .and_then(Value::as_i64);
    }
    let pull_request: PullRequestItem = match serde_json::from_value(item) {
        Ok(pull_request) => pull_request,
        Err(_) => return None,
    };
    let index = working_pull_request(&pull_request, None)?;
    let sources = pull_request.work_item?.sources?;
    let source = sources.get(index)?;
    pull_request_source_number(source).map(i64::from)
}

fn known_head_sha(value: Option<&str>) -> Option<String> {
    let value = value?;
    valid_head_sha(value).then(|| value.to_ascii_lowercase())
}

fn normalized_head_sha(value: &str) -> Result<String, ReviewVerdictError> {
    if valid_head_sha(value) {
        Ok(value.to_ascii_lowercase())
    } else {
        Err(ReviewVerdictError::InvalidHeadSha)
    }
}

fn valid_head_sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn normalize_findings(value: Option<&str>) -> Result<Option<String>, ReviewVerdictError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ReviewVerdictError::InvalidFindings);
    }
    let encoded_len = trimmed.encode_utf16().take(MAX_FINDINGS_UTF16 + 1).count();
    if encoded_len <= MAX_FINDINGS_UTF16 {
        return Ok(Some(trimmed.to_owned()));
    }
    let mut end = 0;
    let mut length = 0;
    let mut partial_surrogate = false;
    for (index, character) in trimmed.char_indices() {
        let next = length + character.len_utf16();
        if next > MAX_FINDINGS_UTF16 - 1 {
            partial_surrogate = next == MAX_FINDINGS_UTF16 && character.len_utf16() == 2;
            break;
        }
        length = next;
        end = index + character.len_utf8();
    }
    let mut truncated = String::with_capacity(end + 4);
    match trimmed.get(..end) {
        Some(prefix) => truncated.push_str(prefix),
        None => return Ok(Some(trimmed.to_owned())),
    }
    if partial_surrogate {
        truncated.push('�');
    }
    truncated.push('…');
    Ok(Some(truncated))
}

#[cfg(test)]
mod tests {
    use super::{
        CardRow, ReviewVerdictError, contract_work_item, normalize_findings, primary_source,
        reviewed_pull_request_number,
    };
    use serde_json::{Value, json};

    fn card(metadata: Value, sources: Vec<Value>) -> CardRow {
        let source_metadata =
            match primary_source(&sources).and_then(|source| source.get("metadata")) {
                Some(value) => value.clone(),
                None => json!({}),
            };
        CardRow {
            id: "card".into(),
            project: "project".into(),
            board: "work".into(),
            stages: vec!["review".into()],
            metadata,
            revision: 1,
            parent_work_item_id: None,
            source_metadata,
            sources,
        }
    }

    fn source(source_type: &str, number: i64, provider: &str, role: &str) -> Value {
        json!({
            "source_type": source_type,
            "provider": provider,
            "integration_id": provider,
            "external_id": format!("{source_type}:{number}"),
            "workspace_id": null,
            "role": role,
            "state": "open",
            "metadata": {"githubPullRequestNumber": number}
        })
    }

    fn pull_request(number: i64, provider: &str, role: &str) -> Value {
        source("pull-request", number, provider, role)
    }

    fn issue(provider: &str) -> Value {
        source("issue", 0, provider, "origin")
    }

    #[test]
    fn pointer_selects_the_reviewed_attached_pull_request() {
        let card = card(
            json!({"openPullRequestNumber": 12}),
            vec![
                issue("github"),
                pull_request(11, "github", "attached"),
                pull_request(12, "github", "attached"),
            ],
        );
        assert_eq!(reviewed_pull_request_number(&card), Some(12));
    }

    #[test]
    fn a_typed_card_records_the_replacement_not_its_closed_first_pull_request() {
        let mut closed = pull_request(1207, "github", "attached");
        closed["state"] = json!("closed");
        let card = card(
            json!({"openPullRequestNumber": 1208}),
            vec![closed, pull_request(1208, "github", "attached")],
        );
        assert_eq!(reviewed_pull_request_number(&card), Some(1208));
    }

    #[test]
    fn untrusted_attached_pull_request_is_not_selected_without_pointer() {
        let card = card(
            json!({"untrustedPullRequests": ["github:pull-request:11"]}),
            vec![
                issue("github"),
                pull_request(11, "github", "attached"),
                pull_request(12, "github", "attached"),
            ],
        );
        assert_eq!(reviewed_pull_request_number(&card), Some(12));
    }

    #[test]
    fn findings_trim_and_truncate_at_utf16_boundary() {
        let unchanged = normalize_findings(Some("  findings  "));
        assert!(matches!(unchanged, Ok(Some(findings)) if findings == "findings"));
        let input = format!("{}x", "😀".repeat(10_000));
        let truncated = normalize_findings(Some(&input))
            .expect("valid findings")
            .expect("present");
        assert_eq!(truncated.encode_utf16().count(), 20_000);
        assert!(truncated.ends_with('…'));
        assert!(matches!(
            normalize_findings(Some(" \t\n ")),
            Err(ReviewVerdictError::InvalidFindings)
        ));
    }

    #[test]
    fn contract_projection_keeps_stored_source_id_for_trust_keys() {
        let source = issue("github");
        let untrusted = pull_request(11, "github", "attached");
        let trusted = pull_request(12, "github", "attached");
        let card = card(
            json!({"untrustedPullRequests": ["github:pull-request:11"]}),
            vec![source, untrusted, trusted],
        );
        let item = contract_work_item(&card);
        assert_eq!(
            item["workItem"]["sources"][1]["externalId"],
            "pull-request:11"
        );
        assert_eq!(reviewed_pull_request_number(&card), Some(12));
        assert_eq!(item["source"], "github-issue");
    }
}
