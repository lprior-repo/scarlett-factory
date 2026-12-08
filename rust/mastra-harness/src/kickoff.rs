//! Async kickoff: a turn starts as a Tokio task and the caller gets its run id once the turn
//! is registered with the lifecycle, as the dist's `sendMessage` returns a handle while the turn
//! streams events.

use std::sync::atomic::{AtomicUsize, Ordering};

use factory_turn::FactoryError;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::messages::UserTurn;
use crate::{Env, Provider, RunLifecycle, Runtime, Turn};

/// Turns that may be live at once in this process. A kickoff past the cap is refused, not queued.
pub const MAX_LIVE_TURNS: usize = 16;
static LIVE_TURNS: AtomicUsize = AtomicUsize::new(0);

/// One admitted turn. Its worker holds it until the turn ends, unwinding included.
struct Slot;

impl Slot {
    fn admit() -> Option<Slot> {
        LIVE_TURNS
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |live| {
                (live < MAX_LIVE_TURNS).then_some(live + 1)
            })
            .ok()
            .map(|_| Slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        LIVE_TURNS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A turn running in the background. Dropping it detaches the worker; the worker still holds
/// its slot until the turn ends, so detached turns count against the cap.
pub struct StartedTurn {
    run_id: String,
    handle: JoinHandle<Result<Turn, FactoryError>>,
}

impl StartedTurn {
    /// The run id, registered with the lifecycle before the turn starts.
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// Waits for the turn and returns what it emitted and stored.
    pub async fn finish(self) -> Result<Turn, FactoryError> {
        self.handle
            .await
            .unwrap_or_else(|_| Err(FactoryError::new("turn task panicked")))
    }
}

impl<P, E, L> Runtime<P, E, L>
where
    P: Provider + Send + 'static,
    E: Env + Send + 'static,
    L: RunLifecycle + Send + 'static,
{
    /// Starts a turn and returns once it is registered with the lifecycle. The run id is minted
    /// here; the turn itself runs as a Tokio task. Refused when `MAX_LIVE_TURNS` turns
    /// are already live.
    pub async fn start_turn(
        self,
        thread: String,
        resource: String,
        system: String,
        prompt: UserTurn,
    ) -> Result<StartedTurn, FactoryError> {
        let slot = Slot::admit().ok_or_else(|| FactoryError::new("too many live turns"))?;
        let run_id = self.env.new_id();
        let id = run_id.clone();
        let (registered_tx, registered_rx) = oneshot::channel::<()>();
        let handle = tokio::spawn(async move {
            let _slot = slot;
            self.run_turn_as(
                &crate::run::NoSink,
                None,
                &id,
                &thread,
                &resource,
                &system,
                &prompt,
                move || {
                    let _ = registered_tx.send(());
                },
            )
            .await
        });
        registered_rx
            .await
            .map_err(|_| FactoryError::new("turn failed before it registered"))?;
        Ok(StartedTurn { run_id, handle })
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_LIVE_TURNS, Slot};

    #[test]
    fn admission_refuses_past_the_cap_and_frees_on_drop() {
        let held: Vec<Slot> = (0..MAX_LIVE_TURNS).filter_map(|_| Slot::admit()).collect();
        assert_eq!(held.len(), MAX_LIVE_TURNS);
        assert!(Slot::admit().is_none());
        drop(held);
        assert!(Slot::admit().is_some());
    }
}
