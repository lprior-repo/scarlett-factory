//! Values the cache and its ports exchange.

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use crate::board::Board;
use crate::registry::BoardRegistry;
use crate::stored_board::StoredBoard;

/// A boxed future: the shape every port answers with.
pub type Fut<T> = Pin<Box<dyn Future<Output = T>>>;

/// A port's outcome: its error is the message the original's thrown `Error` carries.
pub type PortResult<T> = Result<T, String>;

/// An opaque storage transaction (`ops` in the original). Only the storage that hands it out can
/// look inside; the cache passes it back to the ports that continue in the same transaction.
pub type Ops = Rc<dyn Any>;

/// A project: the org it belongs to and its Factory project id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Scope {
    pub org_id: String,
    pub factory_project_id: String,
}

impl Scope {
    pub fn new(org_id: impl Into<String>, factory_project_id: impl Into<String>) -> Self {
        Self {
            org_id: org_id.into(),
            factory_project_id: factory_project_id.into(),
        }
    }

    /// `scopeKey`: the org and project joined with a NUL.
    pub(crate) fn key(&self) -> String {
        format!("{}\0{}", self.org_id, self.factory_project_id)
    }
}

/// A project as `projects.listAll()` returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRef {
    pub org_id: String,
    pub id: String,
}

/// A project's rows read together with the board version they were read at.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub version: String,
    pub boards: Vec<StoredBoard>,
}

/// Where a board served to a project comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailsSource {
    Builtin,
    App,
    Stored,
}

impl DetailsSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::App => "app",
            Self::Stored => "stored",
        }
    }
}

/// A board's source, whether it can be edited, and its problems.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardDetails {
    pub source: DetailsSource,
    pub editable: bool,
    pub problems: Vec<String>,
}

/// A project's boards with their details (in the order a JS `Map` keeps them) and the problems
/// found compiling its rows.
#[derive(Debug, Clone)]
pub struct BoardDescription {
    pub registry: Rc<BoardRegistry>,
    pub details: Vec<(String, BoardDetails)>,
    pub problems: Vec<String>,
}

/// A code board as the app registers it. `builtin` is whether it is Factory's own Work board
/// (`defaultBoards.includes(board)`), which no app board stands in for.
#[derive(Debug, Clone)]
pub struct CodeBoard {
    pub board: Rc<Board>,
    pub builtin: bool,
}

/// The phases cards sit in on each of a project's boards, in the order they were read.
pub type OccupiedPhases = Vec<(String, Vec<String>)>;

/// Run before one board's seed row is stored, inside the seeding transaction.
pub type BeforeSeed = Rc<dyn Fn(Ops, String) -> Fut<PortResult<()>>>;

/// Run before the adopted seed row is rewritten, inside the transaction.
pub type BeforeAdopt = Rc<dyn Fn(Ops) -> Fut<PortResult<()>>>;

/// `seedBoards` options: which boards go only into a project with no boards, the app's boards
/// that come first into such a project, and the hook to run per board.
#[derive(Clone)]
pub struct SeedOptions {
    pub actor: Option<String>,
    pub only_into_empty: Vec<String>,
    pub into_empty: Vec<StoredBoard>,
    pub before: Option<BeforeSeed>,
}

/// `adoptSeed` options: which stored row the seed replaces, and the hook to run first.
#[derive(Clone)]
pub struct AdoptOptions {
    pub when: Rc<dyn Fn(&StoredBoard) -> bool>,
    pub before: BeforeAdopt,
}

/// A board migration the storage applies once per project. `no_op` swaps its `migrate` step for
/// one that changes nothing (the boards it would fill were stored today, or are the app's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardMigration {
    pub key: &'static str,
    pub board_key: Option<&'static str>,
    pub no_op: bool,
}

/// What a migration filled in a board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationChange {
    pub board_key: String,
    pub filled: Vec<String>,
}

/// The phase keys of a code board; `None` when the app has no board of that key.
pub type CodePhases = Rc<dyn Fn(&str) -> Option<Vec<String>>>;

/// A project's retired automation settings; the inner `None` is a project without them.
pub type RetiredSettings = Option<Rc<dyn Any>>;

/// What migrations read through their transaction (the original's `BoardMigrationContext`).
#[derive(Clone)]
pub struct MigrationContext {
    pub retired_settings: Option<Rc<dyn Any>>,
    pub occupied_phases: Option<OccupiedPhases>,
    pub code_phases: CodePhases,
    pub warn: Rc<dyn Fn(&str)>,
}

/// Builds the migration context inside the migration transaction.
pub type ContextFn = Rc<dyn Fn(Ops) -> Fut<PortResult<MigrationContext>>>;

/// Whether the project still has cards on the retired Review board.
pub type ReviewBoardInUse = Rc<dyn Fn(Scope) -> Fut<PortResult<bool>>>;

/// Releases the project's cards on the Review board, inside a seeding transaction.
pub type ReleaseReviewCards = Rc<dyn Fn(Ops, Scope) -> Fut<PortResult<()>>>;

/// The phases cards sit in on each board; `None` while cards are still being copied.
pub type OccupiedPhasesFn = Rc<dyn Fn(Scope, Ops) -> Fut<PortResult<Option<OccupiedPhases>>>>;

/// A millisecond clock.
pub type Clock = Rc<dyn Fn() -> f64>;

/// A warning sink.
pub type Warn = Rc<dyn Fn(&str)>;

/// The process console the cache writes to.
pub trait Console {
    fn info(&self, message: &str);
    fn debug(&self, message: &str);
    fn warn(&self, message: &str);
}

/// A console on the standard error stream.
pub struct StderrConsole;

impl Console for StderrConsole {
    fn info(&self, message: &str) {
        eprintln!("{message}");
    }

    fn debug(&self, message: &str) {
        eprintln!("{message}");
    }

    fn warn(&self, message: &str) {
        eprintln!("{message}");
    }
}
