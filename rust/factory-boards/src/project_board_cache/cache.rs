//! The cache itself: construction, the per-project entries and in-flight loads, and the public
//! reads and writes. Seeding lives in `seeding`, compiling a project's rows in `compile`.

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
use crate::board::Board;
use crate::board_definition::board_definition_of;
use crate::project_boards::NEW_PROJECT_SEED_ACTOR;
use crate::registry::BoardRegistry;
use crate::review_board::review_board;
use crate::skill_problems::find_board_skill_problems;
use crate::stored_board::StoredBoard;
use crate::work_seed::work_seed_with_triage;

const DEFAULT_RECHECK_MS: f64 = 1000.0;
const PRELOAD_CONCURRENCY: usize = 8;
const SNAPSHOT_ATTEMPTS: usize = 3;
/// Recorded when the project's skills couldn't be read; never a stored revision, so the next
/// load rereads them.
pub(super) const UNREAD_SKILLS_REVISION: i64 = -1;

/// What a cache is built from. Only the code boards and the storage are required.
pub struct ProjectBoardCacheOptions {
    pub code_boards: Vec<CodeBoard>,
    pub storage: Rc<dyn BoardStorage>,
    pub projects: Option<Rc<dyn Projects>>,
    pub code_skills: Vec<String>,
    /// The resolved local `factory-skills` directory, if the app has one.
    pub local_skills_root: Option<PathBuf>,
    pub project_skills: Option<Rc<dyn ProjectSkills>>,
    /// Milliseconds between version rechecks; one second when `None`.
    pub recheck_ms: Option<f64>,
    /// The clock; the system clock when `None`.
    pub now: Option<Clock>,
    /// Where warnings go; the console's `warn` with a `[factory] ` prefix when `None`.
    pub warn: Option<Warn>,
    /// The console; standard error when `None`.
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

/// A project's compiled boards and what they were compiled from.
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
    /// Boards the app upserted for every project, which a project with no boards gets before
    /// Factory's.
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

/// A load that is current, or one to wait for.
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

    /// The loaded boards when they were checked within the recheck interval, else the load to
    /// join: the one already running, or a new one.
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

