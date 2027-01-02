use std::sync::{Arc, Mutex};

use super::*;
use crate::playground::routed_tests::{click, input, settle};
use crate::screens::agent_builder::{ClientError, RequestSpec, StreamEvent, Transport};

fn call(nonce: &str, args: Value) -> Value {
    json!({"toolCallId":"call-one","toolName":"read_document","args":args,"requiresApproval":true,
        "approvalBinding":{"round":1,"toolName":"read_document","argumentsDigest":nonce,"nonce":nonce}})
}

fn runs(call: Option<Value>) -> Value {
    json!({"runs":call.into_iter().map(|call| json!({"runId":"run-one","status":"suspended","threadId":"thread-one","resourceId":"resource-one","toolCalls":[call]})).collect::<Vec<_>>()})
}

#[derive(Clone, Copy, Debug)]
enum Outcome { Accepted, Decided, Expired, Changed, Network, LostResponse, Forbidden }

struct Fixture {
    pending: Mutex<Value>,
    outcome: Outcome,
    requests: Mutex<Vec<RequestSpec>>,
}

impl Transport for Fixture {
    fn execute(&self, request: RequestSpec) -> std::pin::Pin<Box<dyn Future<Output = Result<Value, ClientError>>>> {
        assert_eq!(request.project_id.as_deref(), Some("project-one"));
        assert_eq!(request.url, "/api/agents/research/suspended-runs?threadId=thread-one&resourceId=resource-one");
        let result = (|| {
            self.requests.lock().map_err(fixture_lock_error)?.push(request);
            Ok(self.pending.lock().map_err(fixture_lock_error)?.clone())
        })();
        Box::pin(async move { result })
    }

    fn stream(&self, request: RequestSpec) -> std::pin::Pin<Box<dyn Future<Output = Result<Vec<StreamEvent>, ClientError>>>> {
        assert_eq!(request.project_id.as_deref(), Some("project-one"));
        let result = (|| {
            let mut pending = self.pending.lock().map_err(fixture_lock_error)?;
            let current = &pending["runs"][0]["toolCalls"][0];
            let body = request.body.as_ref().ok_or_else(|| ClientError::new(None, "missing approval request body"))?;
            assert_eq!(body["approvalBinding"], current["approvalBinding"]);
            assert_eq!(body["runId"], "run-one");
            assert_eq!(body["toolCallId"], "call-one");
            let mut requests = self.requests.lock().map_err(fixture_lock_error)?;
            let previous = requests.iter().filter(|r| r.method == "POST").count();
            assert!(request.url == "/api/agents/research/approve-tool-call" || request.url == "/api/agents/research/decline-tool-call");
            requests.push(request);
            match self.outcome {
                Outcome::Network | Outcome::Changed if previous > 0 => {
                    *pending = runs(None);
                    Ok(completed())
                }
                Outcome::Accepted => { *pending = runs(None); Ok(completed()) }
                Outcome::Decided => { *pending = runs(None); Err(ClientError::new(Some(409), "Approval no longer pending")) }
                Outcome::Expired => { *pending = runs(None); Err(ClientError::new(Some(410), "Expired")) }
                Outcome::Changed => {
                    *pending = runs(Some(call("new-binding",json!({"document":"revised"}))));
                    Err(ClientError::new(Some(409), "Approval no longer pending"))
                }
                Outcome::Network => Err(ClientError::new(None, "Network unavailable")),
                Outcome::LostResponse => { *pending = runs(None); Err(ClientError::new(None, "Connection closed")) }
                Outcome::Forbidden => Err(ClientError::new(Some(403), "Forbidden")),
            }
        })();
        Box::pin(async move { result })
    }
}

fn fixture_lock_error<T>(error: std::sync::PoisonError<T>) -> ClientError {
    ClientError::new(None, error.to_string())
}

fn completed() -> Vec<StreamEvent> {
    vec![StreamEvent::Data(json!({"type":"text-delta","runId":"run-one","payload":{"text":"Reviewed report"}})),
         StreamEvent::Data(json!({"type":"finish","runId":"run-one","payload":{"finishReason":"stop"}}))]
}

fn fixture() -> Element {
    let queue = use_approval_queue();
    let mut reply = use_signal(String::new);
    rsx! {
        AgentApprovals {
            scope: ApprovalScope { project: Some("project-one".into()), agent: "research".into(), thread: Some(("thread-one".into(), "resource-one".into())) },
            agent_name: "Research assistant".to_owned(), queue, run_busy: false,
            on_reply: move |(text, _): (String, bool)| reply.set(text),
        }
        p { "{reply}" }
    }
}

struct Mounted { dom: VirtualDom, server: Arc<Fixture> }

