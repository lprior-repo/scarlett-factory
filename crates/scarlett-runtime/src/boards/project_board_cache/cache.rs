use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::flight::{Flight, LoadResult, Sched, YieldNow};
use super::ports::{BoardStorage, ProjectSkills, Projects};
use super::types::{
    BoardDescription, BoardDetails, Clock, CodeBoard, Console, DetailsSource, Fut,
    OccupiedPhasesFn, PortResult, ProjectRef, ReleaseReviewCards, ReviewBoardInUse, Scope,
    SeedOptions, StderrConsole, Warn,
};
use crate::boards::board::Board;
use crate::boards::board_definition::board_definition_of;
use crate::boards::project_boards::NEW_PROJECT_SEED_ACTOR;
use crate::boards::registry::BoardRegistry;
use crate::boards::review_board::review_board;
use crate::boards::skill_problems::find_board_skill_problems;
use crate::boards::stored_board::StoredBoard;
use crate::boards::work_seed::work_seed_with_triage;

const DEFAULT_RECHECK_MS: f64 = 1000.0;
const PRELOAD_CONCURRENCY: usize = 8;
const SNAPSHOT_ATTEMPTS: usize = 3;
pub(super) const UNREAD_SKILLS_REVISION: i64 = -1;

pub struct ProjectBoardCacheOptions {
    pub code_boards: Vec<CodeBoard>,
    pub storage: Rc<dyn BoardStorage>,
    pub projects: Option<Rc<dyn Projects>>,
    pub code_skills: Vec<String>,
    pub local_skills_root: Option<PathBuf>,
    pub project_skills: Option<Rc<dyn ProjectSkills>>,
    pub recheck_ms: Option<f64>,
    pub now: Option<Clock>,
    pub warn: Option<Warn>,
    pub console: Option<Rc<dyn Console>>,
    pub review_board_in_use: Option<ReviewBoardInUse>,
    pub release_review_cards: Option<ReleaseReviewCards>,
    pub occupied_phases: Option<OccupiedPhasesFn>,
}

impl ProjectBoardCacheOptions {
    pub fn new(code_boards: Vec<CodeBoard>, storage: Rc<dyn BoardStorage>) -> Self {
        Self {
            code_boards,
            storage,
            projects: None,
            code_skills: Vec::new(),
            local_skills_root: None,
            project_skills: None,
            recheck_ms: None,
            now: None,
            warn: None,
            console: None,
            review_board_in_use: None,
            release_review_cards: None,
            occupied_phases: None,
        }
    }
}

pub(super) struct Config {
    pub storage: Rc<dyn BoardStorage>,
    pub projects: Option<Rc<dyn Projects>>,
    pub project_skills: Option<Rc<dyn ProjectSkills>>,
    pub review_board_in_use: Option<ReviewBoardInUse>,
    pub release_review_cards: Option<ReleaseReviewCards>,
    pub occupied_phases: Option<OccupiedPhasesFn>,
    pub code_skills: Vec<String>,
    pub local_skills_root: Option<PathBuf>,
    pub recheck_ms: f64,
    pub now: Clock,
    pub warn: Warn,
    pub console: Rc<dyn Console>,
}

pub(super) struct Entry {
    pub boards: Rc<BoardDescription>,
    pub version: String,
    pub review_in_use: bool,
    pub skills_revision: i64,
    pub checked_at: Cell<f64>,
}

#[derive(Default)]
pub(super) struct State {
    pub entries: HashMap<String, Rc<Entry>>,
    pub loading: HashMap<String, Flight>,
    pub generations: HashMap<String, u64>,
    pub warned: HashSet<String>,
    pub seeded: HashSet<String>,
    /// Keys with a seed pass currently running, so two generations cannot run
    /// seed writes (migrations, adoption) concurrently.
    pub seeding: HashSet<String>,
    pub app_boards: Vec<StoredBoard>,
    pub next_flight: u64,
}

pub(super) struct Inner {
    pub cfg: Config,
    pub code_boards: Vec<CodeBoard>,
    pub code_registry: Rc<BoardRegistry>,
    pub review_board: Rc<Board>,
    pub code_details: Vec<(String, BoardDetails)>,
    pub seeds: Vec<(String, StoredBoard)>,
    pub state: RefCell<State>,
    pub sched: Rc<Sched>,
}

