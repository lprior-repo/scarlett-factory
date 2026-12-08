//! Storing the boards Factory hasn't stored in a project, and the board migrations that follow.

use std::rc::Rc;

use super::cache::Inner;
use super::flight::YieldNow;
use super::types::{
    AdoptOptions, BeforeAdopt, BeforeSeed, BoardMigration, CodePhases, ContextFn, MigrationContext,
    Ops, PortResult, ProjectRef, Scope, SeedOptions,
};
use crate::project_boards::is_untouched_review_seed;
use crate::review_board::REVIEW_BOARD_KEY;

/// `BOARD_MIGRATIONS` of `dist/boards/work-migrations.js`: the key each is recorded under and the
/// board it fills in (`None` for those that read the project's retired settings). The storage
/// applies them; the port is only what the cache hands it.
const BOARD_MIGRATIONS: [(&str, Option<&str>); 4] = [
    ("work-phase-runners-v1", Some("work")),
    ("self-review-switch-v1", None),
    ("auto-run-switch-v1", None),
    ("work-phase-outcomes-v1", Some("work")),
];

impl Inner {
    /// Stores the boards Factory hasn't stored in the project yet, once per process. A failure is
    /// logged and retried on the next load; the boards it didn't store aren't served meanwhile.
    pub(super) async fn seed(self: &Rc<Self>, scope: &Scope, key: &str) {
        if self.state.borrow().seeded.contains(key) {
            return;
        }
        match self.store_boards(scope).await {
            Ok(()) => {
                self.state.borrow_mut().seeded.insert(key.to_owned());
            }
            Err(error) => self.warn_once(
                format!("seed:{key}"),
                &format!(
                    "Boards for project {} could not be stored; Factory stores them on the next load: {error}",
                    scope.factory_project_id
                ),
                false,
            ),
        }
    }

    async fn store_boards(self: &Rc<Self>, scope: &Scope) -> PortResult<()> {
        let storage = Rc::clone(&self.cfg.storage);
        let seeded = storage.seeded_board_keys(scope.clone()).await?;
        let into_empty = self.state.borrow().app_boards.clone();
        if !self.seeds.is_empty() || !into_empty.is_empty() {
            let options = SeedOptions {
                actor: None,
                only_into_empty: self.only_into_empty(),
                into_empty,
                before: Some(self.release_before_seed(scope)),
            };
            storage
                .seed_boards(scope.clone(), self.seeds_now(), options)
                .await?;
        }
        let review = self
            .seeds
            .iter()
            .find(|(key, _)| key == REVIEW_BOARD_KEY)
            .map(|(_, seed)| seed.clone());
        if let Some(review) = review {
            let options = AdoptOptions {
                when: Rc::new(is_untouched_review_seed),
                before: self.release_before_adopt(scope),
            };
            storage.adopt_seed(scope.clone(), review, options).await?;
        }
        let migrated = self.migrate(scope, seeded).await;
        // `await this.#migrate(...)`: the original resumes a turn after the migrations settle.
        YieldNow::default().await;
        migrated
    }

    fn release_before_seed(&self, scope: &Scope) -> BeforeSeed {
        let release = self.cfg.release_review_cards.clone();
        let scope = scope.clone();
        Rc::new(move |ops: Ops, board: String| {
            let release = release.clone();
            let scope = scope.clone();
            Box::pin(async move {
                match release {
                    Some(release) if board == REVIEW_BOARD_KEY => release(ops, scope).await,
                    _ => Ok(()),
                }
            })
        })
    }

    fn release_before_adopt(&self, scope: &Scope) -> BeforeAdopt {
        let release = self.cfg.release_review_cards.clone();
        let scope = scope.clone();
        Rc::new(move |ops: Ops| {
            let release = release.clone();
            let scope = scope.clone();
            Box::pin(async move {
                match release {
                    Some(release) => release(ops, scope).await,
                    None => Ok(()),
                }
            })
        })
    }

    /// The board migrations of the boards Factory stores here that the project hasn't had yet.
    async fn migrate(
        self: &Rc<Self>,
        scope: &Scope,
        seeded_before: Option<Vec<String>>,
    ) -> PortResult<()> {
        let migrations = self.migrations_for(seeded_before.as_deref());
        let me = Rc::clone(self);
        let owner = scope.clone();
        let context: ContextFn = Rc::new(move |ops| {
            let me = Rc::clone(&me);
            let owner = owner.clone();
            Box::pin(async move { me.migration_context(&owner, ops).await })
        });
        let changed = self
            .cfg
            .storage
            .apply_board_migrations(scope.clone(), migrations, context)
            .await?;
        if changed.is_empty() {
            return Ok(());
        }
        let filled: Vec<String> = changed
            .iter()
            .map(|change| format!("{}: {}", change.board_key, change.filled.join(", ")))
            .collect();
        self.cfg.console.info(&format!(
            "[factory] Migrated the boards of project {} ({}).",
            scope.factory_project_id,
            filled.join("; ")
        ));
        Ok(())
    }

    fn migrations_for(&self, seeded_before: Option<&[String]>) -> Vec<BoardMigration> {
        let state = self.state.borrow();
        BOARD_MIGRATIONS
            .iter()
            .filter(|(_, board_key)| {
                board_key.is_none_or(|key| {
                    self.code_boards
                        .iter()
                        .any(|code| code.board.id() == key && code.builtin)
                })
            })
            .map(|&(key, board_key)| {
                let no_op = board_key.is_some_and(|board| {
                    state.app_boards.iter().any(|known| known.key == board)
                        || seeded_before.is_some_and(|seeded| !seeded.iter().any(|k| k == board))
                });
                BoardMigration {
                    key,
                    board_key,
                    no_op,
                }
            })
            .collect()
    }

    /// Read through the migration transaction's `ops`, so card moves can't slip in unseen.
    async fn migration_context(
        self: &Rc<Self>,
        scope: &Scope,
        ops: Ops,
    ) -> PortResult<MigrationContext> {
        let project = ProjectRef {
            org_id: scope.org_id.clone(),
            id: scope.factory_project_id.clone(),
        };
        let pending =
            self.cfg.projects.as_ref().and_then(|projects| {
                projects.retired_automation_settings(project, Rc::clone(&ops))
            });
        let retired_settings = match pending {
            Some(read) => read.await?,
            None => None,
        };
        let occupied_phases = match (&retired_settings, &self.cfg.occupied_phases) {
            (Some(_), Some(occupied)) => occupied(scope.clone(), ops).await?,
            _ => None,
        };
        Ok(MigrationContext {
            retired_settings,
            occupied_phases,
            code_phases: self.code_phases_fn(),
            warn: self.migration_warn(scope),
        })
    }

    fn code_phases_fn(self: &Rc<Self>) -> CodePhases {
        let me = Rc::clone(self);
        Rc::new(move |board_key| {
            let code = me.code_registry.get(board_key)?;
            Some(
                code.phases()
                    .iter()
                    .map(|phase| phase.key.clone())
                    .collect(),
            )
        })
    }

    fn migration_warn(self: &Rc<Self>, scope: &Scope) -> Rc<dyn Fn(&str)> {
        let me = Rc::clone(self);
        let scope = scope.clone();
        Rc::new(move |message| {
            me.warn_once(
                format!("migration:{}:{message}", scope.key()),
                &format!("{message} (project {})", scope.factory_project_id),
                false,
            );
        })
    }
}
