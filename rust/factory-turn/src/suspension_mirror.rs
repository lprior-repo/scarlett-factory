//! Mirror of the installed controller's pending tool suspensions (JS
//! `SessionSuspensions`), scoped to the active binding (resource and thread).
//!
//! Each suspension carries the resource and thread it was registered with. The
//! active binding decides which suspensions address resolution and `clear` see;
//! exact lookups and per-run removal see every binding.

/// The resource and thread the mirror currently serves.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Binding {
    resource: String,
    thread: Option<String>,
}

/// One parked tool suspension, with the owner it was registered under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suspension {
    pub call: String,
    pub run: String,
    pub tool: String,
    pub thread: Option<String>,
    pub resource: String,
}

/// Pending suspensions plus the binding that active-only queries use.
#[derive(Debug, Default)]
pub struct SuspensionMirror {
    binding: Option<Binding>,
    pending: Vec<Suspension>,
}

impl SuspensionMirror {
    /// Sets the binding that address resolution and `clear` act on.
    pub fn bind(&mut self, resource: &str, thread: Option<&str>) {
        self.binding = Some(Binding {
            resource: resource.to_owned(),
            thread: thread.map(str::to_owned),
        });
    }

    /// Parks a suspension with the owner the record names. Re-registering an
    /// existing call and run replaces that entry's tool, thread and resource.
    pub fn register(&mut self, record: Suspension) {
        match self
            .pending
            .iter_mut()
            .find(|s| s.call == record.call && s.run == record.run)
        {
            Some(existing) => *existing = record,
            None => self.pending.push(record),
        }
    }

    fn is_active(&self, s: &Suspension) -> bool {
        self.binding
            .as_ref()
            .is_some_and(|b| b.resource == s.resource && b.thread == s.thread)
    }

    /// The exact suspension for an address, in any binding.
    pub fn get(
        &self,
        thread: Option<&str>,
        resource: &str,
        run: &str,
        call: &str,
    ) -> Option<&Suspension> {
        self.pending.iter().find(|s| {
            s.call == call
                && s.run == run
                && s.resource == resource
                && s.thread.as_deref() == thread
        })
    }

    /// The single active suspension the filter names. Zero or several matches
    /// resolve to nothing.
    pub fn resolve_address(&self, call: Option<&str>, run: Option<&str>) -> Option<&Suspension> {
        let mut found = self.pending.iter().filter(|s| {
            self.is_active(s) && call.is_none_or(|c| c == s.call) && run.is_none_or(|r| r == s.run)
        });
        let first = found.next()?;
        found.next().is_none().then_some(first)
    }

    /// Every suspension parked for a run, in any binding, in parking order.
    pub fn list_for_run(&self, run: &str) -> Vec<&Suspension> {
        self.pending.iter().filter(|s| s.run == run).collect()
    }

    /// Removes and returns the suspensions parked for a run, leaving every
    /// other run's.
    pub fn delete_for_run(&mut self, run: &str) -> Vec<Suspension> {
        let (dropped, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|s| s.run == run);
        self.pending = kept;
        dropped
    }

    /// Removes and returns the active binding's suspensions.
    pub fn clear(&mut self) -> Vec<Suspension> {
        let (dropped, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|s| self.is_active(s));
        self.pending = kept;
        dropped
    }

    /// Whether the active binding has any pending suspension.
    pub fn has_pending(&self) -> bool {
        self.pending.iter().any(|s| self.is_active(s))
    }
}
