//! The per-project board cache (`dist/boards/project-boards.js`, `ProjectBoardCache`).
//!
//! A project's boards are its rows: the Work and app boards Factory stored in it,
//! in code order, then the others. A Work or app board's row runs with the code
//! behaviour of its board and phase keys that still fit it. The cache rechecks
//! the project's board version at most every `recheck_ms` and recompiles when it
//! changed, so stored edits on other replicas arrive within that delay.
//!
//! This ports the pure decisions and caching logic. The I/O operations (storage,
//! projects, skills) are injected through traits.
//!
//! Consistent snapshot retries are ported (readVersion + snapshot loop up to
//! SNAPSHOT_ATTEMPTS times). In-flight load deduplication and preload concurrency
//! are not ported (require actual async); the synchronous Rust model handles them
//! differently.

use std::collections::{HashMap, HashSet};

use crate::project_boards::{BoardRegistry, NEW_PROJECT_SEED_ACTOR};
use crate::{Board, compile_stored_board, merge_code_behaviour};

/// A project's board version for cache invalidation.
pub type BoardVersion = String;

/// A project scope.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Scope {
    pub org_id: String,
    pub project_id: String,
}

impl Scope {
    fn key(&self) -> String {
        format!("{}\0{}", self.org_id, self.project_id)
    }
}

/// A board seed definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardSeed {
    pub key: String,
    pub name: String,
}

/// Board details: source, editability, and problems.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardDetails {
    pub source: String,
    pub editable: bool,
    pub problems: Vec<String>,
}

/// A description of a project's boards.
#[derive(Debug, Clone)]
pub struct BoardDescription {
    pub boards: Vec<Board>,
    pub details: HashMap<String, BoardDetails>,
    pub problems: Vec<String>,
}

/// A stored board row as returned by the storage layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBoardRow {
    pub key: String,
    pub name: String,
    pub revision: i32,
    pub created_by: String,
    pub updated_by: String,
    pub phases: Vec<StoredPhaseRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPhaseRow {
    pub key: String,
    pub position: i32,
    pub name: String,
    pub kind: String,
}

/// The storage operations the cache needs.
pub trait BoardStorage {
    fn seed_boards(&self, scope: &Scope, seeds: &[BoardSeed], actor: &str) -> Result<(), String>;
    fn read_version(&self, scope: &Scope) -> Result<BoardVersion, String>;
    fn snapshot(&self, scope: &Scope) -> Result<(BoardVersion, Vec<StoredBoardRow>), String>;
    fn seeded_board_keys(&self, scope: &Scope) -> Result<Vec<String>, String>;
    fn adopt_seed(
        &self,
        scope: &Scope,
        seed_key: &str,
        when: fn(&StoredBoardRow) -> bool,
    ) -> Result<(), String>;
    fn apply_board_migrations(
        &self,
        scope: &Scope,
        migrations: &[BoardMigration],
    ) -> Result<Vec<String>, String>;
}

/// Project skills that can be referenced by boards.
pub trait ProjectSkills {
    fn names(&self, scope: &Scope) -> Result<HashSet<String>, String>;
    fn revision(&self, scope: &Scope) -> Result<i32, String>;
}

/// Projects that can be listed for preloading.
pub trait Projects {
    fn list_all(&self) -> Result<Vec<Scope>, String>;
}

/// Board migration to apply.
#[derive(Debug, Clone)]
pub struct BoardMigration {
    /// Which board this migration applies to, or `None` for all boards.
    pub board_key: Option<String>,
}

/// Map of board keys to phases that have work items.
pub type OccupiedPhases = HashMap<String, HashSet<String>>;

/// Callback to release cards on the review board before migrating.
pub type ReleaseReviewCards = Box<dyn Fn(&Scope)>;

/// Callback to check if the project is currently using the review board.
pub type ReviewBoardInUse = Box<dyn Fn(&Scope) -> bool>;

/// Callback to get the phases with work items in each board.
pub type OccupiedPhasesFn = Box<dyn Fn(&Scope) -> Option<OccupiedPhases>>;

/// Storage operations for board migrations.
pub trait BoardMigrationStorage {
    fn apply_board_migrations(
        &self,
        scope: &Scope,
        migrations: &[BoardMigration],
    ) -> Result<Vec<String>, String>;
}

const DEFAULT_RECHECK_MS: u64 = 1000;
const UNREAD_SKILLS_REVISION: i32 = -1;
const SNAPSHOT_ATTEMPTS: usize = 3;

