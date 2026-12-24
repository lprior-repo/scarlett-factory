use super::*;

impl DirectGitLab {
    /// The head commit of an open merge request; `None` when it is no longer open.
    pub(in crate::units) async fn merge_request_head(
        &self,
        _project: &str,
        _iid: u64,
    ) -> Result<Option<String>, String> {
        Err("not implemented".to_owned())
    }

    /// Keeps exactly one note containing `marker`: updates ours or creates it.
    pub(in crate::units) async fn upsert_note(
        &self,
        _project: &str,
        _iid: u64,
        _marker: &str,
        _body: &str,
    ) -> Result<(), String> {
        Err("not implemented".to_owned())
    }
}
