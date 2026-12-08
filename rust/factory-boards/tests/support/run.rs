//! Replays one captured scenario: builds the cache from the scenario's setup, feeds its steps
//! verbatim and returns the journal the run produced.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use factory_boards::decl::{Callable, EventRulesDecl, Handler, SourceClosedDecl, ToolRuleDecl};
use factory_boards::project_board_cache::{
    CodeBoard, Console, Fut, OccupiedPhases, ProjectBoardCache, ProjectBoardCacheOptions, Scope,
};
use factory_boards::stored_board::{Behaviour, stored_board_config_with};
use factory_boards::{Board, StoredBoard, resolve_local_factory_skills_path};
use serde_json::{Value, json};

use super::exec::Loop;
use super::json::{Ids, Res, definition_json, opt_text, scope_of, stored_of, strings, text};
use super::ports::{Script, ScriptProjects, Skills, Storage, ops_json};

const FLUSH_ROUNDS: usize = 40;
const SETTLE_ROUNDS: usize = 400;

/// What the fixture records about the code boards a scenario may register.
pub struct Library {
    pub code_boards: Value,
    pub definitions: Value,
}

impl Library {
    pub fn board(&self, name: &str) -> Res<CodeBoard> {
        let entry = self
            .code_boards
            .get(name)
            .ok_or_else(|| format!("no code board {name}"))?;
        let row = stored_of(
            entry
                .get("definition")
                .ok_or("code board needs a definition")?,
        )?;
        let behaviour = behaviour_of(
            entry
                .get("behaviour")
                .ok_or("code board needs a behaviour")?,
        )?;
        let declared =
            stored_board_config_with(&row, behaviour).map_err(|e| e.message().to_owned())?;
        let board = Board::define(&declared).map_err(|e| e.message().to_owned())?;
        let builtin = entry
            .get("builtin")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(CodeBoard {
            board: Rc::new(board),
            builtin,
        })
    }

    pub fn definition(&self, name: &str) -> Res<StoredBoard> {
        stored_of(
            self.definitions
                .get(name)
                .ok_or_else(|| format!("no definition {name}"))?,
        )
    }
}

fn behaviour_of(value: &Value) -> Res<Behaviour> {
    let tools = strings(value.get("tools").ok_or("missing tools")?)?
        .into_iter()
        .map(|name| ToolRuleDecl {
            name,
            on_result: Some(Callable::Function),
            unknown_keys: false,
        })
        .collect();
    let events = value
        .get("events")
        .and_then(Value::as_array)
        .ok_or("missing events")?
        .iter()
        .map(|rules| {
            let handlers = strings(rules.get("events").ok_or("missing handlers")?)?
                .into_iter()
                .map(|name| (name, Some(Handler::Function)))
                .collect();
            Ok(EventRulesDecl {
                integration: text(rules, "integration")?,
                handlers: Some(handlers),
            })
        })
        .collect::<Res<Vec<_>>>()?;
    let closed = value.get("sourceClosed").filter(|closed| !closed.is_null());
    let source_closed = match closed {
        Some(closed) => Some(SourceClosedDecl {
            completed: text(closed, "completed")?,
            canceled: text(closed, "canceled")?,
        }),
        None => None,
    };
    let policy = value
        .get("transitionPolicy")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(Behaviour {
        tools: Some(tools),
        events: Some(events),
        transition_policy: policy.then_some(Callable::Function),
        source_closed,
    })
}

/// The console the capture replaced: every line goes into the journal.
struct JournalConsole {
    script: Rc<Script>,
}

impl Console for JournalConsole {
    fn info(&self, message: &str) {
        self.script
            .record(json!({ "t": "console.info", "msg": message }));
    }

    fn debug(&self, message: &str) {
        self.script
            .record(json!({ "t": "console.debug", "msg": message }));
    }

    fn warn(&self, message: &str) {
        self.script
            .record(json!({ "t": "console.warn", "msg": message }));
    }
}