/// The board migrations each project gets once, in order.
fn board_migrations() -> Vec<BoardMigration> {
    vec![
        BoardMigration {
            board_key: Some("work".to_string()),
        },
        BoardMigration {
            board_key: Some("work".to_string()),
        },
        BoardMigration {
            board_key: Some("work".to_string()),
        },
        BoardMigration {
            board_key: Some("work".to_string()),
        },
    ]
}

#[derive(Clone)]
struct CacheEntry {
    boards: BoardDescription,
    version: BoardVersion,
    review_in_use: bool,
    skills_revision: i32,
    checked_at: u64,
}

/// The per-project board cache.
#[allow(dead_code)]
pub struct ProjectBoardCache {
    code_registry: Box<dyn BoardRegistry>,
    code_skills: Vec<String>,
    storage: Box<dyn BoardStorage>,
    project_skills: Option<Box<dyn ProjectSkills>>,
    projects: Option<Box<dyn Projects>>,
    seeds: Vec<BoardSeed>,
    app_boards: HashMap<String, BoardSeed>,
    recheck_ms: u64,
    now: Box<dyn Fn() -> u64>,
    warn: Box<dyn Fn(&str)>,
    review_board_in_use: ReviewBoardInUse,
    release_review_cards: Option<ReleaseReviewCards>,
    occupied_phases: Option<OccupiedPhasesFn>,

    // State
    entries: HashMap<String, CacheEntry>,
    generations: HashMap<String, u32>,
    warned: HashSet<String>,
    seeded: HashSet<String>,
}

impl ProjectBoardCache {
    pub fn new(options: ProjectBoardCacheOptions) -> Self {
        Self {
            code_registry: options.code_registry,
            code_skills: options.code_skills,
            storage: options.storage,
            project_skills: options.project_skills,
            projects: options.projects,
            seeds: options.seeds,
            app_boards: options.app_boards,
            recheck_ms: options.recheck_ms.unwrap_or(DEFAULT_RECHECK_MS),
            now: options.now,
            warn: options.warn,
            review_board_in_use: options.review_board_in_use,
            release_review_cards: options.release_review_cards,
            occupied_phases: options.occupied_phases,
            entries: HashMap::new(),
            generations: HashMap::new(),
            warned: HashSet::new(),
            seeded: HashSet::new(),
        }
    }

    /// The boards Factory stores once in a project it didn't create.
    pub fn seeds(&self) -> Vec<BoardSeed> {
        self.seeds.clone()
    }

    /// Store Factory's boards in a project that was just created.
    pub fn seed_new_project(&mut self, scope: &Scope) -> Result<BoardDescription, String> {
        if !self.seeds.is_empty() || !self.app_boards.is_empty() {
            self.storage
                .seed_boards(scope, &self.seeds(), NEW_PROJECT_SEED_ACTOR)?;
        }
        self.seed(scope);
        self.describe(scope)
    }

    /// Remember a board the app upserted for every project.
    pub fn remember_board_for_all_projects(&mut self, board: BoardSeed) {
        self.app_boards.insert(board.key.clone(), board);
    }

    /// Load the project's boards.
    pub fn load(&mut self, scope: &Scope) -> Result<Vec<Board>, String> {
        let desc = self.describe(scope)?;
        Ok(desc.boards)
    }

    /// The project's boards with their source, whether they can be editable, and problems.
    pub fn describe(&mut self, scope: &Scope) -> Result<BoardDescription, String> {
        let key = scope.key();
        let now = (self.now)();

        // Check cache hit
        if let Some(entry) = self.entries.get(&key)
            && now - entry.checked_at < self.recheck_ms
        {
            return Ok(entry.boards.clone());
        }

        // Refresh
        let result = self.refresh(scope, &key);
        let boards = result?;

        self.entries.insert(key.clone(), boards.clone());

        Ok(boards.boards)
    }

