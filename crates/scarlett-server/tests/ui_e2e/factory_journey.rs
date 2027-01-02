use anyhow::{Context as _, ensure};
use rig_reqwest::reqwest::Method;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{e2e_support::Reply, kit::{World, button, until}};
use super::{factory_journey_github::{Github, ISSUE, MESSAGE, PULL, REPOSITORY, SLUG, TITLE}, factory_journey_verifier::{Verifier, BRANCH, PACKAGE}};

const EMAIL: &str = "journey@example.test";
const OTHER: &str = "outside@example.test";
const PASSWORD: &str = "browser journey password";
const PATCH: &str = "*** Begin Patch\n*** Update File: src/lib.rs\n@@\n-    \"requests\"\n+    \"requests_total\"\n*** End Patch";
const PLAN: &str = "# Rename the counter\n\nChange only src/lib.rs to return requests_total. Run the complete journey_fixture package tests; preserve the existing acceptance test. Publish the verified change for review.";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn github_issue_to_reviewed_merge() -> anyhow::Result<()> {
    let github = Github::start().await?;
    let verifier = Verifier::setup(&github).await?;
    let mut world = World::start_configured(verifier.server_env(&github)?).await?;
    let result = journey(&mut world, &github, &verifier).await;
    world.ui.finish(result.is_err()).await?;
    result
}

async fn journey(world: &mut World, github: &Github, verifier: &Verifier) -> anyhow::Result<()> {
    let (org, project) = register(world, EMAIL).await?;
    world.project = project;
    sign_in(world, EMAIL, &org, project).await?;
    let link = connect(world, &org, project).await?;
    let mut independent = verifier.serve(github, &org, &project.to_string(), &link.to_string()).await?;
    let card = import(world, github, project).await?;
    planning(world, project, card).await?;
    let (binding, head) = build(world, github, project, card).await?;
    review(world, project, card, &head).await?;
    open_pull(world, github, project, card, &head).await?;
    world.click(&button("Merge reviewed change")).await?;
    world.wait_text(&format!("Only the reviewed commit {head} will be submitted.")).await?;
    let next = github.move_head()?;
    assert_ne!(head, next);
    world.click(&button("Confirm reviewed change")).await?;
    world.wait_text("Candidate is not open at the approved head").await?;
    github.assert_not_merged()?;
    world.wait_text(&format!("Head: {next}")).await?;
    world.wait_text("Current commit needs approval").await?;
    let refreshed = card_state(world, project, card).await?["metadata"].take();
    assert_eq!(refreshed["pullRequestHeadSha"], next);
    assert!(refreshed["reviewedHeadSha"].is_null() && refreshed["reviewVerdict"].is_null());
    let refusal = change_request(world, project, card).await?;
    assert_eq!(refusal["head_sha"], next);
    assert_eq!(refusal["eligible"], false);
    assert_eq!(refusal["merged_sha"], Value::Null);
    assert_eq!(refusal["issue_updated"], false);
    assert_eq!(world.count(&button("Merge reviewed change")).await?, 0);
    review(world, project, card, &next).await?;
    world.click(&button("Merge reviewed change")).await?;
    world.wait_text(&format!("Only the reviewed commit {next} will be submitted.")).await?;
    world.click(&button("Confirm reviewed change")).await?;
    world.wait_text("Change merged and origin issue closed").await?;
    github.assert_closed(&next)?;
    let settled = change_request(world, project, card).await?;
    assert_eq!(settled["binding_id"], binding.to_string());
    assert_eq!(settled["merged_sha"], next);
    assert_eq!(settled["issue_updated"], true);
    stage(world, project, card, "done", "Done").await?;
    isolation(world, project, card, binding).await?;
    ensure!(independent.try_wait()?.is_none(), "independent verifier exited during journey");
    independent.kill().await?;
    Ok(())
}

