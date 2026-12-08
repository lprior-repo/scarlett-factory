//! Replays the `kept-cards.js` scenarios captured from the installed JS (see `rust/MAP.md`) against
//! [`KeptCards`], step for step, and compares every observed output exactly.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use factory_reconcile::kept_cards::{KeptCards, KeptStorage, Project, Scope};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

const FIXTURE: &str = include_str!("fixtures/kept_cards_capture.json");

#[derive(Clone, Debug, PartialEq, Eq)]
struct Card {
    id: String,
}

enum Pending {
    Projects(oneshot::Sender<Result<Vec<Project>, String>>),
    Cards(oneshot::Sender<Result<Vec<Card>, String>>, Scope),
}

#[derive(Default)]
struct Mock {
    state: Mutex<MockState>,
}

#[derive(Default)]
struct MockState {
    gated: bool,
    projects: Vec<Project>,
    projects_error: Option<String>,
    cards: HashMap<Scope, Vec<Card>>,
    card_errors: HashMap<Scope, String>,
    pending: VecDeque<Pending>,
    project_reads: u32,
    card_reads: BTreeMap<String, u32>,
}

fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

fn scope_key(scope: &Scope) -> String {
    format!("{}\u{0}{}", scope.org_id, scope.factory_project_id)
}

struct Storage(Arc<Mock>);

#[async_trait]
impl KeptStorage for Storage {
    type Card = Card;

    async fn list_projects(&self) -> Result<Vec<Project>, String> {
        let rx = {
            let mut st = lock(&self.0.state);
            st.project_reads += 1;
            if !st.gated {
                if let Some(message) = &st.projects_error {
                    return Err(message.clone());
                }
                return Ok(st.projects.clone());
            }
            let (tx, rx) = oneshot::channel();
            st.pending.push_back(Pending::Projects(tx));
            rx
        };
        rx.await.map_err(|_| "release dropped".to_string())?
    }

    async fn list_shared_cards(&self, scope: &Scope) -> Result<Vec<Card>, String> {
        let rx = {
            let mut st = lock(&self.0.state);
            *st.card_reads.entry(scope_key(scope)).or_insert(0) += 1;
            if !st.gated {
                if let Some(message) = st.card_errors.get(scope) {
                    return Err(message.clone());
                }
                return Ok(st.cards.get(scope).cloned().unwrap_or_default());
            }
            let (tx, rx) = oneshot::channel();
            st.pending.push_back(Pending::Cards(tx, scope.clone()));
            rx
        };
        rx.await.map_err(|_| "release dropped".to_string())?
    }
}

#[derive(Clone)]
enum Outcome {
    Projects(Result<Arc<Vec<Project>>, String>),
    Cards(Result<Arc<Vec<Card>>, String>),
}

/// A call's promise: running until first awaited, then its settled outcome, re-readable like a JS promise.
enum Slot {
    Running(JoinHandle<Outcome>),
    Settled(Outcome),
}

async fn settle<'a>(
    slots: &'a mut HashMap<String, Slot>,
    name: &str,
) -> Result<&'a Outcome, String> {
    let slot = slots.get_mut(name).ok_or("unknown slot")?;
    if let Slot::Running(handle) = slot {
        let outcome = handle.await.map_err(|e| e.to_string())?;
        *slot = Slot::Settled(outcome);
    }
    match slot {
        Slot::Settled(outcome) => Ok(outcome),
        Slot::Running(_) => Err("slot still running".to_string()),
    }
}

fn outcome_json(outcome: &Outcome) -> Value {
    let result = match outcome {
        Outcome::Projects(Ok(projects)) => Ok(ids_of(projects, |p| &p.id)),
        Outcome::Cards(Ok(cards)) => Ok(ids_of(cards, |c| &c.id)),
        Outcome::Projects(Err(message)) | Outcome::Cards(Err(message)) => Err(message.clone()),
    };
    result.map_or_else(|error| json!({ "error": error }), |ok| json!({ "ok": ok }))
}

fn ids_of<T>(items: &[T], id: impl Fn(&T) -> &str) -> Value {
    Value::Array(items.iter().map(|item| json!(id(item))).collect())
}

async fn flush() {
    for _ in 0..64 {
        tokio::task::yield_now().await;
    }
}

fn str_field<'a>(step: &'a Value, field: &str) -> Result<&'a str, String> {
    step[field]
        .as_str()
        .ok_or_else(|| format!("missing {field} in {step}"))
}

fn scope_field(step: &Value) -> Result<Scope, String> {
    let scope = &step["scope"];
    Ok(Scope {
        org_id: str_field(scope, "orgId")?.to_string(),
        factory_project_id: str_field(scope, "factoryProjectId")?.to_string(),
    })
}

/// Whether two settled calls resolved to the same stored array, i.e. one was served from the cache
/// or shared an in-flight read.
fn same_settled(a: Option<&Slot>, b: Option<&Slot>) -> bool {
    match (a, b) {
        (
            Some(Slot::Settled(Outcome::Projects(Ok(x)))),
            Some(Slot::Settled(Outcome::Projects(Ok(y)))),
        ) => Arc::ptr_eq(x, y),
        (
            Some(Slot::Settled(Outcome::Cards(Ok(x)))),
            Some(Slot::Settled(Outcome::Cards(Ok(y)))),
        ) => Arc::ptr_eq(x, y),
        _ => false,
    }
}

