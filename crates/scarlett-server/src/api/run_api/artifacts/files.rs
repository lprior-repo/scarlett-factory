use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::{Arc, Mutex, PoisonError};

use axum::Extension;
use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures_util::FutureExt as _;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::diff::{
    Commit, DiffFailure, Listing, blob_contents, blob_sizes, committed, failed, is_object_id,
    resolve, working_tree,
};
use super::git::GitWorkspace;
use super::patch::{PatchEntry, parse_section, split_sections};
use super::ports::{
    Access, ArtifactError, BaseCommit, Caller, FinalDiff, FinalDiffResult, ProjectId, RunId,
    StoredPatch,
};
use super::{ArtifactState, authenticated, invalid_query};

const FILE_BYTES_CAP: u64 = 256 * 1024;
const FILE_LINES_CAP: usize = 20_000;
const AGGREGATE_BYTES_CAP: u64 = 5 * 1024 * 1024;
const FILE_COUNT_CAP: usize = 200;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "lowercase")]
enum QueryScope {
    #[default]
    Committed,
    Uncommitted,
    All,
}

#[derive(Debug, Deserialize)]
pub(super) struct ListRunFilesParams {
    #[serde(rename = "page[limit]")]
    _page_limit: Option<u32>,
    #[serde(rename = "page[offset]")]
    _page_offset: Option<u32>,
    from_sha: Option<String>,
    to_sha: Option<String>,
    scope: Option<QueryScope>,
}

#[derive(Debug, Eq, PartialEq)]
enum Selection {
    Scope(QueryScope),
    Range { from: String, to: String },
}

impl ListRunFilesParams {
    fn selection(self) -> Result<Selection, ArtifactError> {
        validate_sha(self.from_sha.as_deref(), "from_sha")?;
        validate_sha(self.to_sha.as_deref(), "to_sha")?;
        match (self.from_sha, self.to_sha, self.scope) {
            (None, None, scope) => Ok(Selection::Scope(scope.unwrap_or_default())),
            (Some(from), Some(to), None) => Ok(Selection::Range { from, to }),
            (Some(_), Some(_), Some(_)) => Err(ArtifactError::bad_request(
                "`scope` cannot be combined with `from_sha` and `to_sha`.",
            )),
            _ => Err(ArtifactError::bad_request(
                "`from_sha` and `to_sha` must be supplied together.",
            )),
        }
    }
}