async fn register(world: &World, email: &str) -> anyhow::Result<(String, Uuid)> {
    world.goto("/signup").await?;
    world.click("//input[@name='email']").await?;
    world.fill("//input[@name='email']", email).await?;
    world.fill("//input[@name='password']", PASSWORD).await?;
    world.fill("//input[@name='confirmation']", PASSWORD).await?;
    world.click(&button("Create account")).await?;
    world.wait_no_text("Create account").await?;
    let account = browser_json(world, "/api/auth/me", None).await?;
    let org = account["organizationId"].as_str().context("registered account organization")?;
    let projects = account["projectIds"].as_array().context("registered account projects")?;
    let [project] = projects.as_slice() else { anyhow::bail!("expected one personal project") };
    Ok((org.to_owned(), project.as_str().context("personal project id")?.parse()?))
}

async fn sign_in(world: &World, email: &str, org: &str, project: Uuid) -> anyhow::Result<()> {
    world.ui.cdp("Network.clearBrowserCookies", json!({})).await?;
    world.goto("/signin").await?;
    world.wait_text("Sign in to Scarlett").await?;
    world.fill("//input[@name='email']", email).await?;
    world.fill("//input[@name='password']", PASSWORD).await?;
    let mark = world.mark().await?;
    world.click(&button("Sign in")).await?;
    world.wait_no_text("Sign in to Scarlett").await?;
    let requests = world.since(mark).await?;
    let logins: Vec<_> = requests.iter().filter(|request| {
        request.method == "POST" && request.url.ends_with("/api/auth/credentials/sign-in")
    }).map(|request| request.status).collect();
    assert_eq!(logins, [Some(200)]);
    let account = browser_json(world, "/api/auth/me", None).await?;
    assert_eq!(account["organizationId"], org);
    assert_eq!(account["projectIds"], json!([project]));
    Ok(())
}

async fn connect(world: &World, org: &str, project: Uuid) -> anyhow::Result<Uuid> {
    world.goto(&format!("/factories/{project}/settings/repositories")).await?;
    world.wait_text("Connect a repository").await?;
    world.click(&button("Load GitHub repositories")).await?;
    world.wait_text("octo (github)").await?;
    world.click(&button("Connect installation")).await?;
    world.wait_text(SLUG).await?;
    world.click("//*[@id='source-control-issue-intake']").await?;
    world.click(&button("Link repository")).await?;
    world.wait_text("Repository linked.").await?;
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT l.id, l.branch FROM factory_project_repositories l
         JOIN factory_project_source_control_connections c ON c.id::text=l.connection_id
         JOIN source_control_repositories r ON r.id::text=l.repository_id AND r.installation_id=c.installation_id
         JOIN source_control_installations i ON i.id::text=c.installation_id AND i.integration_id=c.integration_id
         WHERE i.org_id=$1 AND c.factory_project_id=$2 AND r.external_id=$3
           AND c.integration_id='github' AND r.slug=$4 LIMIT 2",
    ).bind(org).bind(project.to_string()).bind(REPOSITORY.to_string()).bind(SLUG)
        .fetch_all(&world.pool).await?;
    let [(link, branch)] = rows.as_slice() else { anyhow::bail!("expected one linked repository: {rows:?}") };
    assert_eq!(branch, "main");
    Ok(*link)
}

async fn import(world: &World, github: &Github, project: Uuid) -> anyhow::Result<Uuid> {
    world.goto(&format!("/factories/{project}/work/intake")).await?;
    world.wait_text(&format!("{TITLE} (#{ISSUE})")).await?;
    world.click(&button("Import")).await?;
    world.wait_text("Imported").await?;
    world.goto(&format!("/factories/{project}/work")).await?;
    let link = format!("//a[contains(@href,'?item=')][span[normalize-space(.)='{TITLE}']]");
    world.click(&link).await?;
    world.wait_path("?item=").await?;
    let path = world.path().await?;
    let (_, id) = path.split_once("?item=").context("imported board card route")?;
    let card = id.parse()?;
    let state = card_state(world, project, card).await?;
    assert_eq!(state["title"], TITLE);
    assert_eq!(state["externalSource"]["externalId"], format!("github:{REPOSITORY}:issue:{ISSUE}"));
    assert_eq!(state["externalSource"]["url"], format!("{}/{SLUG}/issues/{ISSUE}", github.base()));
    assert_eq!(state["workItem"]["sources"].as_array().map(Vec::len), Some(1));
    stage(world, project, card, "intake", "Intake").await?;
    Ok(card)
}

