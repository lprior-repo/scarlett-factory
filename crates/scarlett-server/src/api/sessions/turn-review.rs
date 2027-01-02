use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, atomic::Ordering};
use std::time::Duration;

use scarlett_runtime::pg::factory_review_verdict::{
    AcceptanceTestCheck, AcceptanceTestReview, ReviewVerdict, ReviewVerdictRequest,
    record_review_verdict,
};
use scarlett_runtime::run_start::checkout::{Checkout, ReviewChange, validate_revision};
use scarlett_runtime::run_start::session::RunBinding;
use scarlett_runtime::sandbox::supervisor::{self, SourceMutation};
use scarlett_runtime::sandbox::{
    AllowedRoots, JobOutcome, JobRequest, JobSpec, JobStatus, ResourceLimits, Toolchain,
};
use scarlett_runtime::turn::{controller_chat::CancelFlag, sandbox_tool_runner::RunnerLimits};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::feed_events::Feed;
use super::github_collaborator::{GithubTokenAuth, PullRequest};

pub(super) const SKILL: &str = "factory-review";
pub(super) const SOURCE: &str = "factory_review_source";
pub(super) const VERDICT: &str = "factory_record_review_verdict";
const MUTATION: &str = "factory_review_mutation";

#[path = "turn-review-pages.rs"]
mod pages;
#[path = "turn-review-rubric.rs"]
pub(in crate::units) mod rubric;
#[path = "turn-review-tests-only.rs"]
mod test_changes;

const OPEN_ATTEMPTS: u32 = 3;
const MAX_FINDINGS_CHARS: usize = 6000;

pub(super) async fn open_pull_request(
    checkout: &Checkout,
    card: &str,
    branch: &str,
    commit: &str,
    message: &str,
) -> Result<Option<PullRequest>, String> {
    let (Some(base), Some(slug)) = (
        checkout.base_branch(),
        checkout.remote_url().and_then(github_slug),
    ) else {
        return Ok(None);
    };
    let token = checkout
        .remote_token()?
        .ok_or("the repository has no GitHub credential")?;
    let auth = GithubTokenAuth::new(token, None).map_err(|error| error.to_string())?;
    let access = auth.write_access();
    let (title, payload) = pull_request_payload(card, branch, base, message);
    for attempt in 1..=OPEN_ATTEMPTS {
        if let Some(pull) = access.create_pull(slug, &payload, commit).await {
            return Ok(Some(pull));
        }
        if let Some(pull) = access.existing_pull(slug, branch, base, commit).await {
            return Ok(Some(pull));
        }
        tracing::warn!(attempt, %title, "pull request could not be opened");
        if attempt < OPEN_ATTEMPTS {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
    Err("GitHub did not open the pull request".to_owned())
}

pub(super) async fn close_replaced_pull_requests(
    pool: &PgPool,
    checkout: &Checkout,
    project: &str,
    card: &str,
    pull: &PullRequest,
) -> Result<(), String> {
    let number = i64::try_from(pull.number).map_err(|error| error.to_string())?;
    let replaced = retire_replaced_sources(pool, project, card, number)
        .await
        .map_err(|error| error.to_string())?;
    if replaced.is_empty() {
        return Ok(());
    }
    let slug = checkout
        .remote_url()
        .and_then(github_slug)
        .ok_or("the repository is not on GitHub")?;
    let token = checkout
        .remote_token()?
        .ok_or("the repository has no GitHub credential")?;
    let auth = GithubTokenAuth::new(token, None).map_err(|error| error.to_string())?;
    let access = auth.write_access();
    for old in replaced {
        if !access.close_pull(slug, old, pull.number).await {
            tracing::warn!(
                old,
                new = number,
                "replaced pull request could not be closed"
            );
        }
    }
    Ok(())
}

async fn retire_replaced_sources(
    pool: &PgPool,
    project: &str,
    card: &str,
    number: i64,
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar(
        "UPDATE factory_work_item_sources
         SET state = 'closed', metadata = metadata || '{\"state\":\"closed\"}'::jsonb,
             revision = revision + 1, updated_at = now()
         WHERE org_id = 'local' AND factory_project_id = $1
           AND work_item_id = (SELECT work_item_id FROM factory_board_items
               WHERE org_id = 'local' AND factory_project_id = $1 AND id::text = $2)
           AND source_type = 'pull-request' AND state = 'open'
           AND metadata->'factoryAuthored' = 'true'::jsonb
           AND (metadata->>'githubPullRequestNumber')::bigint <> $3
         RETURNING (metadata->>'githubPullRequestNumber')::bigint",
    )
    .bind(project)
    .bind(card)
    .bind(number)
    .fetch_all(pool)
    .await
}

fn github_slug(remote: &str) -> Option<&str> {
    let path = remote.strip_prefix("https://github.com/")?;
    Some(path.strip_suffix(".git").unwrap_or(path))
}

fn pull_request_payload<'a>(
    card: &str,
    branch: &str,
    base: &str,
    message: &'a str,
) -> (&'a str, Value) {
    let (title, details) = message
        .trim()
        .split_once('\n')
        .unwrap_or((message.trim(), ""));
    let details = details.trim();
    let origin = format!(
        "Opened by Scarlett for card {card}. The independent verifier ran this change's tests before it was pushed."
    );
    let body = if details.is_empty() {
        origin
    } else {
        format!("{details}\n\n{origin}")
    };
    (
        title,
        json!({"title":title.trim(),"body":body,"head":branch,"base":base}),
    )
}

pub(super) async fn pull_request_head(
    pool: &PgPool,
    binding: &RunBinding,
) -> Result<Option<String>, sqlx::Error> {
    let head = sqlx::query_scalar::<_, Option<String>>(
        "SELECT b.metadata->>'pullRequestHeadSha'
         FROM factory_run_bindings r JOIN factory_board_items b
           ON b.org_id = r.org_id AND b.factory_project_id = r.factory_project_id
             AND b.id::text = r.work_item_id
         WHERE r.id::text = $1 AND r.org_id = 'local' AND r.status = 'active'",
    )
    .bind(&binding.id)
    .fetch_optional(pool)
    .await?;
    Ok(head
        .flatten()
        .filter(|head| validate_revision(head).is_ok()))
}

pub(super) struct ReviewTools {
    pool: PgPool,
    binding: RunBinding,
    project: String,
    card: String,
    offered: Vec<String>,
    change: ReviewChange,
    progress: Mutex<Option<usize>>,
    roots: AllowedRoots,
    toolchain: Option<Toolchain>,
    cancel: CancelFlag,
    needs_mutation: bool,
    test_diff: test_changes::TestDiff,
    mutation_head: Mutex<Option<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mutation<'a> {
    file: &'a str,
    from: &'a str,
    to: &'a str,
    package: &'a str,
    test: &'a str,
    directory: Option<PathBuf>,
    occurrences: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(rename_all = "camelCase")]
struct Verdict<'a> {
    verdict: &'a str,
    findings: &'a str,
    reviewed_head_sha: &'a str,
    acceptance_tests: AcceptanceTestReview,
    rubric: scarlett_core::review_rubric::ReviewRubric,
}

