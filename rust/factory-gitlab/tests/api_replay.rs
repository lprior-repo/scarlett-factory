//! Replays `fixtures/api_replay.json`, captured from the original
//! `GitLabApiClient` (see `rust/MAP.md`, "factory-gitlab capture method").

use std::cell::RefCell;
use std::error::Error;

use factory_gitlab::api::{
    CommitStatus, CommitStatusState, CreateDiscussion, CreateMergeRequest, GitLabApiClient,
    GitLabClientError, HttpRequest, HttpResponse, HttpTransport, IssueStateEvent, MergeOptions,
    MergeRequestListState, MergeRequestStateEvent, PlatformProxy, ProxyError, ProxyRequest,
    UpdateMergeRequest,
};
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/api_replay.json");
const PLATFORM_CONNECTION: &str = "conn-1";
/// Base URL and token used by the `directErrors` capture. Those cases record no request,
/// so the replay cannot read them back from the fixture.
const DIRECT_ERROR_BASE: &str = "https://g.example";
const DIRECT_ERROR_TOKEN: &str = "tok-123";

#[derive(Default)]
struct ScriptedTransport {
    reply: RefCell<Option<Result<HttpResponse, String>>>,
    sent: RefCell<Vec<HttpRequest>>,
}

impl HttpTransport for ScriptedTransport {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, String> {
        self.sent.borrow_mut().push(request.clone());
        self.reply
            .borrow_mut()
            .take()
            .unwrap_or_else(|| Err("no scripted reply".to_owned()))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConfirmMode {
    /// `confirmInstance` present and succeeding; calls are recorded.
    Record,
    /// No `confirmInstance` hook (the trait default, which does nothing).
    Absent,
    /// `confirmInstance` present and rejecting.
    Fail,
}

struct ScriptedProxy {
    reply: Result<Option<Value>, ProxyError>,
    confirm: ConfirmMode,
    events: RefCell<Vec<Value>>,
}

impl PlatformProxy for ScriptedProxy {
    fn proxy(
        &self,
        connection_id: &str,
        request: &ProxyRequest,
    ) -> Result<Option<Value>, ProxyError> {
        self.events.borrow_mut().push(json!({
            "kind": "proxy",
            "connectionId": connection_id,
            "method": request.method,
            "path": request.path,
            "body": request.body,
        }));
        self.reply.clone()
    }

    fn confirm_instance(&self) -> Result<(), String> {
        match self.confirm {
            ConfirmMode::Absent => Ok(()),
            ConfirmMode::Record => {
                self.events.borrow_mut().push(json!({"kind": "confirm"}));
                Ok(())
            }
            ConfirmMode::Fail => {
                self.events.borrow_mut().push(json!({"kind": "confirm"}));
                Err("confirm denied".to_owned())
            }
        }
    }
}

fn str_arg<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or_default()
}

fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args[key].as_str()
}

fn int_arg(args: &Value, key: &str) -> i64 {
    args[key].as_i64().unwrap_or_default()
}

fn opt_bool(args: &Value, key: &str) -> Option<bool> {
    args[key].as_bool()
}

fn page_arg(args: &Value) -> Option<u32> {
    args["page"]
        .as_u64()
        .and_then(|page| u32::try_from(page).ok())
}

fn int_list(args: &Value, key: &str) -> Option<Vec<i64>> {
    args[key]
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_i64).collect())
}

fn str_list<'a>(args: &'a Value, key: &str) -> Vec<&'a str> {
    args[key]
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn unknown(what: &str, value: &str) -> GitLabClientError {
    GitLabClientError::Config(format!("fixture has unknown {what} {value}"))
}

fn list_state(value: &str) -> Result<MergeRequestListState, GitLabClientError> {
    match value {
        "opened" => Ok(MergeRequestListState::Opened),
        "closed" => Ok(MergeRequestListState::Closed),
        "merged" => Ok(MergeRequestListState::Merged),
        "all" => Ok(MergeRequestListState::All),
        other => Err(unknown("state", other)),
    }
}

