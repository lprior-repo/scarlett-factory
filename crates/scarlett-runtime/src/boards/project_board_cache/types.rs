use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use crate::boards::board::Board;
use crate::boards::registry::BoardRegistry;
use crate::boards::stored_board::StoredBoard;

pub type Fut<T> = Pin<Box<dyn Future<Output = T>>>;

pub type PortResult<T> = Result<T, String>;

pub type Ops = Rc<dyn Any>;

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

    pub(crate) fn key(&self) -> String {
        format!("{}\0{}", self.org_id, self.factory_project_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRef {
    pub org_id: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub version: String,
    pub boards: Vec<StoredBoard>,
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardDetails {
    pub source: DetailsSource,
    pub editable: bool,
    pub problems: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BoardDescription {
    pub registry: Rc<BoardRegistry>,
    pub details: Vec<(String, BoardDetails)>,
    pub problems: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CodeBoard {
    pub board: Rc<Board>,
    pub builtin: bool,
}

pub type OccupiedPhases = Vec<(String, Vec<String>)>;

pub type BeforeSeed = Rc<dyn Fn(Ops, String) -> Fut<PortResult<()>>>;

pub type BeforeAdopt = Rc<dyn Fn(Ops) -> Fut<PortResult<()>>>;

#[derive(Clone)]
pub struct SeedOptions {
    pub actor: Option<String>,
    pub only_into_empty: Vec<String>,
    pub into_empty: Vec<StoredBoard>,
    pub before: Option<BeforeSeed>,
}

#[derive(Clone)]
pub struct AdoptOptions {
    pub when: Rc<dyn Fn(&StoredBoard) -> bool>,
    pub before: BeforeAdopt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardMigration {
    pub key: &'static str,
    pub board_key: Option<&'static str>,
    pub no_op: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationChange {
    pub board_key: String,
    pub filled: Vec<String>,
}

pub type CodePhases = Rc<dyn Fn(&str) -> Option<Vec<String>>>;

pub type RetiredSettings = Option<Rc<dyn Any>>;

#[derive(Clone)]
pub struct MigrationContext {
    pub retired_settings: Option<Rc<dyn Any>>,
    pub occupied_phases: Option<OccupiedPhases>,
    pub code_phases: CodePhases,
    pub warn: Rc<dyn Fn(&str)>,
}

pub type ContextFn = Rc<dyn Fn(Ops) -> Fut<PortResult<MigrationContext>>>;

pub type ReviewBoardInUse = Rc<dyn Fn(Scope) -> Fut<PortResult<bool>>>;

pub type ReleaseReviewCards = Rc<dyn Fn(Ops, Scope) -> Fut<PortResult<()>>>;

pub type OccupiedPhasesFn = Rc<dyn Fn(Scope, Ops) -> Fut<PortResult<Option<OccupiedPhases>>>>;

pub type Clock = Rc<dyn Fn() -> f64>;

pub type Warn = Rc<dyn Fn(&str)>;

pub trait Console {
    fn info(&self, message: &str);
    fn debug(&self, message: &str);
    fn warn(&self, message: &str);
}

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
