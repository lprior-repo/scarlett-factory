//! The fake ports of the capture: each call is journaled with its arguments, yields one
//! `setImmediate`, may park on a gate, runs its scripted hooks, then answers from the script.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use factory_boards::StoredBoard;
use factory_boards::project_board_cache::{
    AdoptOptions, BoardMigration, BoardStorage, ContextFn, Fut, MigrationChange, MigrationContext,
    Ops, PortResult, ProjectRef, ProjectSkills, Projects, Scope, SeedOptions, Snapshot,
};
use serde_json::{Value, json};

use super::exec::{Gate, Loop};
use super::json::{definition_json, scope_json, stored_of, strings, text};

type HookFn = Rc<dyn Fn(Value) -> Fut<Result<Value, String>>>;

/// Everything the fakes share: the script, the journal and the gates.
pub struct Script {
    pub lp: Rc<Loop>,
    ports: HashMap<String, Vec<Value>>,
    counters: RefCell<HashMap<String, usize>>,
    pub events: RefCell<Vec<Value>>,
    gates: RefCell<HashMap<String, Rc<Gate>>>,
}

impl Script {
    pub fn new(lp: Rc<Loop>, ports: HashMap<String, Vec<Value>>) -> Rc<Self> {
        Rc::new(Self {
            lp,
            ports,
            counters: RefCell::default(),
            events: RefCell::default(),
            gates: RefCell::default(),
        })
    }

    pub fn record(&self, event: Value) {
        self.events.borrow_mut().push(event);
    }

    pub fn gate(&self, name: &str) -> Rc<Gate> {
        Rc::clone(self.gates.borrow_mut().entry(name.to_owned()).or_default())
    }

    /// One port call: journal it, yield a macrotask, honour a gate, run hooks, answer.
    pub fn port(
        self: &Rc<Self>,
        name: &str,
        args: Value,
        hooks: Option<HookFn>,
    ) -> Fut<Result<Value, String>> {
        self.record(json!({ "t": "call", "port": name, "args": args }));
        let me = Rc::clone(self);
        let port = name.to_owned();
        let response = self.next_response(name);
        Box::pin(async move {
            let response =
                response.ok_or_else(|| format!("scenario has no response for {port}"))?;
            me.lp.tick().await;
            if let Some(gate) = response.get("gate").and_then(Value::as_str) {
                me.gate(gate).wait().await;
            }
            for hook in response
                .get("hooks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                me.run_hook(hook, hooks.as_ref()).await?;
            }
            if let Some(error) = response.get("error").and_then(Value::as_str) {
                return Err(error.to_owned());
            }
            Ok(response.get("value").cloned().unwrap_or(Value::Null))
        })
    }

    fn next_response(&self, name: &str) -> Option<Value> {
        let responses = self.ports.get(name)?;
        let mut counters = self.counters.borrow_mut();
        let index = counters.get(name).map_or(0, |last| last + 1);
        counters.insert(name.to_owned(), index);
        responses
            .get(index.min(responses.len().saturating_sub(1)))
            .cloned()
    }

    async fn run_hook(&self, hook: &Value, hooks: Option<&HookFn>) -> Result<(), String> {
        let name = text(hook, "name")?;
        let run = hooks.ok_or_else(|| format!("no hook {name}"))?;
        match run(hook.clone()).await {
            Ok(result) => {
                self.record(json!({ "t": "hook", "name": name, "result": result }));
                Ok(())
            }
            Err(error) => {
                self.record(json!({ "t": "hook", "name": name, "error": error }));
                Err(error)
            }
        }
    }
}

pub fn ops_of(hook: &Value) -> Ops {
    Rc::new(json!({ "tx": hook.get("ops").cloned().unwrap_or(Value::Null) }))
}

pub fn ops_json(ops: &Ops) -> Value {
    (**ops)
        .downcast_ref::<Value>()
        .cloned()
        .unwrap_or(Value::Null)
}