async fn open_card(world: &World, project: Uuid, card: Uuid) -> anyhow::Result<()> {
    world.goto(&format!("/factories/{project}/work?item={card}")).await?;
    world.wait_text(TITLE).await?;
    world.find("//*[@data-testid='card-detail']").await?;
    Ok(())
}

async fn stage(world: &World, project: Uuid, card: Uuid, key: &str, label: &str) -> anyhow::Result<()> {
    until(&format!("persisted card stage {key}"), || async {
        let state = card_state(world, project, card).await?;
        Ok((state["stages"] == json!([key])).then_some(()))
    }).await?;
    open_card(world, project, card).await?;
    world.wait_text(&format!("Stage: {label}")).await
}

async fn planning(world: &World, project: Uuid, card: Uuid) -> anyhow::Result<()> {
    world.provider.script([
        Reply::tool("factory_write_plan", json!({"name":"journey","content":PLAN})),
        Reply::tool("submit_plan", json!({"path":".artifacts/plans/journey.md","openDecisions":[]})),
        Reply::tool("factory_report_outcome", json!({"outcome":"advance","reason":"The owner approved the narrow change."})),
        Reply::text("The submitted plan was approved."),
    ]);
    world.click("//select[@id='move-phase']/option[@value='planning']").await?;
    world.click(&button("Move work item")).await?;
    stage(world, project, card, "planning", "Planning").await?;
    start_work(world, "work", "factory-plan").await?;
    world.wait_text("Waiting for plan review").await?;
    world.click("//a[normalize-space(.)='Open session']").await?;
    world.wait_text("Rename the counter").await?;
    world.click(&button("Approve plan")).await?;
    stage(world, project, card, "execute", "Building").await?;
    let run = assert_usage(world, project, card, None, 4).await?;
    let state = card_state(world, project, card).await?;
    assert_eq!(state["metadata"]["phaseExit"]["tool"], "submit_plan");
    assert_eq!(state["metadata"]["phaseExit"]["runId"], run["id"]);
    Ok(())
}

async fn start_work(world: &World, role: &str, skill: &str) -> anyhow::Result<()> {
    world.click(&format!("//select[@id='run-role']/option[@value='{role}']")).await?;
    world.click(&format!("//select[@id='run-skill']/option[@value='{skill}']")).await?;
    world.click(&button("Start work")).await?;
    world.wait_text("Run request accepted; execution has not been confirmed.").await
}

async fn build(world: &World, github: &Github, project: Uuid, card: Uuid) -> anyhow::Result<(Uuid, String)> {
    let prior = run_result(world, project, card).await?;
    let tree = candidate_tree(github)?;
    github.expect_candidate(card, BRANCH.to_owned())?;
    world.provider.script([
        Reply::tool("factory_apply_patch", json!({"patch":PATCH,"package":PACKAGE})),
        Reply::tool("factory_publish", json!({"repository":github.remote(),"branch":BRANCH,"tree":tree,"message":MESSAGE})),
        Reply::text("Published the tested change."),
    ]);
    start_work(world, "work", "factory-build").await?;
    stage(world, project, card, "pr-review", "Review").await?;
    let head = github.head()?;
    let run = assert_usage(world, project, card, prior["id"].as_str(), 3).await?;
    assert_eq!(run["request_url"], github.pull_url());
    let state = card_state(world, project, card).await?;
    assert_eq!(state["metadata"]["pullRequestRunId"], run["id"]);
    let change = change_request(world, project, card).await?;
    assert_eq!(change["provider"], "github");
    assert_eq!(change["number"], PULL);
    assert_eq!(change["head_sha"], head);
    assert_eq!(change["request_url"], github.pull_url());
    assert_eq!(change["eligible"], false);
    let binding = change["binding_id"].as_str().context("published change binding")?.parse()?;
    assert_eq!(super::factory_journey_github::git(&github.bare(), &["rev-parse", &format!("{head}^{{tree}}")])?, tree);
    github.bind_publication(binding)?;
    Ok((binding, head))
}