pub(super) enum Lookup {
    Fresh(Rc<BoardDescription>),
    Running(Flight),
}

impl Inner {
    fn from_options(options: ProjectBoardCacheOptions) -> Result<Self, String> {
        let code_registry = BoardRegistry::of(
            options
                .code_boards
                .iter()
                .map(|code| Rc::clone(&code.board))
                .collect(),
        )?;
        let console: Rc<dyn Console> = options.console.unwrap_or_else(|| Rc::new(StderrConsole));
        let warn: Warn = options.warn.unwrap_or_else(|| {
            let console = Rc::clone(&console);
            Rc::new(move |message: &str| console.warn(&format!("[factory] {message}")))
        });
        let code_details = details_of(
            &options.code_boards,
            &options.code_skills,
            options.local_skills_root.as_deref(),
        );
        let seeds = options
            .code_boards
            .iter()
            .map(|code| (code.board.id().to_owned(), board_definition_of(&code.board)))
            .collect();
        Ok(Self {
            cfg: Config {
                storage: options.storage,
                projects: options.projects,
                project_skills: options.project_skills,
                review_board_in_use: options.review_board_in_use,
                release_review_cards: options.release_review_cards,
                occupied_phases: options.occupied_phases,
                code_skills: options.code_skills,
                local_skills_root: options.local_skills_root,
                recheck_ms: options.recheck_ms.unwrap_or(DEFAULT_RECHECK_MS),
                now: options.now.unwrap_or_else(|| Rc::new(system_now_ms)),
                warn,
                console,
            },
            code_boards: options.code_boards,
            code_registry: Rc::new(code_registry),
            review_board: Rc::new(review_board().map_err(|error| error.message().to_owned())?),
            code_details,
            seeds,
            state: RefCell::new(State::default()),
            sched: Sched::new(),
        })
    }

    pub(super) fn generation(&self, key: &str) -> u64 {
        self.state
            .borrow()
            .generations
            .get(key)
            .copied()
            .unwrap_or(0)
    }

    pub(super) fn warn_once(&self, key: String, message: &str, debug: bool) {
        if !self.state.borrow_mut().warned.insert(key) {
            return;
        }
        if debug {
            self.cfg.console.debug(&format!("[factory] {message}"));
        } else {
            (self.cfg.warn)(message);
        }
    }

    pub(super) fn lookup(self: &Rc<Self>, scope: &Scope) -> Lookup {
        let key = scope.key();
        {
            let state = self.state.borrow();
            if let Some(entry) = state.entries.get(&key)
                && (self.cfg.now)() - entry.checked_at.get() < self.cfg.recheck_ms
            {
                return Lookup::Fresh(Rc::clone(&entry.boards));
            }
            if let Some(running) = state.loading.get(&key) {
                return Lookup::Running(running.clone());
            }
        }
        Lookup::Running(self.start_flight(scope, key))
    }

    pub(super) async fn describe(self: &Rc<Self>, scope: &Scope) -> LoadResult {
        match self.lookup(scope) {
            Lookup::Fresh(boards) => Ok(boards),
            Lookup::Running(flight) => flight.handle.wait().await,
        }
    }

    pub(super) async fn load(self: &Rc<Self>, scope: &Scope) -> PortResult<Rc<BoardRegistry>> {
        let described = self.describe(scope).await;
        YieldNow::default().await;
        described.map(|description| Rc::clone(&description.registry))
    }

    pub(super) async fn seed_new_project(self: &Rc<Self>, scope: &Scope) -> LoadResult {
        let into_empty = self.state.borrow().app_boards.clone();
        if !self.seeds.is_empty() || !into_empty.is_empty() {
            let seeds = self.seeds.iter().map(|(_, seed)| seed.clone()).collect();
            let options = SeedOptions {
                actor: Some(NEW_PROJECT_SEED_ACTOR.to_owned()),
                only_into_empty: self.only_into_empty(),
                into_empty,
                before: None,
            };
            self.cfg
                .storage
                .seed_boards(scope.clone(), seeds, options)
                .await?;
        }
        let described = self.describe(scope).await;
        YieldNow::default().await;
        described
    }