    /// Invalidate the project's cached boards.
    pub fn invalidate(&mut self, scope: &Scope) {
        let key = scope.key();
        let current_gen = self.generations.get(&key).copied().unwrap_or(0);
        self.generations.insert(key.clone(), current_gen + 1);
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.checked_at = 0;
        }
    }

    /// Mark a project as already seeded (for replay tests that simulate
    /// a project that was seeded in a prior process).
    pub fn mark_seeded(&mut self, scope: &Scope) {
        self.seeded.insert(scope.key());
    }

    /// Load boards for all projects. Runs sequentially (sync Rust has no
    /// concurrent task scheduling without async).
    pub fn preload(&mut self) -> Result<Vec<String>, String> {
        let projects = match &self.projects {
            Some(p) => p.list_all()?,
            None => return Ok(Vec::new()),
        };

        let mut loaded = Vec::new();
        for scope in projects {
            if self.load(&scope).is_ok() {
                loaded.push(scope.key());
            }
        }
        Ok(loaded)
    }

    fn seed(&mut self, scope: &Scope) {
        let key = scope.key();
        if self.seeded.contains(&key) {
            return;
        }

        let result = self.do_seed(scope);
        match result {
            Ok(()) => {
                self.seeded.insert(key);
            }
            Err(e) => {
                (self.warn)(&format!(
                    "Boards for project {} could not be stored: {}",
                    scope.project_id, e
                ));
            }
        }
    }

    fn do_seed(&self, scope: &Scope) -> Result<(), String> {
        let seeded = self.storage.seeded_board_keys(scope)?;
        if !self.seeds.is_empty() || !self.app_boards.is_empty() {
            // Call release_review_cards before seeding the review board, per JS
            let seeds = self
                .seeds
                .iter()
                .filter(|s| s.key != "review")
                .cloned()
                .collect::<Vec<_>>();
            let review_seeds = self
                .seeds
                .iter()
                .filter(|s| s.key == "review")
                .cloned()
                .collect::<Vec<_>>();

            if !seeds.is_empty() {
                self.storage
                    .seed_boards(scope, &seeds, NEW_PROJECT_SEED_ACTOR)?;
            }
            if !review_seeds.is_empty() {
                if let Some(release) = &self.release_review_cards {
                    release(scope);
                }
                self.storage
                    .seed_boards(scope, &review_seeds, NEW_PROJECT_SEED_ACTOR)?;
            }
        }
        self.migrate(scope, &seeded)
    }

    fn migrate(&self, scope: &Scope, _seeded_before: &[String]) -> Result<(), String> {
        let migrations = board_migrations();
        // Always call apply_board_migrations to match JS call journal,
        // even if no migrations apply (JS wraps them as no-ops but still passes them).
        let changed = self.storage.apply_board_migrations(scope, &migrations)?;
        if !changed.is_empty() {
            (self.warn)(&format!("Migrated boards of project {}", scope.project_id));
        }
        Ok(())
    }

    fn refresh(&mut self, scope: &Scope, key: &str) -> Result<CacheEntry, String> {
        self.seed(scope);

        let version = self.storage.read_version(scope)?;
        let review_in_use = (self.review_board_in_use)(scope);
        let mut skills_revision = if let Some(ps) = &self.project_skills {
            ps.revision(scope).unwrap_or(UNREAD_SKILLS_REVISION)
        } else {
            0
        };

        // Check if cached entry is still valid
        if let Some(current) = self.entries.get(key)
            && current.version == version
            && current.review_in_use == review_in_use
            && current.skills_revision == skills_revision
            && skills_revision != UNREAD_SKILLS_REVISION
        {
            let mut updated = current.clone();
            updated.checked_at = (self.now)();
            return Ok(updated);
        }

        // Read fresh snapshot with consistency retries
        let (version, boards) = self.consistent_snapshot(scope)?;
        let project_skills = if let Some(ps) = &self.project_skills {
            ps.names(scope).ok()
        } else {
            None
        };

        if project_skills.is_none() {
            skills_revision = UNREAD_SKILLS_REVISION;
        }

        let boards_desc = self.compile(
            scope,
            boards,
            review_in_use,
            project_skills.unwrap_or_default(),
        );

        Ok(CacheEntry {
            boards: boards_desc,
            version,
            review_in_use,
            skills_revision,
            checked_at: (self.now)(),
        })
    }

    /// Reads a consistent snapshot: snapshot + readVersion until they match,
    /// retrying up to SNAPSHOT_ATTEMPTS times.
    fn consistent_snapshot(
        &self,
        scope: &Scope,
    ) -> Result<(BoardVersion, Vec<StoredBoardRow>), String> {
        let mut snapshot = self.storage.snapshot(scope)?;
        for _ in 1..SNAPSHOT_ATTEMPTS {
            let version = self.storage.read_version(scope)?;
            if version == snapshot.0 {
                break;
            }
            snapshot = self.storage.snapshot(scope)?;
        }
        Ok(snapshot)
    }

    fn compile(
        &self,
        scope: &Scope,
        rows: Vec<StoredBoardRow>,
        review_in_use: bool,
        project_skills: HashSet<String>,
    ) -> BoardDescription {
        let by_key: HashMap<String, StoredBoardRow> =
            rows.iter().cloned().map(|b| (b.key.clone(), b)).collect();

        let mut boards = Vec::new();
        let mut details = HashMap::new();
        let mut problems = Vec::new();

        let _ = (scope, project_skills);

        // Compile code boards
        for (key, code_board) in self.code_registry.boards() {
            if let Some(row) = by_key.get(&key) {
                if &key == "review" && is_untouched_review_seed_from_row(row) {
                    continue;
                }

                let stored = to_stored_board(row);
                match merge_code_behaviour(&stored, &code_board) {
                    Ok(merged) => {
                        boards.push(merged.board);
                        details.insert(
                            key,
                            BoardDetails {
                                source: "stored".to_string(),
                                editable: true,
                                problems: merged.problems.clone(),
                            },
                        );
                    }
                    Err(e) => {
                        problems.push(format!("Board '{}': {}", row.key, e));
                    }
                }
            } else {
                // Code board not stored yet
                boards.push(code_board.clone());
                details.insert(
                    key,
                    BoardDetails {
                        source: "code".to_string(),
                        editable: true,
                        problems: Vec::new(),
                    },
                );
            }
        }

        // Check for owned review board
        let owns_review = by_key
            .get("review")
            .map(|r| !is_untouched_review_seed_from_row(r))
            .unwrap_or(false);

        if review_in_use
            && !owns_review
            && let Some(review_code) = self.code_registry.get_board("review")
        {
            boards.push(review_code);
            details.insert(
                "review".to_string(),
                BoardDetails {
                    source: "builtin".to_string(),
                    editable: false,
                    problems: Vec::new(),
                },
            );
        }

        // Compile stored-only boards
        for (key, row) in by_key {
            if self.code_registry.has(&key) {
                continue;
            }
            if &key == "review" && !owns_review {
                continue;
            }

            let stored = to_stored_board(&row);
            match compile_stored_board(&stored, None) {
                Ok(compiled) => {
                    boards.push(compiled);
                    details.insert(
                        key,
                        BoardDetails {
                            source: "stored".to_string(),
                            editable: true,
                            problems: Vec::new(),
                        },
                    );
                }
                Err(e) => {
                    problems.push(format!("Board '{}': {}", row.key, e));
                }
            }
        }

        BoardDescription {
            boards,
            details,
            problems,
        }
    }
}

