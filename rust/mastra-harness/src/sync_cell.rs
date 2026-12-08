//! A `Sync` stand-in for `RefCell` and `Cell`. The turn's recorder and adapter are shared across
//! the turn's await points, so their interior state must be `Sync`.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Interior mutability behind a mutex, with the `RefCell` and `Cell` method names. A poisoned
/// lock is recovered: the guarded values are plain data written whole.
#[derive(Debug, Default)]
pub struct SyncCell<T>(Mutex<T>);

impl<T> SyncCell<T> {
    pub fn new(value: T) -> Self {
        Self(Mutex::new(value))
    }

    pub fn borrow(&self) -> MutexGuard<'_, T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn borrow_mut(&self) -> MutexGuard<'_, T> {
        self.borrow()
    }

    pub fn get(&self) -> T
    where
        T: Copy,
    {
        *self.borrow()
    }

    pub fn set(&self, value: T) {
        *self.borrow_mut() = value;
    }

    pub fn take(&self) -> T
    where
        T: Default,
    {
        std::mem::take(&mut *self.borrow_mut())
    }

    pub fn into_inner(self) -> T {
        self.0.into_inner().unwrap_or_else(PoisonError::into_inner)
    }
}