fn issue_event(value: &str) -> Result<IssueStateEvent, GitLabClientError> {
    match value {
        "close" => Ok(IssueStateEvent::Close),
        "reopen" => Ok(IssueStateEvent::Reopen),
        other => Err(unknown("stateEvent", other)),
    }
}

fn mr_event(value: &str) -> Result<MergeRequestStateEvent, GitLabClientError> {
    match value {
        "close" => Ok(MergeRequestStateEvent::Close),
        "reopen" => Ok(MergeRequestStateEvent::Reopen),
        other => Err(unknown("stateEvent", other)),
    }
}

fn commit_state(value: &str) -> Result<CommitStatusState, GitLabClientError> {
    match value {
        "pending" => Ok(CommitStatusState::Pending),
        "running" => Ok(CommitStatusState::Running),
        "success" => Ok(CommitStatusState::Success),
        "failed" => Ok(CommitStatusState::Failed),
        "canceled" => Ok(CommitStatusState::Canceled),
        "skipped" => Ok(CommitStatusState::Skipped),
        other => Err(unknown("status state", other)),
    }
}

fn objects(maps: Vec<Map<String, Value>>) -> Value {
    Value::Array(maps.into_iter().map(Value::Object).collect())
}

/// Calls the endpoint named by `op` with the fixture's `args`. `Ok(None)` is `undefined`.
fn dispatch(
    client: &GitLabApiClient<'_>,
    op: &str,
    args: &Value,
) -> Result<Option<Value>, GitLabClientError> {
    let mut handled = dispatch_project_issue(client, op, args)?;
    if handled.is_none() {
        handled = dispatch_merge_request(client, op, args)?;
    }
    if handled.is_none() {
        handled = dispatch_merge_request_notes(client, op, args)?;
    }
    handled.ok_or_else(|| unknown("op", op))
}

/// Project, issue and issue-note endpoints. `Ok(None)` when `op` is not one of them.
fn dispatch_project_issue(
    client: &GitLabApiClient<'_>,
    op: &str,
    args: &Value,
) -> Result<Option<Option<Value>>, GitLabClientError> {
    let project = str_arg(args, "projectId");
    let issue = int_arg(args, "issueIid");
    let body = str_arg(args, "body");
    Ok(Some(match op {
        "getCurrentUser" => client.get_current_user()?,
        "getProject" => client.get_project(project)?,
        "listProjects" => client.list_projects(page_arg(args))?,
        "listProjectMembers" => {
            client.list_project_members(project, opt_str(args, "query"), page_arg(args))?
        }
        "listIssues" => {
            let labels = str_list(args, "labels");
            Some(objects(client.list_issues(
                project,
                page_arg(args),
                &labels,
            )?))
        }
        "getIssue" => Some(Value::Object(client.get_issue(project, issue)?)),
        "listNotes" => client.list_notes(project, issue, page_arg(args))?,
        "createNote" => client.create_note(project, issue, body)?,
        "updateIssueState" => {
            client.update_issue_state(project, issue, issue_event(str_arg(args, "stateEvent"))?)?
        }
        _ => return Ok(None),
    }))
}

/// Merge request endpoints. `Ok(None)` when `op` is not one of them.
fn dispatch_merge_request(
    client: &GitLabApiClient<'_>,
    op: &str,
    args: &Value,
) -> Result<Option<Option<Value>>, GitLabClientError> {
    let project = str_arg(args, "projectId");
    let mr = int_arg(args, "mergeRequestIid");
    Ok(Some(match op {
        "listMergeRequests" => {
            let state = opt_str(args, "state").map(list_state).transpose()?;
            client.list_merge_requests(project, page_arg(args), state)?
        }
        "getMergeRequest" => client.get_merge_request(project, mr)?,
        "createMergeRequest" => {
            client.create_merge_request(project, &create_mr_input(&args["input"]))?
        }
        "updateMergeRequest" => {
            client.update_merge_request(project, mr, &update_mr_input(&args["input"])?)?
        }
        "mergeMergeRequest" => {
            client.merge_merge_request(project, mr, &merge_options(&args["options"]))?
        }
        "getMergeRequestApprovals" => client.get_merge_request_approvals(project, mr)?,
        "approveMergeRequest" => client.approve_merge_request(project, mr, opt_str(args, "sha"))?,
        "unapproveMergeRequest" => client.unapprove_merge_request(project, mr)?,
        "setMergeRequestReviewers" => {
            let reviewers = int_list(args, "reviewerIds").unwrap_or_default();
            client.set_merge_request_reviewers(project, mr, &reviewers)?
        }
        "setCommitStatus" => {
            let status = commit_status(&args["status"])?;
            client.set_commit_status(project, str_arg(args, "sha"), &status)?
        }
        _ => return Ok(None),
    }))
}