fn apply_state_step(mock: &Mock, kept: &KeptCards<Storage>, step: &Value) -> Result<bool, String> {
    match str_field(step, "op")? {
        "set_projects" => {
            let projects = step["projects"]
                .as_array()
                .ok_or("projects")?
                .iter()
                .map(|p| {
                    Ok(Project {
                        org_id: str_field(p, "orgId")?.to_string(),
                        id: str_field(p, "id")?.to_string(),
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            let mut st = lock(&mock.state);
            st.projects = projects;
            st.projects_error = None;
        }
        "set_projects_error" => {
            lock(&mock.state).projects_error = Some(str_field(step, "message")?.to_string());
        }
        "set_cards" => {
            let scope = scope_field(step)?;
            let items = step["items"]
                .as_array()
                .ok_or("items")?
                .iter()
                .map(|c| {
                    Ok(Card {
                        id: str_field(c, "id")?.to_string(),
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            let mut st = lock(&mock.state);
            st.card_errors.remove(&scope);
            st.cards.insert(scope, items);
        }
        "set_cards_error" => {
            let scope = scope_field(step)?;
            lock(&mock.state)
                .card_errors
                .insert(scope, str_field(step, "message")?.to_string());
        }
        "gate" => lock(&mock.state).gated = step["on"].as_bool().ok_or("on")?,
        "trust" => kept.trust_announcements(),
        "changed" => kept.changed(&scope_field(step)?),
        _ => return Ok(false),
    }
    Ok(true)
}

fn start_call(
    kept: &KeptCards<Storage>,
    slots: &mut HashMap<String, Slot>,
    step: &Value,
) -> Result<bool, String> {
    let handle_kept = kept.clone();
    let handle = match str_field(step, "op")? {
        "call_projects" => {
            tokio::spawn(async move { Outcome::Projects(handle_kept.projects().await) })
        }
        "call_cards" => {
            let scope = scope_field(step)?;
            tokio::spawn(async move { Outcome::Cards(handle_kept.cards(&scope).await) })
        }
        _ => return Ok(false),
    };
    slots.insert(str_field(step, "as")?.to_string(), Slot::Running(handle));
    Ok(true)
}

fn release_next(mock: &Mock, step: &Value) -> Result<(), String> {
    let entry = lock(&mock.state)
        .pending
        .pop_front()
        .ok_or("nothing pending")?;
    let error = step
        .get("error")
        .and_then(Value::as_str)
        .map(str::to_string);
    match entry {
        Pending::Projects(tx) => {
            let result = match error {
                Some(message) => Err(message),
                None => Ok(lock(&mock.state).projects.clone()),
            };
            let _ = tx.send(result);
        }
        Pending::Cards(tx, scope) => {
            let result = match error {
                Some(message) => Err(message),
                None => Ok(lock(&mock.state)
                    .cards
                    .get(&scope)
                    .cloned()
                    .unwrap_or_default()),
            };
            let _ = tx.send(result);
        }
    }
    Ok(())
}

async fn observe_step(
    mock: &Mock,
    slots: &mut HashMap<String, Slot>,
    step: &Value,
) -> Result<Option<Value>, String> {
    let out = match str_field(step, "op")? {
        "await" => {
            let name = str_field(step, "as")?;
            let mut out = outcome_json(settle(slots, name).await?);
            out["op"] = json!("await");
            out["as"] = json!(name);
            out
        }
        "identical" => {
            let a = str_field(step, "a")?.to_string();
            let b = str_field(step, "b")?.to_string();
            settle(slots, &a).await?;
            settle(slots, &b).await?;
            let same = same_settled(slots.get(&a), slots.get(&b));
            json!({ "op": "identical", "a": a, "b": b, "same": same })
        }
        "pending" => {
            let count = lock(&mock.state).pending.len();
            json!({ "op": "pending", "count": count })
        }
        "reads" => {
            let st = lock(&mock.state);
            json!({
                "op": "reads",
                "projects": st.project_reads,
                "cards": st.card_reads,
            })
        }
        _ => return Ok(None),
    };
    Ok(Some(out))
}

async fn run_scenario(scenario: &Value) -> Result<Vec<Value>, String> {
    let mock = Arc::new(Mock::default());
    let kept = KeptCards::new(Storage(Arc::clone(&mock)));
    let mut slots: HashMap<String, Slot> = HashMap::new();
    let mut outputs = Vec::new();
    let steps = scenario["steps"].as_array().ok_or("steps")?;
    for step in steps {
        if apply_state_step(&mock, &kept, step)? {
            continue;
        }
        if start_call(&kept, &mut slots, step)? {
            flush().await;
            continue;
        }
        if str_field(step, "op")? == "release_next" {
            release_next(&mock, step)?;
            flush().await;
            continue;
        }
        match observe_step(&mock, &mut slots, step).await? {
            Some(out) => outputs.push(out),
            None => return Err(format!("unknown op {}", str_field(step, "op")?)),
        }
    }
    Ok(outputs)
}

#[tokio::test(flavor = "current_thread")]
async fn kept_cards_replay_matches_captured_js() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(FIXTURE).map_err(|e| e.to_string())?;
    let scenarios = fixture.as_array().ok_or("fixture is not an array")?;
    if scenarios.is_empty() {
        return Err("fixture has no scenarios".to_string());
    }
    for scenario in scenarios {
        let name = str_field(scenario, "name")?;
        let actual = run_scenario(scenario)
            .await
            .map_err(|e| format!("{name}: {e}"))?;
        let expected = scenario["outputs"].as_array().ok_or("outputs")?;
        if actual.as_slice() != expected.as_slice() {
            return Err(format!("{name}: got {actual:?}, want {expected:?}"));
        }
    }
    Ok(())
}