fn definitions(boards: &[StoredBoard]) -> Value {
    Value::Array(boards.iter().map(definition_json).collect())
}

/// `StoredBoardsStorage`.
pub struct Storage {
    pub script: Rc<Script>,
}

impl BoardStorage for Storage {
    fn seeded_board_keys(&self, scope: Scope) -> Fut<PortResult<Option<Vec<String>>>> {
        let call = self
            .script
            .port("seededBoardKeys", json!([scope_json(&scope)]), None);
        Box::pin(async move {
            let value = call.await?;
            if value.is_null() {
                Ok(None)
            } else {
                strings(&value).map(Some)
            }
        })
    }

    fn seed_boards(
        &self,
        scope: Scope,
        seeds: Vec<StoredBoard>,
        options: SeedOptions,
    ) -> Fut<PortResult<()>> {
        let mut shown = json!({
            "onlyIntoEmpty": options.only_into_empty,
            "intoEmpty": definitions(&options.into_empty),
        });
        if let (Some(actor), Some(map)) = (&options.actor, shown.as_object_mut()) {
            map.insert("actor".to_owned(), json!(actor));
        }
        if let (Some(_), Some(map)) = (&options.before, shown.as_object_mut()) {
            map.insert("before".to_owned(), json!("<fn>"));
        }
        let before = options.before.clone();
        let hooks: HookFn = Rc::new(move |hook| {
            let before = before.clone();
            Box::pin(async move {
                let board = text(&hook, "board")?;
                match before {
                    Some(before) => before(ops_of(&hook), board).await.map(|()| Value::Null),
                    None => Err("seedBoards has no before hook".to_owned()),
                }
            })
        });
        let args = json!([scope_json(&scope), definitions(&seeds), shown]);
        let call = self.script.port("seedBoards", args, Some(hooks));
        Box::pin(async move { call.await.map(|_| ()) })
    }

    fn adopt_seed(
        &self,
        scope: Scope,
        seed: StoredBoard,
        options: AdoptOptions,
    ) -> Fut<PortResult<()>> {
        let hooks: HookFn = Rc::new(move |hook| {
            let when = Rc::clone(&options.when);
            let before = Rc::clone(&options.before);
            Box::pin(async move {
                match text(&hook, "name")?.as_str() {
                    "when" => {
                        let row = stored_of(hook.get("row").ok_or("when needs a row")?)?;
                        Ok(Value::Bool(when(&row)))
                    }
                    _ => before(ops_of(&hook)).await.map(|()| Value::Null),
                }
            })
        });
        let args = json!([scope_json(&scope), definition_json(&seed), { "when": "<fn>", "before": "<fn>" }]);
        let call = self.script.port("adoptSeed", args, Some(hooks));
        Box::pin(async move { call.await.map(|_| ()) })
    }

    fn read_version(&self, scope: Scope) -> Fut<PortResult<String>> {
        let call = self
            .script
            .port("readVersion", json!([scope_json(&scope)]), None);
        Box::pin(async move { text(&json!({ "v": call.await? }), "v") })
    }

    fn snapshot(&self, scope: Scope) -> Fut<PortResult<Snapshot>> {
        let call = self
            .script
            .port("snapshot", json!([scope_json(&scope)]), None);
        Box::pin(async move {
            let value = call.await?;
            let boards = value
                .get("boards")
                .and_then(Value::as_array)
                .ok_or("snapshot needs boards")?;
            Ok(Snapshot {
                version: text(&value, "version")?,
                boards: boards.iter().map(stored_of).collect::<Result<_, _>>()?,
            })
        })
    }