/// Merge request note and discussion endpoints. `Ok(None)` when `op` is not one of them.
fn dispatch_merge_request_notes(
    client: &GitLabApiClient<'_>,
    op: &str,
    args: &Value,
) -> Result<Option<Option<Value>>, GitLabClientError> {
    let project = str_arg(args, "projectId");
    let mr = int_arg(args, "mergeRequestIid");
    let note = int_arg(args, "noteId");
    let body = str_arg(args, "body");
    let discussion = str_arg(args, "discussionId");
    Ok(Some(match op {
        "listMergeRequestNotes" => client.list_merge_request_notes(project, mr, page_arg(args))?,
        "createMergeRequestNote" => client.create_merge_request_note(project, mr, body)?,
        "getMergeRequestNote" => client.get_merge_request_note(project, mr, note)?,
        "updateMergeRequestNote" => client.update_merge_request_note(project, mr, note, body)?,
        "deleteMergeRequestNote" => {
            client.delete_merge_request_note(project, mr, note)?;
            None
        }
        "listMergeRequestDiscussions" => {
            client.list_merge_request_discussions(project, mr, page_arg(args))?
        }
        "getMergeRequestDiscussion" => {
            client.get_merge_request_discussion(project, mr, discussion)?
        }
        "resolveMergeRequestDiscussion" => {
            let resolved = opt_bool(args, "resolved").unwrap_or_default();
            client.resolve_merge_request_discussion(project, mr, discussion, resolved)?
        }
        "createMergeRequestDiscussion" => {
            let input = create_discussion(&args["input"]);
            client.create_merge_request_discussion(project, mr, &input)?
        }
        "addMergeRequestDiscussionNote" => {
            client.add_merge_request_discussion_note(project, mr, discussion, body)?
        }
        "updateMergeRequestDiscussionNote" => {
            client.update_merge_request_discussion_note(project, mr, discussion, note, body)?
        }
        "deleteMergeRequestDiscussionNote" => {
            client.delete_merge_request_discussion_note(project, mr, discussion, note)?;
            None
        }
        _ => return Ok(None),
    }))
}

fn create_mr_input(input: &Value) -> CreateMergeRequest<'_> {
    CreateMergeRequest {
        source_branch: str_arg(input, "sourceBranch"),
        target_branch: str_arg(input, "targetBranch"),
        title: str_arg(input, "title"),
        description: opt_str(input, "description"),
        remove_source_branch: opt_bool(input, "removeSourceBranch"),
        squash: opt_bool(input, "squash"),
    }
}

fn update_mr_input(input: &Value) -> Result<UpdateMergeRequest<'_>, GitLabClientError> {
    Ok(UpdateMergeRequest {
        title: opt_str(input, "title"),
        description: opt_str(input, "description"),
        target_branch: opt_str(input, "targetBranch"),
        state_event: opt_str(input, "stateEvent").map(mr_event).transpose()?,
        remove_source_branch: opt_bool(input, "removeSourceBranch"),
        squash: opt_bool(input, "squash"),
        reviewer_ids: int_list(input, "reviewerIds"),
    })
}

fn merge_options(options: &Value) -> MergeOptions<'_> {
    MergeOptions {
        squash: opt_bool(options, "squash"),
        merge_commit_message: opt_str(options, "mergeCommitMessage"),
        squash_commit_message: opt_str(options, "squashCommitMessage"),
        should_remove_source_branch: opt_bool(options, "shouldRemoveSourceBranch"),
    }
}