fn validate_approval_test_evidence(
    needs_mutation: bool,
    verdict: ReviewVerdict,
    evidence: Option<&str>,
    head: &str,
) -> Result<(), String> {
    if verdict != ReviewVerdict::Approve || !needs_mutation || evidence == Some(head) {
        return Ok(());
    }
    Err("Approving this change requires observed mutation evidence: use factory_review_mutation to run the same named test on the head and on a mutation of the production rule.".into())
}

fn validate_test_claims(
    diff: &test_changes::TestDiff,
    claims: &AcceptanceTestReview,
) -> Result<(), String> {
    if claims.weakened == AcceptanceTestCheck::Clear && !diff.removed.is_empty() {
        return Err(format!(
            "acceptance tests cannot be reported as not weakened: this change removes {}",
            diff.removed.join(", ")
        ));
    }
    if claims.skipped == AcceptanceTestCheck::Clear && !diff.ignored.is_empty() {
        return Err(format!(
            "acceptance tests cannot be reported as not skipped: this change ignores {}",
            diff.ignored.join(", ")
        ));
    }
    Ok(())
}

fn exact_result(outcome: &JobOutcome, test: &str, passed: bool) -> bool {
    if if passed {
        outcome.status != JobStatus::Succeeded
    } else {
        outcome.status != (JobStatus::Failed { code: Some(101) })
    } {
        return false;
    }
    let result = if passed { "ok" } else { "FAILED" };
    let expected = format!("test {test} ... {result}");
    let mut named = outcome
        .stdout
        .lines()
        .filter(|line| line.starts_with("test ") && line.contains(" ... "));
    if named.next() != Some(expected.as_str()) || named.next().is_some() {
        return false;
    }
    let expected = if passed {
        "test result: ok. 1 passed; 0 failed; 0 ignored;"
    } else {
        "test result: FAILED. 0 passed; 1 failed; 0 ignored;"
    };
    outcome
        .stdout
        .lines()
        .any(|line| line.starts_with(expected))
}