    pub(super) async fn preload(self: &Rc<Self>) -> PortResult<()> {
        let projects = match &self.cfg.projects {
            Some(source) => source.list_all().await?,
            None => Vec::new(),
        };
        let projects = Rc::new(projects);
        let next = Rc::new(Cell::new(0));
        let workers: Vec<_> = (0..PRELOAD_CONCURRENCY.min(projects.len()))
            .map(|_| {
                let worker =
                    preload_worker(Rc::clone(self), Rc::clone(&projects), Rc::clone(&next));
                self.sched.spawn(worker)
            })
            .collect();
        for worker in workers {
            worker.wait().await;
        }
        Ok(())
    }

    fn start_flight(self: &Rc<Self>, scope: &Scope, key: String) -> Flight {
        let (id, generation) = {
            let mut state = self.state.borrow_mut();
            state.next_flight += 1;
            (
                state.next_flight,
                state.generations.get(&key).copied().unwrap_or(0),
            )
        };
        let inner = Rc::clone(self);
        let scope = scope.clone();
        let flight_key = key.clone();
        let load = async move {
            let result = inner.refresh(&scope, &flight_key, generation).await;
            YieldNow::default().await;
            inner.finish_flight(&flight_key, id);
            YieldNow::default().await;
            YieldNow::default().await;
            result
        };
        let flight = Flight {
            id,
            handle: self.sched.spawn(load),
        };
        self.state.borrow_mut().loading.insert(key, flight.clone());
        flight
    }

    fn finish_flight(&self, key: &str, id: u64) {
        let mut state = self.state.borrow_mut();
        if state
            .loading
            .get(key)
            .is_some_and(|running| running.id == id)
        {
            state.loading.remove(key);
        }
    }

    async fn refresh(self: &Rc<Self>, scope: &Scope, key: &str, generation: u64) -> LoadResult {
        self.seed(scope, key).await;
        YieldNow::default().await;
        let current = self.state.borrow().entries.get(key).cloned();
        let version = self.cfg.storage.read_version(scope.clone()).await?;
        let review_in_use = match &self.cfg.review_board_in_use {
            Some(in_use) => in_use(scope.clone()).await?,
            None => {
                YieldNow::default().await;
                false
            }
        };
        let mut skills_revision = self.project_skills_revision(scope).await;
        if self.generation(key) == generation
            && let Some(entry) = current
            && entry.version == version
            && entry.review_in_use == review_in_use
            && entry.skills_revision == skills_revision
            && skills_revision != UNREAD_SKILLS_REVISION
        {
            entry.checked_at.set((self.cfg.now)());
            return Ok(Rc::clone(&entry.boards));
        }
        let snapshot = self.consistent_snapshot(scope).await;
        YieldNow::default().await;
        let snapshot = snapshot?;
        let project_skills = self.read_project_skill_names(scope).await;
        if project_skills.is_none() {
            skills_revision = UNREAD_SKILLS_REVISION;
        }
        let none = HashSet::new();
        let boards = Rc::new(self.compile(
            scope,
            &snapshot.boards,
            review_in_use,
            project_skills.as_ref().unwrap_or(&none),
        )?);
        if self.generation(key) == generation {
            let entry = Entry {
                boards: Rc::clone(&boards),
                version: snapshot.version,
                review_in_use,
                skills_revision,
                checked_at: Cell::new((self.cfg.now)()),
            };
            self.state
                .borrow_mut()
                .entries
                .insert(key.to_owned(), Rc::new(entry));
        }
        Ok(boards)
    }

    async fn consistent_snapshot(&self, scope: &Scope) -> PortResult<super::types::Snapshot> {
        let mut snapshot = self.cfg.storage.snapshot(scope.clone()).await?;
        for _ in 1..SNAPSHOT_ATTEMPTS {
            if self.cfg.storage.read_version(scope.clone()).await? == snapshot.version {
                break;
            }
            snapshot = self.cfg.storage.snapshot(scope.clone()).await?;
        }
        Ok(snapshot)
    }