fn is_untouched_review_seed_from_row(row: &StoredBoardRow) -> bool {
    if row.revision != 1 || row.created_by != "factory" {
        return false;
    }
    if row.updated_by != "factory" || row.name != "Review" {
        return false;
    }
    if row.phases.len() != 4 {
        return false;
    }

    let expected = [
        ("intake", "Intake", "resting"),
        ("review", "Reviewing", "working"),
        ("done", "Done", "terminal"),
        ("canceled", "Canceled", "terminal"),
    ];

    let mut sorted = row.phases.clone();
    sorted.sort_by_key(|p| p.position);

    for (phase, exp) in sorted.iter().zip(expected) {
        if phase.key != exp.0 || phase.name != exp.1 || phase.kind != exp.2 {
            return false;
        }
    }

    true
}

fn to_stored_board(row: &StoredBoardRow) -> crate::StoredBoard {
    crate::StoredBoard {
        key: row.key.clone(),
        name: row.name.clone(),
        revision: row.revision,
        created_by: row.created_by.clone(),
        updated_by: row.updated_by.clone(),
        description: None,
        phases: row
            .phases
            .iter()
            .map(|p| crate::StoredPhase {
                key: p.key.clone(),
                position: p.position,
                name: p.name.clone(),
                kind: p.kind.clone(),
                ..Default::default()
            })
            .collect(),
    }
}

pub struct ProjectBoardCacheOptions {
    pub code_registry: Box<dyn BoardRegistry>,
    pub code_skills: Vec<String>,
    pub storage: Box<dyn BoardStorage>,
    pub project_skills: Option<Box<dyn ProjectSkills>>,
    pub projects: Option<Box<dyn Projects>>,
    pub seeds: Vec<BoardSeed>,
    pub app_boards: HashMap<String, BoardSeed>,
    pub recheck_ms: Option<u64>,
    pub now: Box<dyn Fn() -> u64>,
    pub warn: Box<dyn Fn(&str)>,
    pub review_board_in_use: ReviewBoardInUse,
    pub release_review_cards: Option<ReleaseReviewCards>,
    pub occupied_phases: Option<OccupiedPhasesFn>,
}
