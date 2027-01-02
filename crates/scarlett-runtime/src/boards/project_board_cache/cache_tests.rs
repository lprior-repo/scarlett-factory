use std::cell::{Cell, RefCell};
use std::future::Future;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use super::cache::{ProjectBoardCache, ProjectBoardCacheOptions};
use super::ports::BoardStorage;
use super::types::{
    AdoptOptions, BoardMigration, CodeBoard, ContextFn, Fut, MigrationChange, PortResult, Scope,
    SeedOptions, Snapshot,
};
use crate::boards::stored_board::StoredBoard;
use crate::boards::work_seed::work_seed_with_triage;

struct Storage {
    snapshot: Rc<RefCell<Snapshot>>,
    pause_next_version: Cell<bool>,
    version_gate: Rc<VersionGate>,
    snapshot_reads: Cell<usize>,
}

#[derive(Default)]
struct VersionGate {
    open: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

impl VersionGate {
    fn open(&self) {
        self.open.set(true);
        if let Some(waker) = self.waker.borrow_mut().take() {
            waker.wake();
        }
    }
}

impl BoardStorage for Storage {
    fn seeded_board_keys(&self, _: Scope) -> Fut<PortResult<Option<Vec<String>>>> {
        Box::pin(async { Ok(Some(Vec::new())) })
    }

    fn seed_boards(&self, _: Scope, _: Vec<StoredBoard>, _: SeedOptions) -> Fut<PortResult<()>> {
        Box::pin(async { Ok(()) })
    }

    fn adopt_seed(&self, _: Scope, _: StoredBoard, _: AdoptOptions) -> Fut<PortResult<()>> {
        Box::pin(async { Ok(()) })
    }

    fn read_version(&self, _: Scope) -> Fut<PortResult<String>> {
        if !self.pause_next_version.replace(false) {
            let version = self.snapshot.borrow().version.clone();
            return Box::pin(async move { Ok(version) });
        }
        let gate = Rc::clone(&self.version_gate);
        let snapshot = Rc::clone(&self.snapshot);
        Box::pin(async move {
            std::future::poll_fn(|cx| {
                if gate.open.get() {
                    Poll::Ready(())
                } else {
                    *gate.waker.borrow_mut() = Some(cx.waker().clone());
                    Poll::Pending
                }
            })
            .await;
            let version = snapshot.borrow().version.clone();
            Ok(version)
        })
    }

    fn snapshot(&self, _: Scope) -> Fut<PortResult<Snapshot>> {
        self.snapshot_reads.set(self.snapshot_reads.get() + 1);
        let snapshot = self.snapshot.borrow().clone();
        Box::pin(async move { Ok(snapshot) })
    }