    async fn project_skills_revision(&self, scope: &Scope) -> i64 {
        let revision = match &self.cfg.project_skills {
            None => 0,
            Some(skills) => skills
                .revision(scope.clone())
                .await
                .unwrap_or(UNREAD_SKILLS_REVISION),
        };
        YieldNow::default().await;
        revision
    }

    pub(super) async fn project_skill_names(&self, scope: &Scope) -> PortResult<Vec<String>> {
        let Some(skills) = &self.cfg.project_skills else {
            return Ok(Vec::new());
        };
        let mut names: Vec<String> = Vec::new();
        for name in skills.names(scope.clone()).await? {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        Ok(names)
    }

    async fn read_project_skill_names(&self, scope: &Scope) -> Option<HashSet<String>> {
        let read = self.project_skill_names(scope).await;
        YieldNow::default().await;
        YieldNow::default().await;
        let names = match read {
            Ok(names) => Some(names.into_iter().collect()),
            Err(error) => {
                self.warn_once(
                    format!("project-skills:{}", scope.key()),
                    &format!(
                        "Could not read the skills project {} created; boards that run them show them as missing: {error}",
                        scope.factory_project_id
                    ),
                    false,
                );
                None
            }
        };
        YieldNow::default().await;
        names
    }

    pub(super) fn is_factory_work(&self, key: &str) -> bool {
        key == "work"
            && self
                .code_boards
                .iter()
                .any(|code| code.board.id() == key && code.builtin)
    }

    pub(super) fn only_into_empty(&self) -> Vec<String> {
        if self.is_factory_work("work") {
            vec!["work".to_owned()]
        } else {
            Vec::new()
        }
    }

    pub(super) fn seeds_now(&self) -> Vec<StoredBoard> {
        self.seeds
            .iter()
            .map(|(key, seed)| {
                if self.is_factory_work(key) {
                    work_seed_with_triage()
                } else {
                    seed.clone()
                }
            })
            .collect()
    }
}

fn details_of(
    code_boards: &[CodeBoard],
    code_skills: &[String],
    local_skills_root: Option<&Path>,
) -> Vec<(String, BoardDetails)> {
    let none = HashSet::new();
    code_boards
        .iter()
        .map(|code| {
            let source = if code.builtin {
                DetailsSource::Builtin
            } else {
                DetailsSource::App
            };
            let problems =
                find_board_skill_problems(&code.board, code_skills, local_skills_root, &none);
            let details = BoardDetails {
                source,
                editable: true,
                problems,
            };
            (code.board.id().to_owned(), details)
        })
        .collect()
}

fn system_now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64() * 1000.0)
}

pub struct ProjectBoardCache {
    pub(super) inner: Rc<Inner>,
}

pub struct ForProject {
    pub registry: Rc<BoardRegistry>,
    pub warm_up: Option<Fut<()>>,
}

impl ProjectBoardCache {
    pub fn new(options: ProjectBoardCacheOptions) -> Result<Self, String> {
        Ok(Self {
            inner: Rc::new(Inner::from_options(options)?),
        })
    }

    pub fn code_registry(&self) -> &Rc<BoardRegistry> {
        &self.inner.code_registry
    }

    pub fn code_skills(&self) -> &[String] {
        &self.inner.cfg.code_skills
    }

    pub fn seeds(&self) -> Vec<StoredBoard> {
        self.inner.seeds_now()
    }

    pub fn seed_for(&self, key: &str, row: Option<&StoredBoard>) -> Option<StoredBoard> {
        let app = self
            .inner
            .state
            .borrow()
            .app_boards
            .iter()
            .find(|board| board.key == key)
            .cloned();
        if app.is_some() {
            return app;
        }
        let seed = self
            .inner
            .seeds
            .iter()
            .find(|(seed_key, _)| seed_key == key)?
            .1
            .clone();
        let created_by_new_project =
            row.is_some_and(|row| row.created_by == NEW_PROJECT_SEED_ACTOR);
        if !self.inner.is_factory_work(key) || created_by_new_project {
            return Some(seed);
        }
        Some(work_seed_with_triage())
    }