fn commit_status(status: &Value) -> Result<CommitStatus<'_>, GitLabClientError> {
    Ok(CommitStatus {
        state: commit_state(str_arg(status, "state"))?,
        name: str_arg(status, "name"),
        git_ref: opt_str(status, "ref"),
        description: opt_str(status, "description"),
        target_url: opt_str(status, "targetUrl"),
    })
}

fn create_discussion(input: &Value) -> CreateDiscussion<'_> {
    CreateDiscussion {
        body: str_arg(input, "body"),
        commit_id: opt_str(input, "commitId"),
        position: input.get("position").cloned(),
    }
}

/// The outcome in the fixture's shape. Malformed-response errors are reduced to a name,
/// because the V8 error text is not reproduced (see `rust/MAP.md`).
fn outcome_json(result: Result<Option<Value>, GitLabClientError>) -> Value {
    match result {
        Ok(Some(value)) => json!({"kind": "value", "value": value}),
        Ok(None) => json!({"kind": "undefined"}),
        Err(GitLabClientError::Api(error)) => json!({
            "kind": "error",
            "message": error.message,
            "status": error.status,
            "code": error.code,
            "name": "GitLabApiError",
        }),
        Err(GitLabClientError::Confirm(message)) => json!({
            "kind": "error",
            "message": message,
            "status": null,
            "code": null,
            "name": "Error",
        }),
        Err(GitLabClientError::MalformedResponse(_)) => {
            json!({"kind": "error", "name": "MalformedResponse"})
        }
        Err(GitLabClientError::Config(message)) => {
            json!({"kind": "error", "message": message, "name": "Error"})
        }
    }
}

fn assert_outcome(name: &str, expected: &Value, actual: &Value) {
    if expected["kind"] == "error"
        && matches!(expected["name"].as_str(), Some("SyntaxError" | "TypeError"))
    {
        assert_eq!(actual["name"], "MalformedResponse", "{name}");
        assert_eq!(actual["kind"], "error", "{name}");
        return;
    }
    assert_eq!(actual, expected, "{name}");
}

fn proxy_reply(proxy: &Value) -> Result<Result<Option<Value>, ProxyError>, Box<dyn Error>> {
    let status = proxy["status"].as_u64().and_then(|s| u16::try_from(s).ok());
    let inner: Result<Option<Value>, ProxyError> = match proxy["kind"].as_str() {
        None | Some("null") => Ok(None),
        Some("value") => Ok(Some(proxy["value"].clone())),
        Some("error") => Err(ProxyError {
            status,
            detail: None,
            message: proxy["message"].as_str().unwrap_or_default().to_owned(),
        }),
        Some("connectError") => Err(ProxyError {
            status,
            detail: proxy["detail"].as_str().map(str::to_owned),
            message: proxy["message"].as_str().unwrap_or_default().to_owned(),
        }),
        // A thrown plain object: the adapter has no `MastraConnectError` and no status.
        Some("object") => Err(ProxyError {
            status: None,
            detail: None,
            message: proxy["string"].as_str().unwrap_or_default().to_owned(),
        }),
        Some(other) => return Err(format!("unknown proxy kind {other}").into()),
    };
    Ok(inner)
}

fn header_json(request: &HttpRequest) -> Value {
    let headers: Map<String, Value> = request
        .headers
        .iter()
        .map(|(name, value)| ((*name).to_owned(), Value::String(value.clone())))
        .collect();
    Value::Object(headers)
}

fn replay_direct(
    name: &str,
    case: &Value,
    transport: &ScriptedTransport,
    client: &GitLabApiClient<'_>,
) {
    let result = dispatch(
        client,
        case["op"].as_str().unwrap_or_default(),
        &case["args"],
    );
    assert_outcome(name, &case["outcome"], &outcome_json(result));

    let sent = transport.sent.borrow();
    // A transport throw records no request in the fixture; the attempt itself is not compared.
    if case["request"].is_null() {
        return;
    }
    assert_eq!(sent.len(), 1, "{name}: request count");
    let request = &sent[0];
    let expected = &case["request"];
    assert_eq!(request.method, expected["method"], "{name}: method");
    assert_eq!(request.url, expected["url"], "{name}: url");
    assert_eq!(header_json(request), expected["headers"], "{name}: headers");
    let body = request
        .body
        .as_deref()
        .map_or(Value::Null, |text| Value::String(text.to_owned()));
    assert_eq!(body, expected["body"], "{name}: body");
}

