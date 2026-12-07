//! Replays `parity/session_sandbox_recreate.json`, captured from the `POST
//! /web/user-sessions/:sessionId/sandbox/recreate` route in `routes/source-control-sessions.js`
//! (node 20, `/tmp/recreate-capture/capture.mjs`) with fake tenants, sessions, live runs and
//! retirement.
//!
//! The fake host logs each host call in the fixture's format. Consecutive `stream.isActive` calls
//! collapse to one on both sides, since the JS settle loop polls on wall-clock time. A scenario
//! matches when its status and body, warnings, errors and call order equal the capture.

use std::cell::{Cell, RefCell};
use std::error::Error;
use std::path::PathBuf;
use std::rc::Rc;

use factory_live_sessions::session_manage_permission::OrgAdminCheck;
use factory_live_sessions::session_route_tenant::{HostTenant, TenantHost};
use factory_live_sessions::session_sandbox_recreate::{
    AbortLive, RecreateHost, RecreateStatus, SessionRecord, SettleClock, recreate_session_route,
};
use factory_live_sessions::session_sandbox_start::HostError;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;
type Log = Rc<RefCell<Vec<String>>>;

/// A live session's run. `abort_settles` is false for a run that ignores the abort.
#[derive(Clone)]
struct FakeLive {
    log: Log,
    active: Rc<Cell<bool>>,
    abort_settles: bool,
}

impl AbortLive for FakeLive {
    fn is_active(&self) -> bool {
        self.log.borrow_mut().push("stream.isActive".into());
        self.active.get()
    }

    fn abort(&self) {
        self.log.borrow_mut().push("live.abort".into());
        if self.abort_settles {
            self.active.set(false);
        }
    }
}

/// How the controller answers `getSession` for this scenario.
#[derive(Clone)]
enum LiveSetup {
    /// The controller is not wired at all, so it is never asked.
    NoController,
    /// The controller has no session for this id.
    Absent,
    Present {
        active: bool,
        abort_settles: bool,
        get_error: Option<String>,
    },
}

#[derive(Clone)]
struct Fake {
    log: Log,
    warnings: Log,
    errors: RefCell<Vec<(String, String, String)>>,
    tenant: Option<HostTenant>,
    session: Option<SessionRecord>,
    admin: bool,
    supported: bool,
    live: LiveSetup,
    recreate: Result<RecreateStatus, String>,
}

impl TenantHost for Fake {
    fn ensure_user(&self) -> Result<(), HostError> {
        self.log.borrow_mut().push("ensureUser".into());
        Ok(())
    }

    fn tenant(&self) -> Option<HostTenant> {
        self.log.borrow_mut().push("tenant".into());
        self.tenant.clone()
    }
}

impl OrgAdminCheck for Fake {
    fn is_organization_admin(&self, org_id: &str) -> Result<bool, HostError> {
        self.log
            .borrow_mut()
            .push(format!("isOrganizationAdmin:{org_id}"));
        Ok(self.admin)
    }
}

impl RecreateHost for Fake {
    type Live = FakeLive;

    fn session(&self, session_id: &str) -> Result<Option<SessionRecord>, HostError> {
        self.log
            .borrow_mut()
            .push(format!("getBySessionId:{session_id}"));
        Ok(self.session.clone())
    }

    fn live_session(&self, session_id: &str) -> Result<Option<FakeLive>, HostError> {
        match &self.live {
            LiveSetup::NoController => Ok(None),
            LiveSetup::Absent => {
                self.log
                    .borrow_mut()
                    .push(format!("getSession:{session_id}"));
                Ok(None)
            }
            LiveSetup::Present {
                active,
                abort_settles,
                get_error,
            } => {
                self.log
                    .borrow_mut()
                    .push(format!("getSession:{session_id}"));
                if let Some(message) = get_error {
                    return Err(HostError(message.clone()));
                }
                Ok(Some(FakeLive {
                    log: Rc::clone(&self.log),
                    active: Rc::new(Cell::new(*active)),
                    abort_settles: *abort_settles,
                }))
            }
        }
    }

    fn recreate_supported(&self) -> bool {
        self.supported
    }

    fn recreate_sandbox(
        &self,
        org_id: &str,
        session_id: &str,
    ) -> Result<RecreateStatus, HostError> {
        let call = json!({ "orgId": org_id, "sessionId": session_id, "sourceControl": "gitlab" });
        self.log
            .borrow_mut()
            .push(format!("recreateSessionSandbox:{call}"));
        self.recreate.clone().map_err(HostError)
    }

    fn warn(&self, message: &str, session_id: &str, error: Option<&str>) {
        self.warnings
            .borrow_mut()
            .push(format!("{message}|{}", error.unwrap_or(session_id)));
    }

    fn error(&self, message: &str, session_id: &str, error: &str) {
        self.errors.borrow_mut().push((
            message.to_owned(),
            session_id.to_owned(),
            error.to_owned(),
        ));
    }
}

/// Counts the settle polls the route may make before the deadline passes.
struct Budget(usize);

impl SettleClock for Budget {
    fn before_deadline(&mut self) -> bool {
        if self.0 == 0 {
            return false;
        }
        self.0 -= 1;
        true
    }

