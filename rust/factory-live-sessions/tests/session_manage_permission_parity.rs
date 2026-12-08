//! Replays `parity/session_manage_permission.json`, captured from the owner-or-admin gate that the
//! `POST /web/user-sessions/:sessionId/sandbox/start` route runs in `routes/source-control-sessions.js`
//! (node 20, `/tmp/permission-capture/capture.mjs`) with fake tenants, sessions and an admin check.
//!
//! A scenario matches when the gate's outcome (or the thrown message) and the admin-call list equal
//! the capture.

use std::cell::RefCell;
use std::error::Error;
use std::path::PathBuf;

use factory_live_sessions::session_manage_permission::{
    GatedSession, ManagePermission, OrgAdminCheck, Tenant, session_manage_permission,
};
use factory_live_sessions::session_sandbox_start::HostError;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

/// The admin check the capture ran with: `admin` is the answer, and `error` is the thrown message
/// when the capture's admin check threw.
struct FakeAdmin {
    admin: String,
    error: Option<String>,
    calls: RefCell<Vec<String>>,
}

impl OrgAdminCheck for FakeAdmin {
    fn is_organization_admin(&self, org_id: &str) -> Result<bool, HostError> {
        self.calls
            .borrow_mut()
            .push(format!("isOrganizationAdmin:{org_id}"));
        match &self.error {
            Some(message) => Err(HostError(message.clone())),
            None => Ok(self.admin == "true"),
        }
    }
}

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("parity/session_manage_permission.json")
}

fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string field {key}").into())
}

fn outcome_to_permission(outcome: &str) -> Result<ManagePermission, Box<dyn Error>> {
    match outcome {
        "allowed" => Ok(ManagePermission::Allowed),
        "forbidden" => Ok(ManagePermission::Forbidden),
        "not-found" => Ok(ManagePermission::NotFound),
        other => Err(format!("unknown outcome {other}").into()),
    }
}

fn expected_admin_calls(scenario: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    let calls = scenario
        .get("adminCalls")
        .and_then(Value::as_array)
        .ok_or("missing adminCalls")?;
    calls
        .iter()
        .map(|call| {
            call.as_str()
                .map(str::to_owned)
                .ok_or_else(|| "bad adminCall".into())
        })
        .collect()
}

fn replay(scenario: &Value) -> TestResult {
    let name = str_field(scenario, "name")?;
    let tenant_value = scenario.get("tenant").ok_or("missing tenant")?;
    let session_value = scenario.get("session").ok_or("missing session")?;
    let thrown = scenario
        .get("thrown")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let admin = FakeAdmin {
        admin: str_field(scenario, "admin")?.to_owned(),
        error: thrown.clone(),
        calls: RefCell::new(Vec::new()),
    };
    let tenant = Tenant {
        org_id: str_field(tenant_value, "orgId")?,
        user_id: str_field(tenant_value, "userId")?,
    };
    let session = GatedSession {
        org_id: str_field(session_value, "orgId")?,
        user_id: str_field(session_value, "userId")?,
        visibility: str_field(session_value, "visibility")?,
    };
    let got = session_manage_permission(tenant, session, &admin);
    if *admin.calls.borrow() != expected_admin_calls(scenario)? {
        return Err(format!("{name}: admin calls differ").into());
    }
    match thrown {
        Some(message) => match got {
            Err(error) if error.0 == message => Ok(()),
            other => Err(format!("{name}: expected throw {message}, got {other:?}").into()),
        },
        None => {
            let want = outcome_to_permission(str_field(scenario, "outcome")?)?;
            match got {
                Ok(permission) if permission == want => Ok(()),
                other => Err(format!("{name}: expected {want:?}, got {other:?}").into()),
            }
        }
    }
}

#[test]
fn session_manage_permission_matches_capture() -> TestResult {
    let text = std::fs::read_to_string(fixture_path())?;
    let document: Value = serde_json::from_str(&text)?;
    let scenarios = document
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or("missing scenarios")?;
    if scenarios.is_empty() {
        return Err("fixture has no scenarios".into());
    }
    for scenario in scenarios {
        replay(scenario)?;
    }
    Ok(())
}