fn flag(setup: &Value, key: &str) -> bool {
    setup.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn options_of(
    library: &Library,
    scenario: &Value,
    script: &Rc<Script>,
    clock: &Rc<Cell<f64>>,
) -> Res<ProjectBoardCacheOptions> {
    let setup = scenario.get("setup").ok_or("scenario needs a setup")?;
    let boards = strings(setup.get("boards").ok_or("setup needs boards")?)?
        .iter()
        .map(|name| library.board(name))
        .collect::<Res<Vec<_>>>()?;
    let mut options = ProjectBoardCacheOptions::new(
        boards,
        Rc::new(Storage {
            script: Rc::clone(script),
        }),
    );
    options.code_skills = strings(setup.get("codeSkills").ok_or("setup needs codeSkills")?)?;
    if flag(setup, "localSkills") {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cache-local-skills");
        options.local_skills_root = resolve_local_factory_skills_path(&base, None);
    }
    options.recheck_ms = setup.get("recheckMs").and_then(Value::as_f64);
    let now = Rc::clone(clock);
    options.now = Some(Rc::new(move || now.get()));
    options.console = Some(Rc::new(JournalConsole {
        script: Rc::clone(script),
    }));
    if flag(setup, "customWarn") {
        let script = Rc::clone(script);
        options.warn = Some(Rc::new(move |message: &str| {
            script.record(json!({ "t": "warn", "msg": message }))
        }));
    }
    if flag(setup, "projects") {
        let has = flag(setup, "retiredAutomationSettings");
        options.projects = Some(Rc::new(ScriptProjects {
            script: Rc::clone(script),
            has_retired_settings: has,
        }));
    }
    if flag(setup, "projectSkills") {
        options.project_skills = Some(Rc::new(Skills {
            script: Rc::clone(script),
        }));
    }
    hooks_of(setup, script, &mut options);
    Ok(options)
}

fn hooks_of(setup: &Value, script: &Rc<Script>, options: &mut ProjectBoardCacheOptions) {
    if flag(setup, "reviewBoardInUse") {
        let script = Rc::clone(script);
        options.review_board_in_use = Some(Rc::new(move |scope: Scope| {
            let call = script.port(
                "reviewBoardInUse",
                json!([super::json::scope_json(&scope)]),
                None,
            );
            Box::pin(async move {
                call.await?
                    .as_bool()
                    .ok_or_else(|| "reviewBoardInUse needs a bool".to_owned())
            })
        }));
    }
    if flag(setup, "releaseReviewCards") {
        let script = Rc::clone(script);
        options.release_review_cards = Some(Rc::new(move |ops, scope: Scope| {
            let args = json!([ops_json(&ops), super::json::scope_json(&scope)]);
            let call = script.port("releaseReviewCards", args, None);
            Box::pin(async move { call.await.map(|_| ()) })
        }));
    }
    if flag(setup, "occupiedPhases") {
        let script = Rc::clone(script);
        options.occupied_phases = Some(Rc::new(move |scope: Scope, ops| {
            let args = json!([super::json::scope_json(&scope), ops_json(&ops)]);
            let call = script.port("occupiedPhases", args, None);
            Box::pin(async move { occupied_of(&call.await?) })
        }));
    }
}

/// The scripted `[board, phases]` list as the driver builds it: a `Map` of boards to `Set`s of
/// phases, so a repeated phase is kept once and a repeated board keeps its first position.
fn occupied_of(value: &Value) -> Res<Option<OccupiedPhases>> {
    if value.is_null() {
        return Ok(None);
    }
    let entries = value.as_array().ok_or("occupiedPhases needs a list")?;
    let mut occupied: OccupiedPhases = Vec::new();
    for entry in entries {
        let board = entry
            .get(0)
            .and_then(Value::as_str)
            .ok_or("missing board")?;
        let mut phases: Vec<String> = Vec::new();
        for phase in strings(entry.get(1).ok_or("missing phases")?)? {
            if !phases.contains(&phase) {
                phases.push(phase);
            }
        }
        match occupied.iter_mut().find(|(known, _)| known == board) {
            Some(slot) => slot.1 = phases,
            None => occupied.push((board.to_owned(), phases)),
        }
    }
    Ok(Some(occupied))
}

type Done = Rc<RefCell<Option<Result<Value, String>>>>;

/// The state one run threads through its steps.
struct Run {
    lp: Rc<Loop>,
    script: Rc<Script>,
    cache: Rc<ProjectBoardCache>,
    ids: Rc<RefCell<Ids>>,
    clock: Rc<Cell<f64>>,
    tasks: Vec<(String, Done)>,
    library: Rc<Library>,
}

pub fn run_scenario(library: &Rc<Library>, scenario: &Value) -> Res<Vec<Value>> {
    let lp = Loop::new();
    let ports = scenario
        .get("ports")
        .and_then(Value::as_object)
        .ok_or("scenario needs ports")?;
    let script = Script::new(
        Rc::clone(&lp),
        ports
            .iter()
            .map(|(k, v)| (k.clone(), v.as_array().cloned().unwrap_or_default()))
            .collect::<HashMap<_, _>>(),
    );
    let clock = Rc::new(Cell::new(0.0));
    let options = options_of(library, scenario, &script, &clock)?;
    let cache = Rc::new(ProjectBoardCache::new(options)?);
    let ids = Rc::new(RefCell::new(Ids::default()));
    ids.borrow_mut().id(cache.code_registry());
    let mut run = Run {
        lp,
        script,
        cache,
        ids,
        clock,
        tasks: Vec::new(),
        library: Rc::clone(library),
    };
    for step in scenario
        .get("steps")
        .and_then(Value::as_array)
        .ok_or("scenario needs steps")?
    {
        run.lp.drain();
        run.step(step)?;
    }
    run.lp.drain();
    if let Some((id, _)) = run.tasks.iter().find(|(_, done)| done.borrow().is_none()) {
        return Err(format!("task {id} left running"));
    }
    Ok(run.script.events.take())
}

impl Run {
    fn step(&mut self, step: &Value) -> Res<()> {
        match text(step, "op")?.as_str() {
            "start" => self.start(step),
            "flush" => {
                (0..FLUSH_ROUNDS).for_each(|_| self.lp.round());
                Ok(())
            }
            "settle" => self.settle(&text(step, "id")?),
            "release" => {
                self.script.gate(&text(step, "gate")?).release();
                Ok(())
            }
            "advance" => {
                self.clock.set(
                    self.clock.get()
                        + step
                            .get("ms")
                            .and_then(Value::as_f64)
                            .ok_or("advance needs ms")?,
                );
                Ok(())
            }
            "pending" => {
                let ids: Vec<&String> = self
                    .tasks
                    .iter()
                    .filter(|(_, d)| d.borrow().is_none())
                    .map(|(id, _)| id)
                    .collect();
                self.script.record(json!({ "t": "pending", "ids": ids }));
                Ok(())
            }
            _ => self.sync_step(step),
        }
    }

    fn settle(&mut self, id: &str) -> Res<()> {
        let done = self
            .tasks
            .iter()
            .find(|(known, _)| known == id)
            .map(|(_, d)| Rc::clone(d))
            .ok_or("unknown task")?;
        for _ in 0..SETTLE_ROUNDS {
            if done.borrow().is_some() {
                break;
            }
            self.lp.round();
        }
        let outcome = done
            .borrow()
            .clone()
            .ok_or_else(|| format!("task {id} never settled"))?;
        self.script.record(match outcome {
            Ok(value) => json!({ "t": "result", "id": id, "ok": value }),
            Err(error) => json!({ "t": "result", "id": id, "error": error }),
        });
        Ok(())
    }

    fn start(&mut self, step: &Value) -> Res<()> {
        let id = text(step, "id")?;
        let scope = step
            .get("scope")
            .filter(|scope| !scope.is_null())
            .map(scope_of)
            .transpose()?;
        let call = self.call(&text(step, "call")?, scope)?;
        let done: Done = Rc::default();
        let finished = Rc::clone(&done);
        self.lp.spawn(async move {
            let outcome = call.await;
            *finished.borrow_mut() = Some(outcome);
        });
        self.tasks.push((id, done));
        Ok(())
    }

    fn call(&self, call: &str, scope: Option<Scope>) -> Res<Fut<Result<Value, String>>> {
        let (cache, ids) = (Rc::clone(&self.cache), Rc::clone(&self.ids));
        let need = |scope: Option<Scope>| scope.ok_or_else(|| format!("{call} needs a scope"));
        Ok(match call {
            "describe" => {
                let scope = need(scope)?;
                Box::pin(async move {
                    let described = cache.describe(&scope).await?;
                    Ok(ids.borrow_mut().description(&described))
                })
            }
            "seedNewProject" => {
                let scope = need(scope)?;
                Box::pin(async move {
                    let described = cache.seed_new_project(&scope).await?;
                    Ok(ids.borrow_mut().description(&described))
                })
            }
            "load" => {
                let scope = need(scope)?;
                Box::pin(async move {
                    let loaded = cache.load(&scope).await?;
                    Ok(ids.borrow_mut().registry(&loaded))
                })
            }
            "preload" => Box::pin(async move { cache.preload().await.map(|()| Value::Null) }),
            "projectSkillNames" => {
                let scope = need(scope)?;
                Box::pin(async move { Ok(json!(cache.project_skill_names(&scope).await?)) })
            }
            other => return Err(format!("unknown call {other}")),
        })
    }

    fn sync_step(&mut self, step: &Value) -> Res<()> {
        let op = text(step, "op")?;
        let scope = || scope_of(step.get("scope").ok_or("step needs a scope")?);
        let out = match op.as_str() {
            "invalidate" => {
                self.cache.invalidate(&scope()?);
                return Ok(());
            }
            "remember" => {
                let name = text(step, "board")?;
                let mut board = self.library.definition(&name)?;
                if let Some(renamed) = opt_text(step, "name") {
                    board.name = renamed;
                }
                self.cache.remember_board_for_all_projects(board);
                json!(name)
            }
            "seeds" => json!(
                self.cache
                    .seeds()
                    .iter()
                    .map(definition_json)
                    .collect::<Vec<_>>()
            ),
            "seedFor" => self.seed_for(step)?,
            "forProject" => {
                self.for_project(&scope()?);
                return Ok(());
            }
            "codeSkills" => json!(self.cache.code_skills()),
            other => return Err(format!("unknown step {other}")),
        };
        self.script
            .record(json!({ "t": "sync", "op": op, "out": out }));
        Ok(())
    }

    fn seed_for(&self, step: &Value) -> Res<Value> {
        let created_by = step.get("row").and_then(|row| opt_text(row, "createdBy"));
        let row = created_by.map(|created_by| StoredBoard {
            created_by,
            ..StoredBoard::default()
        });
        let key = text(step, "key")?;
        Ok(self
            .cache
            .seed_for(&key, row.as_ref())
            .as_ref()
            .map_or(Value::Null, definition_json))
    }

    /// Records the synchronous read, then keeps the cold load it started running as a background
    /// task (the original's un-awaited `load(scope).catch()`).
    fn for_project(&self, scope: &Scope) {
        let read = self.cache.for_project(scope);
        let mut shown = self.ids.borrow_mut().registry(&read.registry);
        if let Some(map) = shown.as_object_mut() {
            map.insert(
                "code".to_owned(),
                json!(Rc::ptr_eq(&read.registry, self.cache.code_registry())),
            );
        }
        self.script
            .record(json!({ "t": "sync", "op": "forProject", "out": shown }));
        if let Some(warm_up) = read.warm_up {
            self.lp.spawn(warm_up);
        }
    }
}
