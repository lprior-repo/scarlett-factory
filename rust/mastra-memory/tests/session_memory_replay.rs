//! Replays `parity/session_memory_capture.jsonl`, recorded from the pinned original JS, against the
//! native session-memory, org-seed, scope, and embedder ports.
use std::{cell::Cell, error::Error, io};

use mastra_memory::{
    embedder::{EmbedderInput, RouterBuilder, resolve_factory_embedder},
    js::truthy,
    knowledge_scope::{
        SessionScopes, SessionState as ScopeSession, encode_scope_id, resolve_session_scopes,
    },
    memory_settings::{
        DEFAULT_OBSERVATION_THRESHOLD, DEFAULT_REFLECTION_THRESHOLD, HydrationSession, OrgLookup,
        hydrate_session_memory_settings,
    },
    org_seed::{
        SessionState, has_resolved_org, read_request_context_org_id, seed_session_org_best_effort,
    },
};
use serde_json::{Map, Value, json};

const CAPTURE: &str = include_str!("../parity/session_memory_capture.jsonl");

type TestResult = Result<(), Box<dyn Error>>;

fn rows(name: &str) -> Result<Vec<Value>, Box<dyn Error>> {
    let mut out = Vec::new();
    for line in CAPTURE.lines() {
        let row: Value = serde_json::from_str(line)?;
        if row["fn"].as_str() == Some(name) {
            out.push(row);
        }
    }
    Ok(out)
}

fn args(row: &Value) -> Result<&[Value], io::Error> {
    row["args"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| io::Error::other("fixture row without args"))
}