fn direct_reply(response: &Value) -> Result<HttpResponse, String> {
    if let Some(message) = response["throw"].as_str() {
        return Err(message.to_owned());
    }
    let status = response["status"]
        .as_u64()
        .and_then(|s| u16::try_from(s).ok())
        .unwrap_or_default();
    Ok(HttpResponse {
        status,
        body: response["body"].as_str().unwrap_or_default().to_owned(),
    })
}

#[test]
fn api_fixtures_replay_original_outputs() -> Result<(), Box<dyn Error>> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    replay_ctor_cases(&fixture)?;
    replay_direct_cases(&fixture)?;
    replay_direct_error_cases(&fixture)?;
    replay_platform_cases(&fixture)
}

fn replay_ctor_cases(fixture: &Value) -> Result<(), Box<dyn Error>> {
    for case in fixture["ctor"].as_array().ok_or("ctor")? {
        let name = case["name"].as_str().unwrap_or_default();
        let transport = ScriptedTransport::default();
        let config = &case["config"];
        let result = GitLabApiClient::direct(
            str_arg(config, "baseUrl"),
            str_arg(config, "accessToken"),
            &transport,
        );
        let actual = match result {
            Ok(_) => json!({"ok": true}),
            Err(error) => json!({"error": error.to_string()}),
        };
        assert_eq!(actual, case["outcome"], "ctor {name}");
    }
    Ok(())
}

fn replay_direct_cases(fixture: &Value) -> Result<(), Box<dyn Error>> {
    for case in fixture["direct"].as_array().ok_or("direct")? {
        let name = case["name"].as_str().unwrap_or_default();
        let transport = ScriptedTransport::default();
        *transport.reply.borrow_mut() = Some(direct_reply(&case["response"]));
        let base = case["request"]["url"]
            .as_str()
            .and_then(|url| url.split("/api/v4").next())
            .unwrap_or_default();
        let token = case["request"]["headers"]["private-token"]
            .as_str()
            .unwrap_or_default();
        let client = GitLabApiClient::direct(base, token, &transport)?;
        replay_direct(name, case, &transport, &client);
    }
    Ok(())
}

fn replay_direct_error_cases(fixture: &Value) -> Result<(), Box<dyn Error>> {
    for case in fixture["directErrors"].as_array().ok_or("directErrors")? {
        let name = case["name"].as_str().unwrap_or_default();
        let transport = ScriptedTransport::default();
        *transport.reply.borrow_mut() = Some(direct_reply(&case["response"]));
        let client = GitLabApiClient::direct(DIRECT_ERROR_BASE, DIRECT_ERROR_TOKEN, &transport)?;
        replay_direct(name, case, &transport, &client);
    }
    Ok(())
}

fn replay_platform_cases(fixture: &Value) -> Result<(), Box<dyn Error>> {
    for case in fixture["platform"].as_array().ok_or("platform")? {
        let name = case["name"].as_str().unwrap_or_default();
        let confirm = match case["confirm"].as_str() {
            Some("none") => ConfirmMode::Absent,
            Some("fail") => ConfirmMode::Fail,
            _ => ConfirmMode::Record,
        };
        let proxy = ScriptedProxy {
            reply: proxy_reply(&case["proxy"])?,
            confirm,
            events: RefCell::new(Vec::new()),
        };
        let client = GitLabApiClient::platform(PLATFORM_CONNECTION, &proxy)?;
        let result = dispatch(
            &client,
            case["op"].as_str().unwrap_or_default(),
            &case["args"],
        );
        assert_outcome(name, &case["outcome"], &outcome_json(result));
        assert_eq!(
            Value::Array(proxy.events.borrow().clone()),
            case["events"],
            "{name}: events"
        );
    }
    Ok(())
}