    /// `load` of the original awaits `describe`, which is a turn of its own, whether it settles
    /// or fails.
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
        // `return this.describe(scope)`: the promise it returns is adopted, which is a turn of
        // its own, as `load`'s await of `describe` is.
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
            // `.finally(...)`: its callback runs a turn after the load settles, and the promise it
            // returns settles two turns after that.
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
        if let Some(entry) = current
            && entry.version == version
            && entry.review_in_use == review_in_use
            && entry.skills_revision == skills_revision
            && skills_revision != UNREAD_SKILLS_REVISION
        {
            if self.generation(key) == generation {
                entry.checked_at.set((self.cfg.now)());
            }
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

    /// Boards and phases are read in two statements; reread when a write landed between them.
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

    /// An `async` function of the original: its caller resumes a turn after it settles.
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

    /// The names for a load, or `None` when they can't be read: the load still serves the boards,
    /// flags their created skills as missing, and doesn't cache what it compiled without them.
    async fn read_project_skill_names(&self, scope: &Scope) -> Option<HashSet<String>> {
        // Two `async` layers of the original (`projectSkillNames` returning the port's promise, and
        // this function's own `await` of it): the failure is caught, and the caller resumes, a turn
        // after each.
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

    /// Whether `key` is Factory's own Work board, rather than none or an app board under its key.
    pub(super) fn is_factory_work(&self, key: &str) -> bool {
        key == "work"
            && self
                .code_boards
                .iter()
                .any(|code| code.board.id() == key && code.builtin)
    }

    /// Work is stored only into a project with no boards: one that has any keeps what it has.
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

/// The details of each code board: Factory's own is `builtin`, the app's is `app`.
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

/// The per-project board cache.
///
/// A project's boards are its rows: the Work and app boards Factory stored in it, in code order,
/// then the others. A Work or app board's row runs with the code behaviour of its board and
/// phase keys that still fit it. A project that still uses the retired Review board is served it
/// from code, never stored, until its last open card there finishes. The first load of each
/// project in a process stores the boards Factory hasn't stored in it yet, each once; a release
/// never rewrites them. Loads recheck the project's board version at most every `recheck_ms`
/// and recompile when it changed, so stored edits on other replicas arrive within that delay.
pub struct ProjectBoardCache {
    pub(super) inner: Rc<Inner>,
}

/// What a synchronous read of a project's boards returns.
pub struct ForProject {
    pub registry: Rc<BoardRegistry>,
    /// The load a cold read started. It runs when polled, and a caller that wants the project
    /// warm for its next read keeps polling it; dropping it leaves the load to the next
    /// `describe`, which joins it.
    pub warm_up: Option<Fut<()>>,
}

impl ProjectBoardCache {
    pub fn new(options: ProjectBoardCacheOptions) -> Result<Self, String> {
        Ok(Self {
            inner: Rc::new(Inner::from_options(options)?),
        })
    }

    /// The registry of the app's code boards.
    pub fn code_registry(&self) -> &Rc<BoardRegistry> {
        &self.inner.code_registry
    }

    /// The code skills stored runners may name.
    pub fn code_skills(&self) -> &[String] {
        &self.inner.cfg.code_skills
    }

    /// The boards Factory stores once in a project it didn't create: Work as it was with Triage,
    /// so a project from an older release keeps the phases its cards know, then the app boards.
    pub fn seeds(&self) -> Vec<StoredBoard> {
        self.inner.seeds_now()
    }

    /// The definition reset restores for `key`; `None` when there is none. A board the app
    /// upserted for every project comes first. Factory's Work is today's Work for a project
    /// Factory created with it (`row` created by [`NEW_PROJECT_SEED_ACTOR`]), and Work with
    /// Triage for every other project.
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

    /// Remembers a board the app upserted for every project, so a project that has no boards yet
    /// gets it on its first load before Factory's own boards. Kept for this process.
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

    /// Stores Factory's boards in a project that was just created, with today's Work (no
    /// Triage). Only the project-creation route calls this; every other load stores
    /// [`ProjectBoardCache::seeds`].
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

    /// The project's boards with their source, whether they can be edited, and problems,
    /// brought up to date.
    pub async fn describe(&self, scope: &Scope) -> LoadResult {
        let inner = Rc::clone(&self.inner);
        let scope = scope.clone();
        let call = self
            .inner
            .sched
            .spawn(async move { inner.describe(&scope).await });
        call.wait().await
    }

    /// The project's loaded boards. Before the project's first load (boot preload not finished,
    /// or a project created on another replica) this is the code boards alone, without the
    /// project's stored boards.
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
            return ForProject {
                registry: Rc::clone(&entry.boards.registry),
                warm_up: None,
            };
        }
        let warm_up = match self.inner.lookup(scope) {
            Lookup::Running(_) => {
                let inner = Rc::clone(&self.inner);
                let scope = scope.clone();
                let loading = self.inner.sched.spawn(async move {
                    let _ = inner.load(&scope).await;
                });
                let wait: Fut<()> = Box::pin(async move { loading.wait().await });
                Some(wait)
            }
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

    /// The skills the project created, which its runners may name besides the app's. Fails when
    /// they can't be read, so a board write fails with the storage error instead of refusing a
    /// skill the project has.
    pub async fn project_skill_names(&self, scope: &Scope) -> PortResult<Vec<String>> {
        self.inner.project_skill_names(scope).await
    }

    /// Makes the next load reread the project. The loaded boards keep serving sync reads until
    /// then.
    pub fn invalidate(&self, scope: &Scope) {
        let key = scope.key();
        let mut state = self.inner.state.borrow_mut();
        let next = state.generations.get(&key).copied().unwrap_or(0) + 1;
        state.generations.insert(key.clone(), next);
        state.loading.remove(&key);
        if let Some(entry) = state.entries.get(&key) {
            entry.checked_at.set(f64::NEG_INFINITY);
        }
    }

    /// Loads every project, a few at a time, so sync reads find them warm and each has its boards
    /// stored.
    pub async fn preload(&self) -> PortResult<()> {
        let inner = Rc::clone(&self.inner);
        let call = self.inner.sched.spawn(async move { inner.preload().await });
        call.wait().await
    }
}

/// One of the original's preload workers: takes the next project until none is left.
async fn preload_worker(inner: Rc<Inner>, projects: Rc<Vec<ProjectRef>>, next: Rc<Cell<usize>>) {
    while let Some(project) = projects.get(next.get()) {
        next.set(next.get() + 1);
        let scope = Scope::new(project.org_id.clone(), project.id.clone());
        let loaded = inner.load(&scope).await;
        // `.catch(...)` reacts a turn after `load` settles, and the `await` of what it returns
        // resumes the worker a turn after that.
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