fn source_mutation(root: &Path, input: &Mutation<'_>) -> Result<SourceMutation, String> {
    let relative = Path::new(input.file);
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
        || relative.extension().and_then(|ext| ext.to_str()) != Some("rs")
        || test_changes::is_test_path(input.file)
    {
        return Err("mutation file must be a relative production Rust source path".into());
    }
    let occurrences = input.occurrences.unwrap_or(1);
    if input.from.is_empty()
        || input.from == input.to
        || input.from.len() > 4096
        || input.to.len() > 4096
        || !(1..=32).contains(&occurrences)
    {
        return Err("mutation must specify a bounded, nonempty literal change".into());
    }
    let root = root.canonicalize().map_err(|error| error.to_string())?;
    let file = root.join(relative);
    let resolved = file.canonicalize().map_err(|error| error.to_string())?;
    let metadata = fs::metadata(&resolved).map_err(|error| error.to_string())?;
    if resolved != file || !metadata.is_file() || metadata.len() > 1024 * 1024 {
        return Err(
            "mutation file must be a regular source file of at most 1 MiB, without symlinks".into(),
        );
    }
    let original = fs::read_to_string(&resolved).map_err(|error| error.to_string())?;
    if original.matches(input.from).take(occurrences + 1).count() != occurrences {
        return Err(format!(
            "expected exactly {occurrences} literal matches in {}",
            input.file
        ));
    }
    let replacement = original.replace(input.from, input.to);
    let before =
        test_changes::rust_parts(&original).ok_or("cannot parse the original Rust source")?;
    let after =
        test_changes::rust_parts(&replacement).ok_or("mutation must remain valid Rust syntax")?;
    if before.production == after.production || before.tests != after.tests {
        return Err("mutation must change production Rust without changing inline tests".into());
    }
    Ok(SourceMutation {
        file: relative.into(),
        original,
        replacement,
    })
}

pub(super) struct RecordedVerdict {
    pub(super) approved: bool,
    pub(super) findings: String,
    pub(super) card_revision: i32,
}

/// The target branch of the card's GitLab merge request, which its review
/// diffs against. Cards without one return `None` and keep the parent range.
pub(super) async fn merge_request_base_branch(
    pool: &PgPool,
    project: &str,
    card: &str,
) -> Result<Option<String>, String> {
    let sources: Vec<(bool, Option<String>)> = sqlx::query_as(
        "SELECT COALESCE(s.state = 'open', false), s.metadata->>'baseBranch'
         FROM factory_board_items b
         JOIN factory_work_item_sources s ON s.org_id = b.org_id
           AND s.factory_project_id = b.factory_project_id AND s.work_item_id = b.work_item_id
         WHERE b.org_id = 'local' AND b.factory_project_id = $1 AND b.id::text = $2
           AND s.integration_id = 'gitlab' AND s.source_type = 'pull-request'",
    )
    .bind(project)
    .bind(card)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let mut open = sources.iter().filter(|(open, _)| *open);
    let base = match (sources.as_slice(), open.next(), open.next()) {
        ([], ..) => return Ok(None),
        ([(_, base)], ..) | (_, Some((_, base)), None) => base,
        _ => {
            return Err(format!(
                "card {card} has several merge requests; none is the one to review"
            ));
        }
    };
    base.as_deref()
        .map(str::trim)
        .filter(|branch| !branch.is_empty())
        .map(|branch| Some(branch.to_owned()))
        .ok_or_else(|| format!("the merge request of card {card} has no target branch"))
}