    fn poll_wait(&mut self) {}
}

/// The wall-clock settle budget, in polls, that the JS route waits through.
const SETTLE_POLLS: usize = 3;

fn load() -> Result<Value, Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("parity")
        .join("session_sandbox_recreate.json");
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn text(value: &Value, key: &str) -> Result<String, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("missing string field {key}").into())
}

fn opt(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// The tenant: absent in the setup means the default viewer; `null` means no viewer.
fn tenant_of(setup: &Value) -> Result<Option<HostTenant>, Box<dyn Error>> {
    match setup.get("tenant") {
        None => Ok(Some(HostTenant {
            org_id: Some("org-1".into()),
            user_id: "user-1".into(),
        })),
        Some(Value::Null) => Ok(None),
        Some(tenant) => Ok(Some(HostTenant {
            org_id: opt(tenant, "orgId"),
            user_id: text(tenant, "userId")?,
        })),
    }
}

fn session_of(setup: &Value) -> Result<Option<SessionRecord>, Box<dyn Error>> {
    if setup.get("sessionMissing").and_then(Value::as_bool) == Some(true) {
        return Ok(None);
    }
    let overrides = setup.get("session").cloned().unwrap_or(Value::Null);
    Ok(Some(SessionRecord {
        session_id: "sess-1".into(),
        org_id: opt(&overrides, "orgId").unwrap_or_else(|| "org-1".into()),
        user_id: opt(&overrides, "userId").unwrap_or_else(|| "user-1".into()),
        visibility: opt(&overrides, "visibility").unwrap_or_else(|| "private".into()),
    }))
}

fn live_of(setup: &Value) -> LiveSetup {
    if setup.get("controllerMissing").and_then(Value::as_bool) == Some(true) {
        return LiveSetup::NoController;
    }
    let Some(live) = setup.get("live") else {
        return LiveSetup::Absent;
    };
    LiveSetup::Present {
        active: live.get("active").and_then(Value::as_bool).unwrap_or(false),
        abort_settles: live.get("abortSettles").and_then(Value::as_bool) != Some(false),
        get_error: opt(live, "getError"),
    }
}

fn recreate_of(setup: &Value) -> Result<RecreateStatus, String> {
    match setup.get("recreate") {
        None => Ok(RecreateStatus::Recreated),
        Some(Value::String(status)) if status == "not-found" => Ok(RecreateStatus::NotFound),
        Some(Value::String(_)) => Ok(RecreateStatus::Recreated),
        Some(failure) => Err(opt(failure, "throws")
            .or_else(|| opt(failure, "throwsString"))
            .unwrap_or_default()),
    }
}

fn fake_of(setup: &Value) -> Result<Fake, Box<dyn Error>> {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    Ok(Fake {
        log,
        warnings: Rc::new(RefCell::new(Vec::new())),
        errors: RefCell::new(Vec::new()),
        tenant: tenant_of(setup)?,
        session: session_of(setup)?,
        admin: setup.get("admin").and_then(Value::as_bool) == Some(true),
        supported: setup.get("supported").and_then(Value::as_bool) != Some(false)
            && setup.get("retirementMissing").and_then(Value::as_bool) != Some(true),
        live: live_of(setup),
        recreate: recreate_of(setup),
    })
}

/// Drop consecutive `stream.isActive` entries, since the settle poll count depends on timing.
fn collapse(calls: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for call in calls {
        if call == "stream.isActive" && out.last().is_some_and(|last| last == call) {
            continue;
        }
        out.push(call.clone());
    }
    out
}

fn check(scenario: &Value) -> TestResult {
    let name = text(scenario, "name")?;
    let setup = scenario.get("setup").cloned().unwrap_or(Value::Null);
    let fake = fake_of(&setup)?;
    let (status, body) = recreate_session_route(&fake, "sess-1", &mut Budget(SETTLE_POLLS))?;

    let expected = &scenario["response"];
    assert_eq!(
        (status, body),
        (
            expected["status"].as_u64().ok_or("status")? as u16,
            expected["body"].clone()
        ),
        "{name}: response"
    );
    let warnings: Vec<String> = fake.warnings.borrow().clone();
    assert_eq!(warnings, strings(&scenario["warnings"]), "{name}: warnings");
    let errors: Vec<Value> = fake
        .errors
        .borrow()
        .iter()
        .map(|(message, session_id, error)| {
            json!({ "message": message, "sessionId": session_id, "error": error })
        })
        .collect();
    assert_eq!(
        errors,
        scenario["errors"].as_array().cloned().unwrap_or_default(),
        "{name}: errors"
    );
    let calls = collapse(&fake.log.borrow());
    assert_eq!(
        calls,
        collapse(&strings(&scenario["calls"])),
        "{name}: calls"
    );
    Ok(())
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn recreate_route_matches_js_capture() -> TestResult {
    let fixture = load()?;
    let scenarios = fixture["scenarios"].as_array().ok_or("scenarios")?;
    assert_eq!(scenarios.len(), 19);
    for scenario in scenarios {
        check(scenario)?;
    }
    Ok(())
}