fn validate_sha(value: Option<&str>, name: &str) -> Result<(), ArtifactError> {
    let valid = value.is_none_or(|value| {
        (7..=40).contains(&value.len())
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    });
    if valid {
        Ok(())
    } else {
        Err(ArtifactError::bad_request(format!(
            "Invalid `{name}` query parameter: expected a 7-40 char hex SHA."
        )))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Symlink,
    Submodule,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum TruncationReason {
    FileTooLarge,
    BudgetExhausted,
}

#[derive(Debug, Serialize)]
struct DiffFile {
    name: String,
    contents: Option<String>,
}

#[derive(Debug, Serialize)]
struct FileDiff {
    old_file: DiffFile,
    new_file: DiffFile,
    change_kind: ChangeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    truncation_reason: Option<TruncationReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    binary: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sensitive: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unified_patch: Option<String>,
}

impl FileDiff {
    fn new(names: (String, String), change_kind: ChangeKind, contents: Option<&str>) -> Self {
        let file = |name| DiffFile {
            name,
            contents: contents.map(str::to_owned),
        };
        Self {
            old_file: file(names.0),
            new_file: file(names.1),
            change_kind,
            truncated: None,
            truncation_reason: None,
            binary: None,
            sensitive: None,
            unified_patch: None,
        }
    }

    fn truncate(&mut self, reason: TruncationReason) {
        self.truncated = Some(true);
        self.truncation_reason = Some(reason);
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
struct DiffStats {
    additions: u64,
    deletions: u64,
}

impl DiffStats {
    fn add(&mut self, additions: u64, deletions: u64) {
        self.additions = self.additions.saturating_add(additions);
        self.deletions = self.deletions.saturating_add(deletions);
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    Sandbox,
    FinalPatch,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
enum Scope {
    Committed,
    Uncommitted,
    All,
    Range,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum DegradedReason {
    SandboxGone,
}

#[derive(Debug, Serialize)]
struct RunFilesMeta {
    source: Source,
    scope: Scope,
    truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    files_omitted_by_budget: Option<usize>,
    total_changed: usize,
    stats: DiffStats,
    #[serde(skip_serializing_if = "Option::is_none")]
    to_sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to_sha_committed_at: Option<String>,
    degraded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    degraded_reason: Option<DegradedReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ignored_content_present: Option<bool>,
}

#[derive(Debug, Serialize)]
pub(super) struct RunFileList {
    data: Vec<FileDiff>,
    meta: RunFilesMeta,
}

struct Origin {
    source: Source,
    scope: Scope,
    to_sha: Option<String>,
    to_sha_committed_at: Option<Timestamp>,
    degraded_reason: Option<DegradedReason>,
    patch_truncated: bool,
    ignored_content_present: Option<bool>,
}

impl Origin {
    fn live(scope: Scope, head: Commit) -> Self {
        Self {
            source: Source::Sandbox,
            scope,
            to_sha: Some(head.sha),
            to_sha_committed_at: head.committed_at,
            degraded_reason: None,
            patch_truncated: false,
            ignored_content_present: None,
        }
    }

    fn respond(
        self,
        data: Vec<FileDiff>,
        total_changed: usize,
        omitted: usize,
        stats: DiffStats,
    ) -> RunFileList {
        let truncated = self.patch_truncated
            || total_changed > data.len()
            || data.iter().any(|file| file.truncated.unwrap_or_default());
        RunFileList {
            data,
            meta: RunFilesMeta {
                source: self.source,
                scope: self.scope,
                truncated,
                files_omitted_by_budget: (omitted > 0).then_some(omitted),
                total_changed,
                stats,
                to_sha: self.to_sha,
                to_sha_committed_at: self.to_sha_committed_at.map(|time| time.to_string()),
                degraded: self.degraded_reason.is_some(),
                degraded_reason: self.degraded_reason,
                ignored_content_present: self.ignored_content_present.filter(|present| *present),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct FlightKey {
    project: ProjectId,
    run_id: RunId,
    scope: QueryScope,
}

type Shared = Arc<Result<RunFileList, ArtifactError>>;
type Flight = watch::Receiver<Option<Shared>>;

#[derive(Clone, Default)]
pub struct FilesInFlight(Arc<Mutex<HashMap<FlightKey, Flight>>>);

struct ActiveFlight(FilesInFlight, FlightKey);

impl Drop for ActiveFlight {
    fn drop(&mut self) {
        let FilesInFlight(flights) = &self.0;
        flights.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.1);
    }
}

impl FilesInFlight {
    async fn share<F>(&self, key: FlightKey, materialize: F) -> Shared
    where
        F: Future<Output = Result<RunFileList, ArtifactError>> + Send + 'static,
    {
        let mut flight = {
            let mut flights = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(flight) = flights.get(&key) {
                flight.clone()
            } else {
                let (sender, flight) = watch::channel(None);
                flights.insert(key, flight.clone());
                drop(flights);
                let active = ActiveFlight(self.clone(), key);
                crate::units::background_tasks::spawn(async move {
                    let result = AssertUnwindSafe(materialize)
                        .catch_unwind()
                        .await
                        .unwrap_or_else(|_| {
                            tracing::error!("Run files materialization panicked");
                            Err(ArtifactError::internal(
                                "Run files materialization panicked.",
                            ))
                        });
                    drop(active);
                    sender.send_replace(Some(Arc::new(result)));
                });
                flight
            }
        };
        let shared = match flight.wait_for(Option::is_some).await {
            Ok(result) => result.clone(),
            Err(_) => None,
        };
        shared.unwrap_or_else(|| {
            Arc::new(Err(ArtifactError::internal(
                "Run files materialization channel closed.",
            )))
        })
    }
}

#[cfg(test)]
#[tokio::test]
async fn failed_materialization_releases_the_key_for_a_fresh_request() {
    let registry = FilesInFlight::default();
    let key = FlightKey {
        project: ProjectId(uuid::Uuid::nil()),
        run_id: RunId::from_uuid(uuid::Uuid::nil()),
        scope: QueryScope::Committed,
    };
    let first = registry.share(key, async { panic!("materializer failed") }).await;
    assert!(matches!(first.as_ref(), Err(error) if error.detail == "Run files materialization panicked."));
    let retry = registry.share(key, async { Err(ArtifactError::not_found("missing run")) }).await;
    assert!(matches!(retry.as_ref(), Err(error) if error.status == StatusCode::NOT_FOUND));
}

pub(super) async fn list_run_files(
    State(state): State<ArtifactState>,
    Path(id): Path<String>,
    params: Result<Query<ListRunFilesParams>, QueryRejection>,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    project_scope: Option<Extension<crate::units::contract::ProjectScope>>,
) -> Result<Response, ArtifactError> {
    let run_id = RunId::parse(&id)?;
    let caller = authenticated(principal, project_scope, run_id, Access::UserOnly)?;
    let Query(params) = params.map_err(invalid_query)?;
    let selection = params.selection()?;
    state.runs.projection(caller.clone(), run_id).await?;
    let project = caller.project;
    match selection {
        Selection::Range { from, to } => {
            let workspace = state.workspaces.open(&caller, run_id).await?;
            let head = resolve(workspace.as_ref(), &to).await?;
            match committed(workspace.as_ref(), &from, &head.sha).await {
                Ok(listing) => {
                    let list = live(
                        workspace.as_ref(),
                        listing,
                        Origin::live(Scope::Range, head),
                    );
                    Ok(Json(list.await?).into_response())
                }
                Err(DiffFailure::Refused) => {
                    Err(ArtifactError::bad_request("Invalid git diff range."))
                }
                Err(DiffFailure::Unavailable(error)) => Err(error),
            }
        }
        Selection::Scope(scope) => {
            let key = FlightKey {
                project,
                run_id,
                scope,
            };
            let owned = state.clone();
            let shared = state
                .files_in_flight
                .share(key, async move {
                    materialize(&owned, caller, run_id, scope).await
                })
                .await;
            match shared.as_ref() {
                Ok(list) => Ok(Json(list).into_response()),
                Err(error) => Err(error.clone()),
            }
        }
    }
}

async fn materialize(
    state: &ArtifactState,
    caller: Caller,
    run_id: RunId,
    scope: QueryScope,
) -> Result<RunFileList, ArtifactError> {
    let base = match state.bases.base_commit(&caller, run_id).await? {
        None => {
            return Err(ArtifactError::not_available(
                "Run base commit is not captured.",
            ));
        }
        Some(BaseCommit::Unavailable) => {
            return Err(ArtifactError::not_available(
                "Run base commit is not available.",
            ));
        }
        Some(BaseCommit::Captured(base)) => base,
    };
    if !is_object_id(&base) {
        return Err(ArtifactError::internal("Run base SHA is not valid."));
    }
    let result = async {
        let workspace = state.workspaces.open(&caller, run_id).await?;
        from_workspace(workspace.as_ref(), &base, scope).await
    }
    .await;
    let error = match result {
        Err(error)
            if matches!(
                error.status,
                StatusCode::CONFLICT | StatusCode::SERVICE_UNAVAILABLE
            ) =>
        {
            error
        }
        result => return result,
    };
    tracing::warn!(%run_id, status = error.status.as_u16(), "Run workspace was not readable");
    match state.final_diffs.final_diff(&caller, run_id).await? {
        None => Err(ArtifactError::not_available(
            "Run final diff is not captured yet.",
        )),
        Some(FinalDiffResult::Unavailable) => Err(ArtifactError::not_available(
            "Run final diff is not available.",
        )),
        Some(FinalDiffResult::Captured(stored)) => {
            from_stored(state, &caller, run_id, stored).await
        }
    }
}

async fn from_workspace(
    workspace: &dyn GitWorkspace,
    base: &str,
    scope: QueryScope,
) -> Result<RunFileList, ArtifactError> {
    let head = resolve(workspace, "HEAD").await?;
    let listing = match scope {
        QueryScope::Committed => committed(workspace, base, &head.sha).await,
        QueryScope::Uncommitted => working_tree(workspace, &head.sha).await,
        QueryScope::All => working_tree(workspace, base).await,
    }
    .map_err(|failure| match failure {
        DiffFailure::Refused => failed("git diff", "the compared commits are not available"),
        DiffFailure::Unavailable(error) => error,
    })?;
    match scope {
        QueryScope::Committed => {
            live(workspace, listing, Origin::live(Scope::Committed, head)).await
        }
        QueryScope::Uncommitted => Ok(patch_backed(
            listing.patch_entries()?,
            Origin::live(Scope::Uncommitted, head),
            false,
        )),
        QueryScope::All => Ok(patch_backed(
            listing.patch_entries()?,
            Origin::live(Scope::All, head),
            false,
        )),
    }
}

async fn from_stored(
    state: &ArtifactState,
    caller: &Caller,
    run_id: RunId,
    stored: FinalDiff,
) -> Result<RunFileList, ArtifactError> {
    let patch = match stored.patch {
        StoredPatch::Inline(patch) => patch,
        StoredPatch::Blob(hash) => {
            let bytes = state
                .store
                .read_blob(caller, run_id, &hash)
                .await
                .map_err(|_| {
                    tracing::error!(%run_id, "Final patch blob could not be read");
                    ArtifactError::internal("The saved final patch could not be read.")
                })?
                .ok_or_else(|| ArtifactError::internal("The saved final patch is missing."))?;
            String::from_utf8_lossy(&bytes).into_owned()
        }
    };
    let entries = split_sections(&patch)
        .into_iter()
        .map(parse_section)
        .collect();
    let cut_last = stored.patch_cut == Some(true);
    Ok(patch_backed(
        entries,
        Origin {
            source: Source::FinalPatch,
            scope: Scope::Committed,
            to_sha: stored.final_sha,
            to_sha_committed_at: Some(stored.concluded_at),
            degraded_reason: Some(DegradedReason::SandboxGone),
            patch_truncated: stored.truncated,
            ignored_content_present: stored.ignored_content_present,
        },
        cut_last,
    ))
}

fn patch_backed(
    entries: Vec<PatchEntry<'_>>,
    origin: Origin,
    incomplete_last: bool,
) -> RunFileList {
    let total = entries.len();
    let last = total.saturating_sub(1);
    let mut stats = DiffStats::default();
    let mut data = Vec::with_capacity(total.min(FILE_COUNT_CAP));
    let (mut bytes, mut omitted, mut exhausted) = (0_u64, 0_usize, false);
    for (index, entry) in entries.into_iter().enumerate() {
        let cut = incomplete_last && index == last;
        let sensitive = entry.sensitive();
        let special = matches!(entry.kind, ChangeKind::Symlink | ChangeKind::Submodule);
        let textual = !sensitive && !entry.binary && !special;
        if textual {
            stats.add(entry.additions, entry.deletions);
        }
        if data.len() == FILE_COUNT_CAP {
            continue;
        }
        let mut file = FileDiff::new((entry.old_name, entry.new_name), entry.kind, None);
        if sensitive {
            file.sensitive = Some(true);
        } else if entry.binary {
            file.binary = Some(true);
        } else if textual {
            let size = entry.text.map_or(u64::MAX, |text| {
                u64::try_from(text.len()).unwrap_or(u64::MAX)
            });
            let total = bytes.saturating_add(size);
            exhausted |= total > AGGREGATE_BYTES_CAP;
            if exhausted {
                omitted += 1;
                file.truncate(TruncationReason::BudgetExhausted);
            } else {
                bytes = total;
                file.unified_patch = entry.text.map(str::to_owned);
            }
        }
        if cut {
            file.unified_patch = None;
            file.truncate(TruncationReason::BudgetExhausted);
        }
        data.push(file);
    }
    origin.respond(data, total, omitted, stats)
}

#[cfg(test)]
mod capture_budget_tests {
    use super::super::patch::{parse_section, split_sections};
    use super::{Origin, Scope, Source, patch_backed};

    const COMPLETE: &str = "diff --git a/f.txt b/f.txt\nnew file mode 100644\n--- /dev/null\n+++ b/f.txt\n@@ -0,0 +1 @@\n+hello\n";
    const NEWLINE_CUT: &str = "diff --git a/f.txt b/f.txt\nnew file mode 100644\nxxxxxxxxxxxxxxx\n";
    const MID_LINE_CUT: &str = "diff --git a/f.txt b/f.txt\nnew file mode 100644\nyyyyyyyyyyyyyyyy";

    fn origin(truncated: bool) -> Origin {
        Origin {
            source: Source::FinalPatch,
            scope: Scope::Committed,
            to_sha: None,
            to_sha_committed_at: None,
            degraded_reason: None,
            patch_truncated: truncated,
            ignored_content_present: None,
        }
    }

    fn parse(patch: &str, truncated: bool, incomplete_last: bool) -> super::RunFileList {
        let entries = split_sections(patch)
            .into_iter()
            .map(parse_section)
            .collect();
        patch_backed(entries, origin(truncated), incomplete_last)
    }

    #[test]
    fn an_exact_budget_cut_at_a_newline_marks_the_last_file() {
        assert_eq!(NEWLINE_CUT.len(), 64);
        let list = parse(NEWLINE_CUT, true, true);
        let file = list.data.last().expect("one parsed file");
        assert_eq!(file.truncated, Some(true));
        assert_eq!(
            file.truncation_reason,
            Some(super::TruncationReason::BudgetExhausted)
        );
        assert!(file.unified_patch.is_none());
        assert!(list.meta.truncated);
    }

    #[test]
    fn an_exact_budget_cut_mid_line_marks_the_last_file() {
        assert_eq!(MID_LINE_CUT.len(), 64);
        assert!(!MID_LINE_CUT.ends_with('\n'));
        let list = parse(MID_LINE_CUT, true, true);
        let file = list.data.last().expect("one parsed file");
        assert_eq!(file.truncated, Some(true));
        assert_eq!(
            file.truncation_reason,
            Some(super::TruncationReason::BudgetExhausted)
        );
        assert!(file.unified_patch.is_none());
        assert!(list.meta.truncated);
    }

    #[test]
    fn a_complete_patch_at_the_same_budget_is_not_cut() {
        let patch = "diff --git a/aa b/aa\n--- a/aa\n+++ b/aa\n@@ -1 +1 @@\n-a\n+bbbbbbbb\n";
        assert_eq!(patch.len(), 64);
        let list = parse(patch, false, false);
        let file = list.data.last().expect("one parsed file");
        assert_eq!(file.truncated, None);
        assert!(file.unified_patch.is_some());
        assert!(!list.meta.truncated);
    }

    #[test]
    fn a_complete_patch_below_the_budget_is_not_cut() {
        let list = parse(COMPLETE, false, false);
        let file = list.data.last().expect("one parsed file");
        assert_eq!(file.truncated, None);
        assert_eq!(file.unified_patch.as_deref(), Some(COMPLETE));
        assert!(!list.meta.truncated);
    }

    #[test]
    fn unrelated_truncation_does_not_mark_a_complete_file() {
        let list = parse(COMPLETE, true, false);
        let file = list.data.last().expect("one parsed file");
        assert_eq!(file.truncated, None);
        assert_eq!(file.unified_patch.as_deref(), Some(COMPLETE));
        assert!(list.meta.truncated);
    }
}

enum Side {
    Absent,
    Blob { id: String, size: u64 },
    TooLarge,
}

impl Side {
    fn new(id: Option<&str>, sizes: &HashMap<String, u64>) -> Self {
        match id {
            None => Self::Absent,
            Some(id) => match sizes.get(id) {
                Some(size) if *size <= FILE_BYTES_CAP => Self::Blob {
                    id: id.to_owned(),
                    size: *size,
                },
                _ => Self::TooLarge,
            },
        }
    }

    fn size(&self) -> u64 {
        match self {
            Self::Blob { size, .. } => *size,
            Self::Absent | Self::TooLarge => 0,
        }
    }

    fn contents<'a>(&self, contents: &'a HashMap<String, Vec<u8>>) -> Option<&'a str> {
        match self {
            Self::Absent => Some(""),
            Self::Blob { id, .. } => std::str::from_utf8(contents.get(id)?)
                .ok()
                .filter(|text| text.lines().count() <= FILE_LINES_CAP),
            Self::TooLarge => None,
        }
    }
}

async fn live(
    workspace: &dyn GitWorkspace,
    listing: Listing,
    origin: Origin,
) -> Result<RunFileList, ArtifactError> {
    let total = listing.changes.len();
    let mut stats = DiffStats::default();
    let mut data = Vec::with_capacity(total.min(FILE_COUNT_CAP));
    let mut textual = Vec::new();
    for change in &listing.changes {
        let kind = change.kind();
        let special = matches!(kind, ChangeKind::Symlink | ChangeKind::Submodule);
        let mut file = FileDiff::new(change.names(), kind, Some(""));
        let (additions, deletions, binary) = listing
            .numstat
            .get(change.path())
            .copied()
            .unwrap_or_default();
        if change.sensitive() {
            file.sensitive = Some(true);
        } else if binary && !special {
            file.binary = Some(true);
        } else if !special {
            stats.add(additions.unwrap_or_default(), deletions.unwrap_or_default());
            if data.len() < FILE_COUNT_CAP {
                textual.push((data.len(), change.blobs()));
            }
        }
        if data.len() < FILE_COUNT_CAP {
            data.push(file);
        }
    }
    let wanted = unique(
        textual
            .iter()
            .flat_map(|(_, (old, new))| [*old, *new])
            .flatten(),
    );
    let sizes = blob_sizes(workspace, &wanted).await?;
    let (mut bytes, mut omitted) = (0_u64, 0_usize);
    let mut sides = Vec::with_capacity(textual.len());
    for (index, (old, new)) in textual {
        let (old, new) = (Side::new(old, &sizes), Side::new(new, &sizes));
        if matches!(old, Side::TooLarge) || matches!(new, Side::TooLarge) {
            data[index].truncate(TruncationReason::FileTooLarge);
            continue;
        }
        let total = bytes.saturating_add(old.size()).saturating_add(new.size());
        if total > AGGREGATE_BYTES_CAP {
            omitted += 1;
            data[index].truncate(TruncationReason::BudgetExhausted);
            continue;
        }
        bytes = total;
        sides.push((index, old, new));
    }
    let wanted = unique(sides.iter().flat_map(|(_, old, new)| {
        [old, new].into_iter().filter_map(|side| match side {
            Side::Blob { id, .. } => Some(id.as_str()),
            Side::Absent | Side::TooLarge => None,
        })
    }));
    let contents = blob_contents(workspace, &wanted, bytes).await?;
    for (index, old, new) in &sides {
        let file = &mut data[*index];
        if let (Some(old), Some(new)) = (old.contents(&contents), new.contents(&contents)) {
            file.old_file.contents = Some(old.to_owned());
            file.new_file.contents = Some(new.to_owned());
        } else {
            file.truncate(TruncationReason::FileTooLarge);
        }
    }
    Ok(origin.respond(data, total, omitted, stats))
}

fn unique<'a>(values: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    values.filter(|value| seen.insert(*value)).collect()
}

#[cfg(test)]
#[path = "files-stat-tests.rs"]
mod stat_tests;

#[cfg(test)]
mod tests {
    use super::validate_sha;

    #[test]
    fn range_shas_are_bounded_lowercase_hex() {
        assert!(validate_sha(Some("abc1234"), "from_sha").is_ok());
        assert!(validate_sha(Some("ABC1234"), "from_sha").is_err());
        assert!(validate_sha(Some("abc123"), "from_sha").is_err());
        assert!(validate_sha(Some("gbc1234"), "from_sha").is_err());
        assert!(validate_sha(Some("0123456789abcdef0123456789abcdef01234567"), "from_sha").is_ok());
        assert!(
            validate_sha(
                Some("0123456789abcdef0123456789abcdef012345678"),
                "from_sha"
            )
            .is_err()
        );
    }
}