fn expected_warned(ok: &Value) -> Vec<String> {
    ok.get("warned")
        .and_then(Value::as_array)
        .map(|warned| {
            warned
                .iter()
                .filter_map(|w| w.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[derive(Debug)]
struct SetFailed;

#[derive(Debug)]
struct LookupFailed;

/// A session whose state writes are recorded like the fixture's fake session.
struct MockSession {
    state: Map<String, Value>,
    sets: Vec<Value>,
    set_fails: bool,
}

impl MockSession {
    fn new(state: Map<String, Value>, set_fails: bool) -> Self {
        Self {
            state,
            sets: Vec::new(),
            set_fails,
        }
    }
}

impl SessionState for MockSession {
    type Error = SetFailed;

    fn snapshot(&self) -> Map<String, Value> {
        self.state.clone()
    }

    fn set(&mut self, updates: Map<String, Value>) -> Result<(), SetFailed> {
        if self.set_fails {
            return Err(SetFailed);
        }
        self.sets.push(Value::Object(updates.clone()));
        self.state.extend(updates);
        Ok(())
    }
}

impl HydrationSession for MockSession {
    fn session_id(&self) -> String {
        "sess-1".to_owned()
    }
}

#[derive(Clone, Copy)]
enum Lookup {
    Org(Option<&'static str>),
    Fails,
}

/// The source-control lookup each hydrate fixture row ran against, in capture order.
const HYDRATE_LOOKUPS: [Lookup; 11] = [
    Lookup::Org(Some("other")),
    Lookup::Org(Some("org2")),
    Lookup::Org(Some("org2")),
    Lookup::Org(Some("org3")),
    Lookup::Org(None),
    Lookup::Org(None),
    Lookup::Org(None),
    Lookup::Org(Some("")),
    Lookup::Fails,
    Lookup::Fails,
    Lookup::Fails,
];

struct MockLookup {
    lookup: Lookup,
    calls: Cell<u64>,
}

impl OrgLookup for MockLookup {
    type Error = LookupFailed;

    fn org_id_for_session(&self, session_id: &str) -> Result<Option<String>, LookupFailed> {
        self.calls.set(self.calls.get() + 1);
        if session_id != "sess-1" {
            return Err(LookupFailed);
        }
        match self.lookup {
            Lookup::Org(org) => Ok(org.map(str::to_owned)),
            Lookup::Fails => Err(LookupFailed),
        }
    }
}

#[test]
fn constants_match_original() -> TestResult {
    let constants = rows("constants")?;
    assert_eq!(constants.len(), 1);
    assert_eq!(
        constants[0]["ok"],
        json!({
            "DEFAULT_OBSERVATION_THRESHOLD": DEFAULT_OBSERVATION_THRESHOLD,
            "DEFAULT_REFLECTION_THRESHOLD": DEFAULT_REFLECTION_THRESHOLD,
        })
    );
    Ok(())
}

#[test]
fn has_resolved_org_matches_original() -> TestResult {
    let rows = rows("hasResolvedOrg")?;
    assert_eq!(rows.len(), 9);
    for row in rows {
        let got = has_resolved_org(args(&row)?.first().and_then(Value::as_str));
        assert_eq!(json!(got), row["ok"], "{row}");
    }
    Ok(())
}

#[test]
fn read_request_context_org_id_matches_original() -> TestResult {
    let rows = rows("readRequestContextOrgId")?;
    assert_eq!(rows.len(), 6);
    for row in rows {
        let context = args(&row)?.first().unwrap_or(&Value::Null);
        let got = read_request_context_org_id(context.get("user"));
        let expected = match got {
            Some(org) => json!(org),
            None => json!({"$undefined": true}),
        };
        assert_eq!(expected, row["ok"], "{row}");
    }
    Ok(())
}

#[test]
fn encode_scope_id_matches_original() -> TestResult {
    let rows = rows("encodeKnowledgeScopeId")?;
    assert_eq!(rows.len(), 8);
    for row in rows {
        let id = args(&row)?
            .first()
            .and_then(Value::as_str)
            .unwrap_or_default();
        assert_eq!(json!(encode_scope_id(id)), row["ok"], "{row}");
    }
    Ok(())
}

#[test]
fn seed_session_org_matches_original() -> TestResult {
    let rows = rows("seedSessionOrg")?;
    assert_eq!(rows.len(), 16);
    let mut unguarded_rows = 0;
    for row in rows {
        let args = args(&row)?;
        // The original's guard for a `state` without `get`/`set` is JS-only; the typed trait cannot
        // express it (see rust/MAP.md). Only that row has one argument, and it must not throw.
        if args.len() == 1 {
            assert_eq!(row["ok"], json!({"no_throw": true}), "{row}");
            unguarded_rows += 1;
            continue;
        }
        let set_fails = args.get(2).and_then(Value::as_str) == Some("setThrows");
        let mut session = MockSession::new(object(&args[0]), set_fails);
        let warned: Vec<String> = seed_session_org_best_effort(&mut session, args[1].as_str())
            .map(str::to_owned)
            .into_iter()
            .collect();
        assert_eq!(Value::Object(session.state), row["ok"]["state"], "{row}");
        assert_eq!(Value::Array(session.sets), row["ok"]["sets"], "{row}");
        assert_eq!(warned, expected_warned(&row["ok"]), "{row}");
    }
    assert_eq!(unguarded_rows, 1);
    Ok(())
}

#[test]
fn hydrate_session_memory_settings_matches_original() -> TestResult {
    let rows = rows("hydrateSessionMemorySettings")?;
    assert_eq!(rows.len(), HYDRATE_LOOKUPS.len());
    for (row, lookup) in rows.iter().zip(HYDRATE_LOOKUPS) {
        let mut session = MockSession::new(object(&args(row)?[0]), false);
        let lookup = MockLookup {
            lookup,
            calls: Cell::new(0),
        };
        let warnings = hydrate_session_memory_settings(&mut session, &lookup);
        let got_warned: Vec<String> = warnings.iter().map(|w| (*w).to_owned()).collect();
        assert_eq!(Value::Object(session.state), row["ok"]["state"], "{row}");
        assert_eq!(Value::Array(session.sets), row["ok"]["sets"], "{row}");
        assert_eq!(got_warned, expected_warned(&row["ok"]), "{row}");
        assert_eq!(json!(lookup.calls.get()), row["ok"]["lookups"], "{row}");
    }
    Ok(())
}

fn scope_state(context: Option<&Value>) -> ScopeSession {
    let Some(Value::Object(map)) = context else {
        return ScopeSession::default();
    };
    ScopeSession {
        factory_project_id: map
            .get("factoryProjectId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        factory_org_id: map
            .get("factoryOrgId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        factory_org_unresolved: map.get("factoryOrgUnresolved") == Some(&Value::Bool(true)),
    }
}

#[test]
fn resolve_session_scopes_matches_original() -> TestResult {
    let rows = rows("resolveKnowledgeSessionScopes")?;
    assert_eq!(rows.len(), 21);
    for row in rows {
        let args = args(&row)?;
        let state = scope_state(args.first());
        let host: Vec<String> = args
            .get(1)
            .and_then(Value::as_array)
            .map(|host| {
                host.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let got = match resolve_session_scopes(&state, &host) {
            SessionScopes::Resolved(scopes) => json!({"resolved": true, "scopes": scopes}),
            SessionScopes::Unresolved { reason } => json!({"resolved": false, "reason": reason}),
        };
        assert_eq!(got, row["ok"], "{row}");
    }
    Ok(())
}

/// The `RouterBuilder` stands in for the core router: its messages are the ones the original
/// captured from `@mastra/core`'s model router.
struct CapturedRouter;

impl RouterBuilder for CapturedRouter {
    type Model = Value;
    type Error = String;

    fn build(&self, router: &str) -> Result<Value, String> {
        match router {
            "openai/x" => {
                Err("API key not found for provider openai. Set OPENAI_API_KEY".to_owned())
            }
            "nope" | "" => Err(format!(
                "Invalid model string format: \"{router}\". Expected format: \"provider/model\""
            )),
            other => Ok(json!({"router": other})),
        }
    }
}

#[test]
fn resolve_factory_embedder_matches_original() -> TestResult {
    let rows = rows("resolveFactoryEmbedder")?;
    assert_eq!(rows.len(), 8);
    for row in rows {
        let config = args(&row)?.first().unwrap_or(&Value::Null);
        // The capture writes a live embedder instance as the placeholder "<object>".
        let embedder = match config.get("embedder") {
            None | Some(Value::Null) => None,
            Some(Value::String(placeholder)) if placeholder == "<object>" => {
                Some(EmbedderInput::Instance(json!({"instance": "<object>"})))
            }
            Some(Value::String(router)) => Some(EmbedderInput::Router(router.clone())),
            Some(instance) => Some(EmbedderInput::Instance(instance.clone())),
        };
        let vector_present = truthy(config.get("vector"));
        let got = resolve_factory_embedder(embedder, vector_present, &CapturedRouter);
        let ok = &row["ok"];
        if ok.get("$undefined").is_some() {
            assert_eq!(got, Ok(None), "{row}");
        } else if let Some(thrown) = ok.get("thrown").and_then(Value::as_str) {
            let Err(error) = got else {
                return Err(io::Error::other(format!("expected a refusal for {row}")).into());
            };
            assert_eq!(error.to_string(), thrown, "{row}");
        } else if let Some(value) = ok.get("value") {
            assert_eq!(got, Ok(Some(value.clone())), "{row}");
        } else if ok.get("same_ref").is_some() {
            assert_eq!(got, Ok(Some(json!({"instance": "<object>"}))), "{row}");
        } else {
            return Err(io::Error::other(format!("unrecognised fixture outcome {row}")).into());
        }
    }
    Ok(())
}

#[test]
fn router_embedder_builds_a_model() {
    let got = resolve_factory_embedder(
        Some(EmbedderInput::Router(
            "openai/text-embedding-3-small".to_owned(),
        )),
        true,
        &CapturedRouter,
    );
    assert_eq!(
        got,
        Ok(Some(json!({"router": "openai/text-embedding-3-small"})))
    );
}
