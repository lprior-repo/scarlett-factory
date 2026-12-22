#[derive(Clone, Debug, PartialEq, Eq)]
struct Binding {
    resource: String,
    thread: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suspension {
    pub call: String,
    pub run: String,
    pub tool: String,
    pub thread: Option<String>,
    pub resource: String,
}

#[derive(Debug, Default)]
pub struct SuspensionMirror {
    binding: Option<Binding>,
    pending: Vec<Suspension>,
}

impl SuspensionMirror {
    pub fn bind(&mut self, resource: &str, thread: Option<&str>) {
        self.binding = Some(Binding {
            resource: resource.to_owned(),
            thread: thread.map(str::to_owned),
        });
    }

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

    pub fn resolve_address(&self, call: Option<&str>, run: Option<&str>) -> Option<&Suspension> {
        let mut found = self.pending.iter().filter(|s| {
            self.is_active(s) && call.is_none_or(|c| c == s.call) && run.is_none_or(|r| r == s.run)
        });
        let first = found.next()?;
        found.next().is_none().then_some(first)
    }

    pub fn list_for_run(&self, run: &str) -> Vec<&Suspension> {
        self.pending.iter().filter(|s| s.run == run).collect()
    }

    pub fn delete_for_run(&mut self, run: &str) -> Vec<Suspension> {
        let (dropped, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|s| s.run == run);
        self.pending = kept;
        dropped
    }

    pub fn clear(&mut self) -> Vec<Suspension> {
        let (dropped, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|s| self.is_active(s));
        self.pending = kept;
        dropped
    }

    pub fn has_pending(&self) -> bool {
        self.pending.iter().any(|s| self.is_active(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(call: &str, run: &str, tool: &str) -> Suspension {
        Suspension {
            call: call.to_owned(),
            run: run.to_owned(),
            tool: tool.to_owned(),
            thread: Some("t1".to_owned()),
            resource: "res".to_owned(),
        }
    }

    // A replayed approval can be re-delivered with identical identity. Deduplication
    // must keep pending at one entry per (call, run); otherwise resolve_address sees
    // two matches, reports ambiguity, and returns None for a known exact address.
    #[test]
    fn identical_reregister_does_not_make_exact_address_ambiguous() {
        let mut mirror = SuspensionMirror::default();
        mirror.bind("res", Some("t1"));
        mirror.register(record("c1", "r1", "ask_user"));
        mirror.register(record("c1", "r1", "ask_user"));

        assert_eq!(mirror.list_for_run("r1").len(), 1);
        assert!(mirror.resolve_address(Some("c1"), Some("r1")).is_some());
    }
}