    pub fn remember_board_for_all_projects(&self, board: StoredBoard) {
        let mut state = self.inner.state.borrow_mut();
        match state
            .app_boards
            .iter_mut()
            .find(|known| known.key == board.key)
        {
            Some(known) => *known = board,
            None => state.app_boards.push(board),
        }
    }

    pub async fn seed_new_project(&self, scope: &Scope) -> LoadResult {
        let inner = Rc::clone(&self.inner);
        let scope = scope.clone();
        let call = self
            .inner
            .sched
            .spawn(async move { inner.seed_new_project(&scope).await });
        call.wait().await
    }

    pub async fn load(&self, scope: &Scope) -> PortResult<Rc<BoardRegistry>> {
        let inner = Rc::clone(&self.inner);
        let scope = scope.clone();
        let call = self
            .inner
            .sched
            .spawn(async move { inner.load(&scope).await });
        call.wait().await
    }

    pub async fn describe(&self, scope: &Scope) -> LoadResult {
        let inner = Rc::clone(&self.inner);
        let scope = scope.clone();
        let call = self
            .inner
            .sched
            .spawn(async move { inner.describe(&scope).await });
        call.wait().await
    }

    pub fn for_project(&self, scope: &Scope) -> ForProject {
        let code = Rc::clone(&self.inner.code_registry);
        if scope.org_id.is_empty() || scope.factory_project_id.is_empty() {
            return ForProject {
                registry: code,
                warm_up: None,
            };
        }
        let entry = self.inner.state.borrow().entries.get(&scope.key()).cloned();
        if let Some(entry) = entry {
            // Serve the cached registry, but start a refresh when it is older
            // than recheck_ms so a stale registry cannot persist indefinitely.
            let fresh = (self.inner.cfg.now)() - entry.checked_at.get() < self.inner.cfg.recheck_ms;
            let warm_up = (!fresh).then(|| self.spawn_warm_up(scope));
            return ForProject {
                registry: Rc::clone(&entry.boards.registry),
                warm_up,
            };
        }
        let warm_up = match self.inner.lookup(scope) {
            Lookup::Running(_) => Some(self.spawn_warm_up(scope)),
            Lookup::Fresh(_) => None,
        };
        self.inner.warn_once(
            format!("cold:{}", scope.key()),
            &format!(
                "Boards for project {} were read before they were loaded; using the code boards.",
                scope.factory_project_id
            ),
            true,
        );
        ForProject {
            registry: code,
            warm_up,
        }
    }

    fn spawn_warm_up(&self, scope: &Scope) -> Fut<()> {
        let inner = Rc::clone(&self.inner);
        let scope = scope.clone();
        let loading = self.inner.sched.spawn(async move {
            if let Err(error) = inner.load(&scope).await {
                inner.warn_once(
                    format!("warm-up:{}", scope.key()),
                    &format!("Board warm-up load failed: {error}"),
                    false,
                );
            }
        });
        Box::pin(async move { loading.wait().await })
    }

    pub async fn project_skill_names(&self, scope: &Scope) -> PortResult<Vec<String>> {
        self.inner.project_skill_names(scope).await
    }

    pub fn invalidate(&self, scope: &Scope) {
        let key = scope.key();
        let mut state = self.inner.state.borrow_mut();
        let next = state.generations.get(&key).copied().unwrap_or(0) + 1;
        state.generations.insert(key.clone(), next);
        state.loading.remove(&key);
        state.entries.remove(&key);
    }

    pub async fn preload(&self) -> PortResult<()> {
        let inner = Rc::clone(&self.inner);
        let call = self.inner.sched.spawn(async move { inner.preload().await });
        call.wait().await
    }
}

async fn preload_worker(inner: Rc<Inner>, projects: Rc<Vec<ProjectRef>>, next: Rc<Cell<usize>>) {
    while let Some(project) = projects.get(next.get()) {
        next.set(next.get() + 1);
        let scope = Scope::new(project.org_id.clone(), project.id.clone());
        let loaded = inner.load(&scope).await;
        YieldNow::default().await;
        if let Err(error) = loaded {
            (inner.cfg.warn)(&format!(
                "Boards for project {} did not load at startup; they load on first use: {error}",
                project.id
            ));
        }
        YieldNow::default().await;
    }
}