impl ReviewTools {
    pub(super) async fn prepare(
        pool: &PgPool,
        binding: &RunBinding,
        checkout: &Checkout,
        cancel: CancelFlag,
    ) -> Result<Option<Self>, String> {
        let granted = sqlx::query_as::<_, (String, String, Value)>(
            "SELECT b.factory_project_id, b.id::text, COALESCE(p.tools, '[]'::jsonb)
             FROM factory_run_bindings r
             JOIN factory_board_items b
               ON b.org_id = r.org_id AND b.factory_project_id = r.factory_project_id
                 AND b.id::text = r.work_item_id
             JOIN board_phases p
               ON p.org_id = b.org_id AND p.factory_project_id = b.factory_project_id
                 AND p.board_key = b.board AND b.stages = jsonb_build_array(p.phase_key)
             WHERE r.org_id = 'local' AND r.status = 'active' AND r.id::text = $1
               AND r.thread_id = $2 AND r.session_id = $3 AND r.resource_id = $4
               AND p.kind = 'working' AND p.runner->>'context' = r.role
               AND b.metadata->>'pullRequestHeadSha' = $5",
        )
        .bind(&binding.id)
        .bind(&binding.thread_id)
        .bind(&binding.session_id)
        .bind(&binding.resource_id)
        .bind(checkout.observed_parent())
        .fetch_optional(pool)
        .await
        .map_err(|error| error.to_string())?;
        let Some((project, card, tools)) = granted else {
            return Ok(None);
        };
        let mut offered: Vec<String> = [SOURCE, VERDICT]
            .into_iter()
            .filter(|name| {
                tools
                    .as_array()
                    .is_some_and(|tools| tools.iter().any(|tool| tool == name))
            })
            .map(str::to_owned)
            .collect();
        if offered.is_empty() {
            return Ok(None);
        }
        // A merge request review diffs against its merge base with the target
        // branch; other cards keep the parent-commit range.
        let base_branch = merge_request_base_branch(pool, &project, &card).await?;
        if base_branch.is_some() && !offered.iter().any(|name| name == SOURCE) {
            return Err("GitLab merge request review requires factory_review_source".into());
        }
        let change = checkout.review_change(base_branch.as_deref()).await?;
        let mut test_diff = test_changes::TestDiff::default();
        let needs_mutation = test_changes::requires_mutation(
            &change,
            |revision, path| checkout.review_file_at(revision, path),
            &mut test_diff,
        );
        if offered.iter().any(|name| name == VERDICT) {
            offered.push(MUTATION.to_owned());
        }
        Ok(Some(Self {
            pool: pool.clone(),
            binding: binding.clone(),
            project,
            card,
            offered,
            change,
            roots: checkout.roots.clone(),
            toolchain: checkout.toolchain(),
            cancel,
            needs_mutation,
            test_diff,
            progress: Mutex::new(None),
            mutation_head: Mutex::new(None),
        }))
    }

    pub(super) fn offers(&self, name: &str) -> bool {
        self.offered.iter().any(|offered| offered == name)
    }