    fn apply_board_migrations(
        &self,
        scope: Scope,
        migrations: Vec<BoardMigration>,
        context: ContextFn,
    ) -> Fut<PortResult<Vec<MigrationChange>>> {
        let shown: Vec<Value> = migrations
            .iter()
            .map(|m| json!({ "key": m.key, "boardKey": m.board_key, "noop": m.no_op }))
            .collect();
        let script = Rc::clone(&self.script);
        let hooks: HookFn = Rc::new(move |hook| {
            let context = Rc::clone(&context);
            let script = Rc::clone(&script);
            Box::pin(async move { context_hook(&script, &context, &hook).await })
        });
        let args = json!([scope_json(&scope), shown, "<fn>"]);
        let call = self.script.port("applyBoardMigrations", args, Some(hooks));
        Box::pin(async move {
            let value = call.await?;
            value
                .as_array()
                .ok_or("applyBoardMigrations needs a list")?
                .iter()
                .map(|change| {
                    Ok(MigrationChange {
                        board_key: text(change, "boardKey")?,
                        filled: strings(change.get("filled").ok_or("missing filled")?)?,
                    })
                })
                .collect()
        })
    }
}

/// Builds the migration context in the transaction, journals what it reads, then raises the
/// scripted warnings through it.
async fn context_hook(script: &Script, context: &ContextFn, hook: &Value) -> Result<Value, String> {
    let ctx: MigrationContext = context(ops_of(hook)).await?;
    let mut code_phases = serde_json::Map::new();
    for key in strings(hook.get("codePhases").ok_or("missing codePhases")?)? {
        let phases = (ctx.code_phases)(&key);
        code_phases.insert(key, phases.map_or(Value::Null, |phases| json!(phases)));
    }
    let retired = ctx
        .retired_settings
        .as_ref()
        .and_then(|settings| settings.downcast_ref::<Value>().cloned())
        .unwrap_or(Value::Null);
    let occupied = ctx
        .occupied_phases
        .as_ref()
        .map_or(Value::Null, |occupied| json!(occupied));
    let result = json!({ "retiredSettings": retired, "occupiedPhases": occupied, "codePhases": code_phases });
    script.record(json!({ "t": "hook", "name": "context", "result": result }));
    for message in strings(hook.get("warn").ok_or("missing warn")?)? {
        (ctx.warn)(&message);
    }
    Ok(Value::Null)
}

/// `projects`.
pub struct ScriptProjects {
    pub script: Rc<Script>,
    pub has_retired_settings: bool,
}

impl Projects for ScriptProjects {
    fn list_all(&self) -> Fut<PortResult<Vec<ProjectRef>>> {
        let call = self.script.port("listAll", json!([]), None);
        Box::pin(async move {
            call.await?
                .as_array()
                .ok_or("listAll needs a list")?
                .iter()
                .map(|project| {
                    Ok(ProjectRef {
                        org_id: text(project, "orgId")?,
                        id: text(project, "id")?,
                    })
                })
                .collect()
        })
    }

    fn retired_automation_settings(
        &self,
        project: ProjectRef,
        ops: Ops,
    ) -> Option<Fut<PortResult<Option<Rc<dyn Any>>>>> {
        if !self.has_retired_settings {
            return None;
        }
        let shown = json!({ "orgId": project.org_id, "id": project.id });
        let call = self.script.port(
            "retiredAutomationSettings",
            json!([shown, ops_json(&ops)]),
            None,
        );
        Some(Box::pin(async move {
            let value = call.await?;
            Ok((!value.is_null()).then(|| Rc::new(value) as Rc<dyn Any>))
        }))
    }
}

/// `projectSkills`.
pub struct Skills {
    pub script: Rc<Script>,
}

impl ProjectSkills for Skills {
    fn names(&self, scope: Scope) -> Fut<PortResult<Vec<String>>> {
        let call = self.script.port("names", json!([scope_json(&scope)]), None);
        Box::pin(async move { strings(&call.await?) })
    }

    fn revision(&self, scope: Scope) -> Fut<PortResult<i64>> {
        let call = self
            .script
            .port("revision", json!([scope_json(&scope)]), None);
        Box::pin(async move {
            call.await?
                .as_i64()
                .ok_or_else(|| "revision needs a number".to_owned())
        })
    }
}
