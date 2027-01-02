#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub project_id: String,
    pub generation: u64,
}

#[derive(Clone, Debug, Default)]
pub struct SelectionFence {
    generation: u64,
    next_request: u64,
    project_id: String,
}

impl SelectionFence {
    pub fn select_project(&mut self, project_id: &str) -> Selection {
        if self.project_id != project_id {
            self.generation = self.generation.wrapping_add(1);
            self.project_id.clear();
            self.project_id.push_str(project_id);
        }
        Selection {
            project_id: project_id.into(),
            generation: self.generation,
        }
    }

    pub fn next_request(&mut self) -> u64 {
        self.next_request = self.next_request.wrapping_add(1);
        self.next_request
    }

    pub fn accepts(&self, selection: &Selection, request: u64, latest_request: u64) -> bool {
        selection.project_id == self.project_id
            && selection.generation == self.generation
            && request == latest_request
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_switch_invalidates_in_flight_reads() {
        let mut fence = SelectionFence::default();
        let first = fence.select_project("p1");
        let request = fence.next_request();
        let second = fence.select_project("p2");
        assert_ne!(first.generation, second.generation);
        assert!(!fence.accepts(&first, request, request));
        assert!(fence.accepts(&second, request, request));
    }

    #[test]
    fn older_response_for_same_project_is_rejected() {
        let mut fence = SelectionFence::default();
        let selection = fence.select_project("p1");
        let old = fence.next_request();
        let latest = fence.next_request();
        assert!(!fence.accepts(&selection, old, latest));
        assert!(fence.accepts(&selection, latest, latest));
    }
}