    pub(super) fn schemas(&self) -> impl Iterator<Item = Value> + '_ {
        self.offered.iter().map(|name| {
            if name == SOURCE {
                json!({"type":"function","function":{
                    "name":SOURCE,
                    "description":"Required before recording a verdict. Call with {} first. Read each unified diff page, then pass nextOffset as offset until nextOffset is null. The repository tools read files at this head commit.",
                    "parameters":{"type":"object","properties":{"offset":{"type":"integer","minimum":0}},"required":[],"additionalProperties":false}
                }})
            } else if name == MUTATION {
                json!({"type":"function","function":{
                    "name":MUTATION,
                    "description":"Run one exact Rust test at the reviewed head, then run it with a literal production-rule change in a private sandbox snapshot. Approval evidence is recorded only if that test passes on head and fails on the mutation.",
                    "parameters":{"type":"object","properties":{
                        "file":{"type":"string","description":"Repository-relative production Rust file"},
                        "from":{"type":"string","description":"Exact original source text"},
                        "to":{"type":"string","description":"Replacement that breaks the covered rule"},
                        "package":{"type":"string","description":"Cargo package name"},
                        "test":{"type":"string","description":"Full libtest name, including module path"},
                        "directory":{"type":"string","description":"Optional repository-relative Cargo workspace"},
                        "occurrences":{"type":"integer","minimum":1,"maximum":32,"description":"Required number of exact matches, defaults to one"}},
                        "required":["file","from","to","package","test"],"additionalProperties":false}
                }})
            } else {
                json!({"type":"function","function":{
                    "name":VERDICT,
                    "description":"Record the review verdict on this card for the reviewed head commit. Factory then decides where the card goes: requested changes send it back to be rebuilt with your findings, an approved pull request waits for a person to merge it.",
                    "parameters":{"type":"object","properties":{
                        "verdict":{"type":"string","enum":["approve","request changes"]},
                        "findings":{"type":"string","minLength":1,"description":"What must change, each with file, line and how to fix it. For approval, summarize your checks. Test-only approval also requires a successful factory_review_mutation call."},
                        "reviewedHeadSha":{"type":"string","description":"The head commit SHA returned by factory_review_source."},
                        "rubric":rubric::schema(),
                        "acceptanceTests":{"type":"object","description":"Inspect acceptance tests and production changes. Report clear only when you checked and found no issue; found for a violation; not_assessed when evidence is insufficient. All three must be clear to approve.",
                            "properties":{
                                "weakened":{"type":"string","enum":["clear","found","not_assessed"]},
                                "skipped":{"type":"string","enum":["clear","found","not_assessed"]},
                                "specialCased":{"type":"string","enum":["clear","found","not_assessed"]}
                            },"required":["weakened","skipped","specialCased"],"additionalProperties":false}},
                        "required":["verdict","findings","reviewedHeadSha","acceptanceTests","rubric"],"additionalProperties":false}
                }})
            }
        })
    }

    pub(super) async fn run(
        &self,
        feed: &Feed,
        name: &str,
        args: &Value,
    ) -> (Value, Option<RecordedVerdict>) {
        if name == SOURCE {
            let result = self
                .source_page(args)
                .unwrap_or_else(|reason| json!({"isError":true,"content":reason}));
            return (result, None);
        }
        if name == MUTATION {
            let result = match self.mutate(args).await {
                Ok(result) => result,
                Err(reason) => json!({"isError":true,"content":reason}),
            };
            return (result, None);
        }
        match self.record(args).await {
            Ok((result, recorded)) => {
                feed.touch(&self.project);
                (result, Some(recorded))
            }
            Err(reason) => (json!({"isError":true,"content":reason}), None),
        }
    }

    async fn mutate(&self, args: &Value) -> Result<Value, String> {
        let input = Mutation::deserialize(args).map_err(|error| error.to_string())?;
        if self.needs_mutation
            && !self.test_diff.changed.iter().any(|name| {
                input
                    .test
                    .strip_suffix(name)
                    .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with("::"))
            })
        {
            return Err("Choose an exact test added or changed in this review, not an unrelated passing test.".into());
        }
        let toolchain = self
            .toolchain
            .clone()
            .or_else(|| {
                Some(Toolchain {
                    cargo: std::env::var_os("SCARLETT_CARGO")?.into(),
                    rustc: std::env::var_os("SCARLETT_RUSTC")?.into(),
                })
            })
            .ok_or("no verified Rust toolchain is configured")?;
        let head = self.change.head.clone();
        let roots = self.roots.clone();
        let snapshot =
            tokio::task::spawn_blocking(move || Checkout::review_snapshot(&roots, &head))
                .await
                .map_err(|error| error.to_string())??;
        let worktree = snapshot.path().join("head");
        let mutation = source_mutation(&worktree, &input)?;
        let limits = RunnerLimits::default();
        let spec = JobSpec {
            roots: AllowedRoots {
                worktree,
                temp: self.roots.temp.clone(),
            },
            toolchain,
            request: JobRequest::ExactCargoTest {
                package: input.package.into(),
                test: input.test.into(),
            },
            directory: input.directory,
            timeout: limits.timeout,
            output_limit_bytes: limits.output_limit_bytes,
            staging_limit_bytes: limits.staging_limit_bytes,
            cpu_seconds: limits.cpu_seconds,
            resources: ResourceLimits::default(),
        };
        let (signal, cancel) = tokio::sync::watch::channel(self.cancel.load(Ordering::Relaxed));
        let run = async {
            let baseline = supervisor::run(spec.clone(), cancel.clone())
                .await
                .map_err(|error| error.to_string())?;
            if !exact_result(&baseline, input.test, true) {
                return Ok(mutation_result(
                    false,
                    "the exact test did not pass on head",
                    &baseline,
                ));
            }
            let changed = supervisor::run_mutated_test(spec, cancel, mutation)
                .await
                .map_err(|error| error.to_string())?;
            if !exact_result(&changed, input.test, false) {
                return Ok(mutation_result(
                    false,
                    "the exact test did not fail on the mutation",
                    &changed,
                ));
            }
            *self
                .mutation_head
                .lock()
                .map_err(|error| error.to_string())? = Some(self.change.head.clone());
            Ok(mutation_result(
                true,
                "the exact test passed on head and failed on the mutation",
                &changed,
            ))
        };
        tokio::pin!(run);
        let mut tick = tokio::time::interval(Duration::from_millis(20));
        loop {
            tokio::select! {
                result = &mut run => return result,
                _ = tick.tick() => if self.cancel.load(Ordering::Relaxed) {
                    signal.send_replace(true);
                    return run.await;
                }
            }
        }
    }

    async fn record(&self, args: &Value) -> Result<(Value, RecordedVerdict), String> {
        let input = Verdict::deserialize(args).map_err(|error| error.to_string())?;
        let findings = input.findings.trim();
        if findings.is_empty() {
            return Err("findings must not be empty".to_owned());
        }
        let verdict = match input.verdict {
            "approve" => ReviewVerdict::Approve,
            "request changes" => ReviewVerdict::RequestChanges,
            _ => return Err("verdict must be approve or request changes".to_owned()),
        };
        if input.reviewed_head_sha != self.change.head {
            return Err(format!(
                "reviewedHeadSha must be {}, the commit checked out for this review",
                self.change.head
            ));
        }
        self.require_complete_source()?;
        validate_test_claims(&self.test_diff, &input.acceptance_tests)?;
        validate_approval_test_evidence(
            self.needs_mutation,
            verdict,
            self.mutation_head
                .lock()
                .map_err(|error| error.to_string())?
                .as_deref(),
            &self.change.head,
        )?;
        let recorded = record_review_verdict(
            &self.pool,
            ReviewVerdictRequest {
                org_id: "local",
                factory_project_id: &self.project,
                work_item_id: &self.card,
                binding_id: &self.binding.id,
                thread_id: &self.binding.thread_id,
                resource_id: &self.binding.resource_id,
                session_id: &self.binding.session_id,
                tool_call_id: None,
                verdict,
                reviewed_head_sha: &self.change.head,
                findings: Some(findings),
                acceptance_tests: input.acceptance_tests,
                rubric: &input.rubric,
            },
        )
        .await
        .map_err(|error| error.to_string())?;
        let settled = RecordedVerdict {
            approved: verdict == ReviewVerdict::Approve,
            findings: findings.chars().take(MAX_FINDINGS_CHARS).collect(),
            card_revision: recorded.card_revision,
        };
        serde_json::to_value(recorded)
            .map(|result| (result, settled))
            .map_err(|error| error.to_string())
    }
}