fn candidate_tree(github: &Github) -> anyhow::Result<String> {
    use super::factory_journey_github::git;
    let expected = tempfile::tempdir()?;
    git(expected.path(), &["clone", "--quiet", github.bare().to_str().context("invalid fixture path")?, "work"])?;
    let work = expected.path().join("work");
    std::fs::write(work.join("src/lib.rs"), "pub fn metric() -> &'static str {\n    \"requests_total\"\n}\n")?;
    git(&work, &["add", "src/lib.rs"])?;
    git(&work, &["write-tree"])
}

async fn review(world: &World, project: Uuid, card: Uuid, head: &str) -> anyhow::Result<()> {
    let prior = run_result(world, project, card).await?;
    let rubric: serde_json::Map<String, Value> = scarlett_core::review_rubric::ReviewRubric::QUESTIONS.into_iter().map(|(key, _)| (key.to_owned(), json!({"yes":true,"reason":"The diff only replaces the literal and preserves the existing acceptance test."}))).collect();
    world.provider.script([
        Reply::tool("factory_review_source", json!({"offset":0})),
        Reply::tool("factory_record_review_verdict", json!({"verdict":"approve","findings":"The counter now uses the total suffix; the acceptance test is unchanged.","reviewedHeadSha":head,"acceptanceTests":{"weakened":"clear","skipped":"clear","specialCased":"clear"},"rubric":rubric})),
        Reply::text("Reviewed the exact candidate commit."),
    ]);
    open_card(world, project, card).await?;
    start_work(world, "review", "factory-review").await?;
    until("persisted review for exact head", || async {
        let value = card_state(world, project, card).await?;
        let metadata = &value["metadata"];
        Ok((metadata["reviewedHeadSha"] == head && metadata["reviewVerdict"] == "approve"
            && metadata["reviewedPullRequestNumber"] == PULL).then_some(()))
    }).await?;
    open_card(world, project, card).await?;
    world.wait_text("Reviewed commit ready to merge").await?;
    assert_usage(world, project, card, prior["id"].as_str(), 3).await?;
    Ok(())
}

async fn browser_json(world: &World, path: &str, project: Option<Uuid>) -> anyhow::Result<Value> {
    let mut headers = json!({"accept":"application/json"});
    if let Some(project) = project { headers["x-scarlett-project"] = json!(project); }
    let response = world.ui.evaluate_async(&format!(
        "fetch({}, {{headers:{headers}}}).then(async r => ({{status:r.status, body:await r.json()}}))",
        json!(path),
    )).await?;
    ensure!(response["status"] == 200, "GET {path}: {response}");
    Ok(response["body"].clone())
}

async fn card_state(world: &World, project: Uuid, card: Uuid) -> anyhow::Result<Value> {
    let path = format!("/web/factory/projects/{project}/work-items?workItemId={card}");
    let mut body = browser_json(world, &path, Some(project)).await?;
    let cards = body["workItems"].as_array_mut().context("board card readback")?;
    let [item] = cards.as_mut_slice() else { anyhow::bail!("expected one board card") };
    assert_eq!(item["id"], card.to_string());
    Ok(item.take())
}