    fn apply_board_migrations(
        &self,
        _: Scope,
        _: Vec<BoardMigration>,
        _: ContextFn,
    ) -> Fut<PortResult<Vec<MigrationChange>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

fn cache() -> (ProjectBoardCache, Scope, Rc<Storage>) {
    let work = work_seed_with_triage();
    let code_board = crate::boards::stored_board::compile_stored_board(&work, None).unwrap();
    let project = StoredBoard {
        key: "project".to_owned(),
        name: "Project".to_owned(),
        ..work
    };
    let storage = Rc::new(Storage {
        snapshot: Rc::new(RefCell::new(Snapshot {
            version: "v1".to_owned(),
            boards: vec![project],
        })),
        pause_next_version: Cell::new(false),
        version_gate: Rc::default(),
        snapshot_reads: Cell::new(0),
    });
    let mut options = ProjectBoardCacheOptions::new(
        vec![CodeBoard {
            board: Rc::new(code_board),
            builtin: true,
        }],
        storage.clone(),
    );
    options.recheck_ms = Some(0.0);
    (
        ProjectBoardCache::new(options).unwrap(),
        Scope::new("org", "project"),
        storage,
    )
}

#[test]
fn concurrent_consumers_share_a_board_fetch() {
    let (cache, scope, storage) = cache();
    storage.pause_next_version.set(true);
    let mut first = Box::pin(cache.describe(&scope));
    let mut second = Box::pin(cache.describe(&scope));
    let mut context = Context::from_waker(Waker::noop());
    for _ in 0..100 {
        assert!(first.as_mut().poll(&mut context).is_pending());
        if storage.version_gate.waker.borrow().is_some() {
            break;
        }
    }
    assert!(storage.version_gate.waker.borrow().is_some());
    assert!(second.as_mut().poll(&mut context).is_pending());
    storage.version_gate.open();
    let (first, second) = futures_executor::block_on(async { futures::join!(first, second) });
    let first = first.unwrap();
    let second = second.unwrap();
    assert!(first.registry.get("project").is_some());
    assert!(second.registry.get("project").is_some());
    assert!(first.registry.get("work").is_none());
    assert!(second.registry.get("work").is_none());
    assert_eq!(storage.snapshot_reads.get(), 1);
}

#[test]
fn canceled_consumer_does_not_cancel_shared_board_fetch() {
    let (cache, scope, storage) = cache();
    storage.pause_next_version.set(true);
    let mut first = Box::pin(cache.describe(&scope));
    let mut second = Box::pin(cache.describe(&scope));
    let mut context = Context::from_waker(Waker::noop());
    for _ in 0..100 {
        assert!(first.as_mut().poll(&mut context).is_pending());
        if storage.version_gate.waker.borrow().is_some() {
            break;
        }
    }
    assert!(storage.version_gate.waker.borrow().is_some());
    assert!(second.as_mut().poll(&mut context).is_pending());
    drop(first);
    storage.version_gate.open();
    let result = futures_executor::block_on(second).unwrap();
    assert!(result.registry.get("project").is_some());
    assert!(result.registry.get("work").is_none());
    assert_eq!(storage.snapshot_reads.get(), 1);
}

#[test]
fn invalidation_removes_the_loaded_registry_from_for_project() {
    let (cache, scope, _storage) = cache();
    let loaded = futures_executor::block_on(cache.describe(&scope)).unwrap();
    let loaded_registry = Rc::clone(&loaded.registry);
    let code_registry = Rc::clone(cache.code_registry());
    assert!(!Rc::ptr_eq(&loaded_registry, &code_registry));
    assert!(loaded_registry.get("project").is_some());
    assert!(loaded_registry.get("work").is_none());

    let warm = cache.for_project(&scope);
    assert!(Rc::ptr_eq(&warm.registry, &loaded_registry));
    // `recheck_ms` is 0 here, so the loaded registry is served while it is refreshed.
    assert!(warm.warm_up.is_some());

    cache.invalidate(&scope);
    let cold = cache.for_project(&scope);
    assert!(Rc::ptr_eq(&cold.registry, &code_registry));
    assert!(!Rc::ptr_eq(&cold.registry, &loaded_registry));
    assert!(cold.registry.get("work").is_some());
    assert!(cold.registry.get("project").is_none());
    assert!(cold.warm_up.is_some());
}

#[test]
fn invalidation_during_metadata_check_fetches_fresh_boards_without_caching_them() {
    let (cache, scope, storage) = cache();
    let loaded = futures_executor::block_on(cache.describe(&scope)).unwrap();
    assert!(loaded.registry.get("project").is_some());

    storage.pause_next_version.set(true);
    let mut describe = Box::pin(cache.describe(&scope));
    let waker = Waker::noop();
    let mut context = Context::from_waker(waker);
    assert!(describe.as_mut().poll(&mut context).is_pending());

    let replacement = StoredBoard {
        key: "replacement".to_owned(),
        name: "Replacement".to_owned(),
        ..work_seed_with_triage()
    };
    *storage.snapshot.borrow_mut() = Snapshot {
        version: "v1".to_owned(),
        boards: vec![replacement],
    };
    cache.invalidate(&scope);
    storage.version_gate.open();

    let refreshed = futures_executor::block_on(describe).unwrap();
    assert!(refreshed.registry.get("replacement").is_some());
    assert!(refreshed.registry.get("project").is_none());
    assert!(cache.inner.state.borrow().entries.is_empty());
}