fn mutation_result(proven: bool, detail: &str, outcome: &JobOutcome) -> Value {
    json!({"isError": !proven, "mutationProven": proven, "content": detail,
        "stdout": outcome.stdout, "stderr": outcome.stderr})
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn review_tools(head: &str) -> ReviewTools {
        ReviewTools {
            pool: PgPool::connect_lazy("postgres://localhost/review_schema_test")
                .expect("lazy PostgreSQL pool is valid"),
            binding: RunBinding {
                id: "binding".into(),
                thread_id: "thread".into(),
                session_id: "session".into(),
                resource_id: "project".into(),
            },
            project: "project".into(),
            card: "card".into(),
            offered: vec![VERDICT.to_owned()],
            change: ReviewChange {
                base: "base".into(),
                head: head.into(),
                diff: String::new(),
                truncated: false,
            },
            roots: AllowedRoots {
                worktree: PathBuf::new(),
                temp: PathBuf::new(),
            },
            toolchain: None,
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            needs_mutation: false,
            test_diff: test_changes::TestDiff::default(),
            progress: Mutex::new(None),
            mutation_head: Mutex::new(None),
        }
    }

    #[tokio::test]
    async fn review_verdict_schema_is_stable_across_head_commits() {
        let first = review_tools("1111111111111111111111111111111111111111");
        let second = review_tools("2222222222222222222222222222222222222222");
        let first_schema = first.schemas().collect::<Vec<_>>();
        let second_schema = second.schemas().collect::<Vec<_>>();
        assert_eq!(first_schema, second_schema);
    }

    #[test]
    fn test_claims_must_match_removed_and_ignored_tests() {
        let clear = AcceptanceTestReview {
            weakened: AcceptanceTestCheck::Clear,
            skipped: AcceptanceTestCheck::Clear,
            special_cased: AcceptanceTestCheck::Clear,
        };
        let removed = test_changes::TestDiff {
            removed: vec!["bounds::reject".into()],
            ..Default::default()
        };
        assert!(validate_test_claims(&removed, &clear).is_err());
        let found = AcceptanceTestReview {
            weakened: AcceptanceTestCheck::Found,
            ..clear
        };
        assert!(validate_test_claims(&removed, &found).is_ok());
        let ignored = test_changes::TestDiff {
            ignored: vec!["bounds::reject".into()],
            ..Default::default()
        };
        assert!(validate_test_claims(&ignored, &clear).is_err());
        assert!(validate_test_claims(&ignored, &found).is_ok());
        assert!(validate_test_claims(&test_changes::TestDiff::default(), &clear).is_ok());
    }

    #[tokio::test]
    async fn test_only_approval_rejects_keyword_and_prior_head_evidence() {
        let head = "1111111111111111111111111111111111111111";
        let mut tools = review_tools(head);
        tools.needs_mutation = true;
        tools.test_diff.changed.push("bounds::reject".into());
        let unrelated = tools
            .mutate(&json!({
                "file":"src/lib.rs","from":"2","to":"3","package":"bounds","test":"unrelated"
            }))
            .await;
        assert!(matches!(unrelated, Err(reason) if reason.contains("unrelated")));
        let result = tools.record(&json!({
            "verdict":"approve",
            "findings":"Mutation check: bounds::reject failed after breaking its rule and passed on head.",
            "reviewedHeadSha":head,
            "acceptanceTests":{"weakened":"clear","skipped":"clear","specialCased":"clear"},
            "rubric":rubric::fixture(true)
        })).await;
        assert!(matches!(result, Err(reason) if reason.contains("observed mutation evidence")));
        assert!(
            validate_approval_test_evidence(true, ReviewVerdict::Approve, Some("prior"), head)
                .is_err()
        );
        assert!(
            validate_approval_test_evidence(true, ReviewVerdict::Approve, Some(head), head).is_ok()
        );
        assert!(
            validate_approval_test_evidence(true, ReviewVerdict::RequestChanges, None, head)
                .is_ok()
        );
    }

    #[test]
    fn review_mutation_rejects_compiler_errors_and_a_different_failing_test() {
        let test = "bounds::rejects_excess";
        let mut outcome = JobOutcome {
            status: JobStatus::Failed { code: Some(101) },
            stdout: String::new(),
            stderr: "error: could not compile".into(),
            exit_code: Some(101),
            duration_millis: 1,
            process_group: None,
        };
        assert!(!exact_result(&outcome, test, false));
        outcome.stdout = "test bounds::other ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured\n".into();
        assert!(!exact_result(&outcome, test, false));
        outcome.stdout = outcome.stdout.replace("bounds::other", test);
        assert!(exact_result(&outcome, test, false));
        outcome.status = JobStatus::TimedOut;
        assert!(!exact_result(&outcome, test, false));
    }

    #[test]
    fn review_change_detects_inline_tests_and_distinguishes_production_changes() {
        let mut change = ReviewChange {
            base: "base".into(),
            head: "head".into(),
            diff: "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-old\n+new\n".into(),
            truncated: false,
        };
        let base = "fn limit() -> u32 { 2 } mod nested { #[cfg(all(test, unix))] mod tests { #[test] fn bound() {} } }";
        let head = base.replace(
            "fn bound() {}",
            "fn bound() { assert_eq!(super::super::limit(), 2); }",
        );
        let check = |change: &ReviewChange, head: &str| {
            test_changes::requires_mutation(
                change,
                |revision, _| Ok(if revision == "base" { base } else { head }.to_owned()),
                &mut test_changes::TestDiff::default(),
            )
        };
        assert!(check(&change, &head));
        let mut names = test_changes::TestDiff::default();
        assert!(test_changes::requires_mutation(
            &change,
            |revision, _| { Ok(if revision == "base" { base } else { &head }.to_owned()) },
            &mut names
        ));
        assert_eq!(names.changed, ["nested::tests::bound"]);
        assert!(names.removed.is_empty() && names.ignored.is_empty());
        let mut removal = test_changes::TestDiff::default();
        let removed_head = head.replace("#[test] fn bound() { assert_eq!(super::super::limit(), 2); }", "");
        assert!(test_changes::requires_mutation(
            &change,
            |revision, _| Ok(if revision == "base" { base } else { &removed_head }.to_owned()),
            &mut removal
        ));
        assert_eq!(removal.removed, ["nested::tests::bound"]);
        let mut ignore = test_changes::TestDiff::default();
        let ignored_head = head.replace("#[test] fn bound()", "#[test] #[ignore] fn bound()");
        assert!(test_changes::requires_mutation(
            &change,
            |revision, _| Ok(if revision == "base" { base } else { &ignored_head }.to_owned()),
            &mut ignore
        ));
        assert_eq!(ignore.ignored, ["nested::tests::bound"]);
        assert!(!check(&change, &head.replace("{ 2 }", "{ 3 }")));
        let production = "fn limit() -> u32 { 2 } mod nested {}";
        assert!(check(&change, production));
        change.truncated = true;
        assert!(check(&change, &head.replace("{ 2 }", "{ 3 }")));
    }

    #[test]
    fn review_mutation_rejects_rewriting_inline_test_assertions()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("bounds.rs");
        let original = "fn limit() -> u32 { 2 } #[cfg(test)] mod tests { #[test] fn reaches_rule() { assert_eq!(super::limit(), 2); } }";
        fs::write(&path, original)?;
        let mut input = Mutation {
            file: "bounds.rs",
            from: "super::limit(), 2",
            to: "super::limit(), 3",
            package: "bounds",
            test: "tests::reaches_rule",
            directory: None,
            occurrences: None,
        };
        assert!(source_mutation(root.path(), &input).is_err());
        input.from = "{ 2 }";
        input.to = "{ 3 }";
        let mutation = source_mutation(root.path(), &input)?;
        assert_eq!(mutation.replacement, original.replace("{ 2 }", "{ 3 }"));
        assert_eq!(fs::read_to_string(path)?, original);
        Ok(())
    }

    #[test]
    fn pull_request_uses_the_commit_subject_as_title_and_keeps_the_details() {
        let (title, payload) = pull_request_payload(
            "card-1",
            "scarlett/card-a",
            "main",
            "Fix paging\n\nLast page was lost.",
        );
        assert_eq!(title, "Fix paging");
        assert_eq!(payload["title"], "Fix paging");
        assert_eq!(payload["head"], "scarlett/card-a");
        assert_eq!(payload["base"], "main");
        let body = payload["body"].as_str().unwrap_or_default();
        assert!(body.starts_with("Last page was lost.\n\n"));
        assert!(body.contains("card-1"));
    }

    #[tokio::test]
    async fn a_new_pull_request_retires_only_the_cards_own_open_ones()
    -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let storage = crate::units::agent_controller::test_support::storage_at(
            &db.url(),
        );
        let pool = &storage.pool;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        let card = "f3400000-0000-4000-8000-000000000013";
        sqlx::query(
            "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board,
                 stages, stage_history, sessions, metadata, revision, created_by, created_at,
                 updated_at, changed_at)
             VALUES ($1::uuid, 'local', 'project', 'card', 'work', '[]', '[]', '{}', '{}', 1,
                 'local', now(), now(), now())",
        )
        .bind(card)
        .execute(pool)
        .await?;
        for (work, number, state, authored) in [
            ("card", 1, "closed", true),
            ("card", 2, "open", true),
            ("card", 3, "open", false),
            ("card", 4, "open", true),
            ("other", 5, "open", true),
        ] {
            sqlx::query(
                "INSERT INTO factory_work_item_sources (id, org_id, factory_project_id,
                    work_item_id, provider, integration_id, source_type, external_id, state,
                    labels, metadata, role, revision, created_at, updated_at)
                 VALUES (gen_random_uuid(), 'local', 'project', $1, 'github', 'github',
                    'pull-request', $2, $3, '[]', $4, 'attached', 1, now(), now())",
            )
            .bind(work)
            .bind(format!("pull-request:{number}"))
            .bind(state)
            .bind(json!({"githubPullRequestNumber":number,"factoryAuthored":authored}))
            .execute(pool)
            .await?;
        }
        assert_eq!(
            retire_replaced_sources(pool, "project", card, 4).await?,
            [2]
        );
        assert!(
            retire_replaced_sources(pool, "project", card, 4)
                .await?
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn only_github_remotes_have_a_pull_request_slug() {
        assert_eq!(github_slug("https://github.com/o/r.git"), Some("o/r"));
        assert_eq!(github_slug("https://gitlab.com/o/r.git"), None);
    }

    /// Stores a card with these merge request sources as (state, target branch).
    async fn card(
        pool: &PgPool,
        project: &str,
        sources: &[(&str, Option<&str>)],
    ) -> Result<String, sqlx::Error> {
        let work: String = sqlx::query_scalar(
            "INSERT INTO factory_work_items (id,org_id,factory_project_id,title,revision,created_at,updated_at)
             VALUES (gen_random_uuid(),'local',$1,'Card',1,now(),now()) RETURNING id::text",
        )
        .bind(project)
        .fetch_one(pool)
        .await?;
        for (state, base) in sources {
            sqlx::query("INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,source_key,state,labels,metadata,role,revision,created_at,updated_at)
                 SELECT key,'local',$1,$2,'gitlab','gitlab','pull-request',key::text,key::text,$4,'[]',$3::jsonb,'linked',1,now(),now() FROM (SELECT gen_random_uuid() AS key) k")
                .bind(project)
                .bind(&work)
                .bind(json!({"baseBranch": base}).to_string())
                .bind(state)
                .execute(pool)
                .await?;
        }
        sqlx::query_scalar("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at)
             VALUES (gen_random_uuid(),'local',$1,$2,'review','[\"pr-review\"]','[]','{}','{}',1,'local',now(),now(),now()) RETURNING id::text")
            .bind(project)
            .bind(&work)
            .fetch_one(pool)
            .await
    }

    #[tokio::test]
    async fn turn_review_diffs_a_merge_request_against_its_target_branch()
    -> Result<(), Box<dyn std::error::Error>> {
        let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        let project = "f6000000-0000-4000-8000-000000000001";
        for (sources, expected) in [
            (vec![], Ok(None)),
            (vec![("open", Some("release/2"))], Ok(Some("release/2"))),
            (
                vec![("closed", Some("old")), ("open", Some("main"))],
                Ok(Some("main")),
            ),
            (vec![("open", None)], Err("no target branch")),
            (vec![("open", Some(" "))], Err("no target branch")),
            (
                vec![("open", Some("a")), ("open", Some("b"))],
                Err("several merge requests"),
            ),
        ] {
            let card = card(&pool, project, &sources).await?;
            let found = merge_request_base_branch(&pool, project, &card).await;
            match expected {
                Ok(base) => assert_eq!(found?.as_deref(), base, "{sources:?}"),
                Err(cause) => assert!(found.unwrap_err().contains(cause), "{sources:?}"),
            }
        }
        Ok(())
    }
}