async fn change_request(world: &World, project: Uuid, card: Uuid) -> anyhow::Result<Value> {
    browser_json(world, &format!("/api/v1/board_items/{card}/change_request"), Some(project)).await
}

async fn run_result(world: &World, project: Uuid, card: Uuid) -> anyhow::Result<Value> {
    let mut body = browser_json(world, &format!("/api/v1/board_items/outcomes?ids={card}"), Some(project)).await?;
    let rows = body["data"].as_array_mut().context("board run results")?;
    let [row] = rows.as_mut_slice() else { anyhow::bail!("expected one card run result") };
    assert_eq!(row["card_id"], card.to_string());
    Ok(row["run"].take())
}

async fn assert_usage(world: &World, project: Uuid, card: Uuid, prior: Option<&str>, rounds: u64) -> anyhow::Result<Value> {
    let run = until("a new completed run with usage", || async {
        let row = run_result(world, project, card).await?;
        Ok((row["id"].as_str().is_some_and(|id| Some(id) != prior) && row["status"] == "complete").then_some(row))
    }).await?;
    let tokens = rounds * 18;
    let cost = run["usage"]["cost_usd"].as_f64().context("stored run cost")?;
    assert_eq!(run["usage"]["tokens"], tokens);
    assert!((cost - rounds as f64 * 0.012345).abs() < 0.0000005);
    open_card(world, project, card).await?;
    let result = "//*[@data-testid='board-run-outcome']";
    for (label, value) in [("Status", "complete".to_owned()), ("Tokens", tokens.to_string()), ("Cost", format!("${cost:.6}"))] {
        world.find(&format!("{result}//dt[normalize-space(.)='{label}']/following-sibling::dd[1][normalize-space(.)='{value}']")).await?;
    }
    Ok(run)
}

async fn open_pull(world: &World, github: &Github, project: Uuid, card: Uuid, head: &str) -> anyhow::Result<()> {
    world.wait_text(&format!("Pull request #{PULL}")).await?;
    let link = "//a[normalize-space(.)='Pull request #4']";
    assert_eq!(world.attribute(link, "href").await?.as_deref(), Some(github.pull_url().as_str()));
    let original = world.ui.command(Method::GET, "/window", Value::Null).await?;
    world.click(link).await?;
    let handles = until("pull tab opened", || async {
        let list = world.ui.command(Method::GET, "/window/handles", Value::Null).await?;
        Ok(list.as_array().is_some_and(|values| values.len() == 2).then_some(list))
    }).await?;
    let handles = handles.as_array().context("window handles expected")?;
    ensure!(handles.len() == 2, "pull request must open in another tab");
    let external = handles.iter().find(|handle| *handle != &original).context("pull tab")?;
    world.ui.command(Method::POST, "/window", json!({"handle":external})).await?;
    world.wait_text(MESSAGE).await?;
    world.wait_text(head).await?;
    world.ui.command(Method::DELETE, "/window", Value::Null).await?;
    world.ui.command(Method::POST, "/window", json!({"handle":original})).await?;
    open_card(world, project, card).await
}

async fn isolation(world: &World, project: Uuid, card: Uuid, binding: Uuid) -> anyhow::Result<()> {
    world.ui.cdp("Network.clearBrowserCookies", json!({})).await?;
    let (org, outsider) = register(world, OTHER).await?;
    assert_ne!(outsider, project);
    sign_in(world, OTHER, &org, outsider).await?;
    world.goto(&format!("/factories/{project}/work?item={card}")).await?;
    world.settled().await?;
    assert!(!world.body_text().await?.contains(TITLE));
    assert_eq!(world.count(&button("Merge reviewed change")).await?, 0);
    let status = world.ui.evaluate_async(&format!("fetch('/api/v1/runs/{binding}/board_change_request',{{headers:{{'x-scarlett-project':'{project}'}}}}).then(r=>r.status)")).await?;
    ensure!(status == json!(403) || status == json!(404), "outsider received {status}");
    Ok(())
}