impl Mounted {
    fn new(outcome: Outcome) -> Self {
        let server = Arc::new(Fixture { pending: Mutex::new(runs(Some(call("old-binding",json!({"document":"original"}))))), outcome, requests: Mutex::new(Vec::new()) });
        api::set_test_transport(Some(server.clone()));
        let mut dom = VirtualDom::new(fixture);
        dom.rebuild_in_place();
        settle(&mut dom);
        Self { dom, server }
    }
    fn html(&self) -> String { dioxus_ssr::render(&self.dom) }
    fn click(&mut self, label: &str) { click(&self.dom, label); settle(&mut self.dom); }
    fn posts(&self) -> Result<usize, String> {
        let requests = self.server.requests.lock().map_err(|error| error.to_string())?;
        Ok(requests.iter().filter(|request| request.method == "POST").count())
    }
    fn reload(&mut self) {
        let mut dom = VirtualDom::new(fixture);
        dom.rebuild_in_place();
        settle(&mut dom);
        self.dom = dom;
    }
}
impl Drop for Mounted { fn drop(&mut self) { api::set_test_transport(None); } }

#[test]
fn reload_restores_pending_request_from_server_and_approve_resumes() -> Result<(), String> {
    let mut page = Mounted::new(Outcome::Accepted);
    let html = page.html();
    for label in ["Research assistant", "read_document", "original", "Decline reason (optional)", "Approve once", "Decline"] { assert!(html.contains(label), "{html}"); }
    assert!(!html.contains("old-binding"));
    page.reload();
    assert!(page.html().contains("original"));
    page.click("Approve once");
    assert!(page.html().contains("Reviewed report"));
    assert!(page.html().contains("Approval sent."));
    assert!(!page.html().contains("Approve once"));
    assert_eq!(page.posts()?, 1);
    page.reload();
    assert!(!page.html().contains("Approve once"));
    Ok(())
}

#[test]
fn decline_posts_the_optional_reason_and_ignores_double_clicks() -> Result<(), String> {
    let mut page = Mounted::new(Outcome::Accepted);
    input(&page.dom, "textarea", "No longer needed");
    click(&page.dom, "Decline");
    click(&page.dom, "Decline");
    settle(&mut page.dom);
    assert!(page.html().contains("Request denied."));
    assert!(page.html().contains("Reviewed report"));
    assert_eq!(page.posts()?, 1);
    let requests = page.server.requests.lock().map_err(|error| error.to_string())?;
    let request = requests.iter().find(|request| request.method == "POST").ok_or("missing approval POST")?;
    assert!(request.url.ends_with("/decline-tool-call"));
    assert_eq!(request.body.as_ref().ok_or("missing approval POST body")?["reason"], "No longer needed");
    Ok(())
}

#[test]
fn already_decided_elsewhere_removes_stale_controls() -> Result<(), String> {
    let mut page = Mounted::new(Outcome::Decided);
    page.click("Approve once");
    assert!(page.html().contains("no longer pending"));
    assert!(!page.html().contains("Approve once"));
    assert_eq!(page.posts()?, 1);
    Ok(())
}

#[test]
fn expiration_disables_decision() -> Result<(), String> {
    let mut page = Mounted::new(Outcome::Expired);
    page.click("Decline");
    assert!(page.html().contains("expired"));
    assert!(!page.html().contains("Approve once"));
    assert_eq!(page.posts()?, 1);
    Ok(())
}

#[test]
fn conflict_replaces_arguments_without_replaying_decision() -> Result<(), String> {
    let mut page = Mounted::new(Outcome::Changed);
    page.click("Approve once");
    let html = page.html();
    assert!(html.contains("The tool request changed") && html.contains("revised") && !html.contains("original"));
    assert_eq!(page.posts()?, 1);
    page.click("Decline");
    assert_eq!(page.posts()?, 2);
    Ok(())
}

#[test]
fn network_failure_rechecks_server_before_allowing_manual_retry() -> Result<(), String> {
    let mut page = Mounted::new(Outcome::Network);
    page.click("Approve once");
    assert!(page.html().contains("could not be confirmed"));
    assert!(page.html().contains("original"));
    assert_eq!(page.posts()?, 1);
    page.click("Approve once");
    assert!(page.html().contains("Reviewed report"));
    assert_eq!(page.posts()?, 2);
    Ok(())
}

#[test]
fn lost_response_after_accepted_decision_cannot_be_sent_again() -> Result<(), String> {
    let mut page = Mounted::new(Outcome::LostResponse);
    page.click("Approve once");
    assert!(page.html().contains("could not be confirmed"));
    assert!(!page.html().contains("Approve once"));
    page.click("Refresh tool requests");
    assert!(!page.html().contains("Approve once"));
    assert_eq!(page.posts()?, 1);
    Ok(())
}

#[test]
fn permission_failure_hides_pending_arguments_and_controls() -> Result<(), String> {
    let mut page = Mounted::new(Outcome::Forbidden);
    page.click("Approve once");
    let html = page.html();
    assert!(html.contains("do not have permission"));
    assert!(!html.contains("original") && !html.contains("Approve once"));
    assert_eq!(page.posts()?, 1);
    Ok(())
}

#[test]
fn argument_display_is_bounded_and_never_contains_the_binding() -> Result<(), String> {
    let mut page = Mounted::new(Outcome::Accepted);
    *page.server.pending.lock().map_err(|error| error.to_string())? = runs(Some(call("binding-secret", json!({"text":format!("{}HIDDEN-TAIL", "é".repeat(3000))}))));
    page.reload();
    let html = page.html();
    assert!(html.contains("Arguments shortened"));
    assert!(!html.contains("HIDDEN-TAIL") && !html.contains("binding-secret"));
    Ok(())
}
