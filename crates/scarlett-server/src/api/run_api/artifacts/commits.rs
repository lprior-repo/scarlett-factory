use std::collections::BTreeMap;
use std::num::NonZeroU64;

use axum::Extension;
use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::diff::{failed, is_object_id, resolve, run};
use super::git::{GitCommand, GitWorkspace};
use super::ports::{Access, ArtifactError, BaseCommit, RunId};
use super::{ArtifactState, authenticated, invalid_query};

const COMMIT_LIMIT: u64 = 100;
const LOG_LIMIT: usize = 16 * 1024 * 1024;
const LOG_FORMAT: &str =
    "--format=tformat:%H%x00%T%x00%P%x00%an%x00%ae%x00%aI%x00%cn%x00%ce%x00%cI%x00%B";

#[derive(Debug, Deserialize)]
pub(super) struct ListRunCommitsParams {
    limit: Option<NonZeroU64>,
}

#[derive(Debug, Serialize)]
struct RunCommitParent {
    sha: String,
    short_sha: String,
}

#[derive(Debug, Serialize)]
struct RunCommitPerson {
    name: String,
    email: String,
    date: Option<String>,
}

#[derive(Debug, Serialize)]
struct RunCommit {
    sha: String,
    short_sha: String,
    parents: Vec<RunCommitParent>,
    author: RunCommitPerson,
    committer: RunCommitPerson,
    subject: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<String>,
    message: String,
    trailers: BTreeMap<String, String>,
    tree_sha: Option<String>,
}

#[derive(Debug, Serialize)]
struct RunCommitsMeta {
    source: &'static str,
    base_sha: String,
    head_sha: String,
    limit: u64,
    total_returned: usize,
    truncated: bool,
}

#[derive(Debug, Serialize)]
struct RunCommitList {
    data: Vec<RunCommit>,
    meta: RunCommitsMeta,
}

pub(super) async fn list_run_commits(
    State(state): State<ArtifactState>,
    Path(id): Path<String>,
    params: Result<Query<ListRunCommitsParams>, QueryRejection>,
    principal: Option<Extension<crate::units::contract::ApiPrincipal>>,
    project_scope: Option<Extension<crate::units::contract::ProjectScope>>,
) -> Result<Response, ArtifactError> {
    let run_id = RunId::parse(&id)?;
    let caller = authenticated(principal, project_scope, run_id, Access::UserOnly)?;
    let Query(params) = params.map_err(invalid_query)?;
    let limit = params
        .limit
        .map_or(COMMIT_LIMIT, |limit| limit.get().min(COMMIT_LIMIT));
    state.runs.projection(caller.clone(), run_id).await?;
    let base_sha = match state.bases.base_commit(&caller, run_id).await? {
        None => {
            return Err(ArtifactError::new(
                StatusCode::CONFLICT,
                "Run has no base SHA.",
            ));
        }
        Some(BaseCommit::Unavailable) => {
            return Err(ArtifactError::not_available(
                "Run base commit is not available.",
            ));
        }
        Some(BaseCommit::Captured(base)) => base,
    };
    if !is_object_id(&base_sha) {
        return Err(ArtifactError::internal("Run base SHA is not valid."));
    }
    let workspace = state.workspaces.open(&caller, run_id).await?;
    let head_sha = resolve(workspace.as_ref(), "HEAD").await?.sha;
    let mut data = history(workspace.as_ref(), &base_sha, &head_sha, limit).await?;
    let kept = usize::try_from(limit).unwrap_or(usize::MAX);
    let truncated = data.len() > kept;
    data.truncate(kept);
    Ok(Json(RunCommitList {
        meta: RunCommitsMeta {
            source: "sandbox",
            base_sha,
            head_sha,
            limit,
            total_returned: data.len(),
            truncated,
        },
        data,
    })
    .into_response())
}

async fn history(
    workspace: &dyn GitWorkspace,
    base: &str,
    head: &str,
    limit: u64,
) -> Result<Vec<RunCommit>, ArtifactError> {
    let count = format!("--max-count={}", limit.saturating_add(1));
    let range = format!("{base}..{head}");
    let output = run(
        workspace,
        "git log",
        GitCommand::new(
            &[
                "log",
                "-z",
                "--first-parent",
                "--reverse",
                "--no-show-signature",
                "--no-notes",
                "--no-color",
                "--encoding=UTF-8",
                LOG_FORMAT,
                &count,
                "--end-of-options",
                &range,
                "--",
            ],
            LOG_LIMIT,
        ),
    )
    .await?;
    if !output.success {
        return Err(failed("git log", "the compared commits are not available"));
    }
    if output.stdout_truncated {
        return Err(failed("git log", "output is too large"));
    }
    parse_log(&String::from_utf8_lossy(&output.stdout))
        .ok_or_else(|| failed("git log", "output could not be read"))
}

fn parse_log(output: &str) -> Option<Vec<RunCommit>> {
    if output.is_empty() {
        return Some(Vec::new());
    }
    let fields = output.strip_suffix('\0')?.split('\0').collect::<Vec<_>>();
    let (commits, rest) = fields.as_chunks::<10>();
    if !rest.is_empty() {
        return None;
    }
    commits.iter().map(run_commit).collect()
}

fn run_commit(fields: &[&str; 10]) -> Option<RunCommit> {
    let [
        sha,
        tree,
        parents,
        author,
        author_email,
        authored,
        committer,
        committer_email,
        committed,
        message,
    ] = fields;
    if !is_object_id(sha) {
        return None;
    }
    let message = message.trim_end_matches('\n');
    let (subject, body) = split_message(message);
    Some(RunCommit {
        sha: (*sha).to_owned(),
        short_sha: short(sha),
        parents: parents
            .split_ascii_whitespace()
            .map(|parent| RunCommitParent {
                sha: parent.to_owned(),
                short_sha: short(parent),
            })
            .collect(),
        author: person(author, author_email, authored),
        committer: person(committer, committer_email, committed),
        subject,
        body,
        message: message.to_owned(),
        trailers: trailers(message),
        tree_sha: (!tree.is_empty()).then(|| (*tree).to_owned()),
    })
}

fn short(sha: &str) -> String {
    sha.chars().take(7).collect()
}

fn person(name: &str, email: &str, date: &str) -> RunCommitPerson {
    RunCommitPerson {
        name: name.to_owned(),
        email: email.to_owned(),
        date: date.parse::<Timestamp>().ok().map(|date| date.to_string()),
    }
}

fn split_message(message: &str) -> (String, Option<String>) {
    let mut lines = message.lines();
    let subject = lines.next().unwrap_or_default().to_owned();
    let body = lines.collect::<Vec<_>>().join("\n");
    let body = body.trim();
    (subject, (!body.is_empty()).then(|| body.to_owned()))
}

fn trailers(message: &str) -> BTreeMap<String, String> {
    let Some((_, block)) = message.trim_end().rsplit_once("\n\n") else {
        return BTreeMap::new();
    };
    let mut found = BTreeMap::new();
    for line in block.lines().rev() {
        let Some((key, value)) = line.split_once(':') else { break; };
        if key.is_empty()
            || !key.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            break;
        }
        found.entry(key.to_owned()).or_insert_with(|| value.trim().to_owned());
    }
    found
}

#[cfg(test)]
mod tests {
    use super::trailers;

    #[test]
    fn terminal_trailers_require_a_separate_paragraph() {
        assert!(trailers("").is_empty());
        assert!(trailers("Checkpoint: subject").is_empty());
        let found = trailers("Subject\n\nPlain prose\nCheckpoint: saved");
        assert_eq!(found.get("Checkpoint").map(String::as_str), Some("saved"));
        let found = trailers("Subject\n\nCheckpoint: old\nReviewed-by: Reviewer\nCheckpoint: new\n");
        assert_eq!(found.get("Checkpoint").map(String::as_str), Some("new"));
        assert_eq!(found.get("Reviewed-by").map(String::as_str), Some("Reviewer"));
        let found = trailers("Subject\n\nCheckpoint: only\n");
        assert_eq!(found.get("Checkpoint").map(String::as_str), Some("only"));
    }

    #[test]
    fn missing_checkpoint_trailer_is_absent() {
        let found = trailers("Commit\n\nSigned-off-by: A B <a@b>\n");
        assert_eq!(found.get("Signed-off-by").map(String::as_str), Some("A B <a@b>"));
        assert_eq!(found.get("Checkpoint"), None);
    }

    #[test]
    fn trailers_stop_at_the_paragraph_and_ignore_prose() {
        let found =
            trailers("Subject: kept out\n\nbody text\n\nRun-Id: 7\nReviewed-by: A B <a@b>\n");
        assert_eq!(found.len(), 2);
        assert_eq!(found["Run-Id"], "7");
        assert_eq!(found["Reviewed-by"], "A B <a@b>");
        assert!(trailers("fix things\n\nsee: this\nplain prose").is_empty());
    }
}
