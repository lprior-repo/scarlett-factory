use super::WriteAccess;

impl WriteAccess<'_> {
    /// The head commit of an open pull request; `None` when it is no longer open.
    pub(in crate::units) async fn pull_head(
        &self,
        _slug: &str,
        _number: u64,
    ) -> Result<Option<String>, String> {
        Err("not implemented".to_owned())
    }

    /// Keeps exactly one comment containing `marker`: updates ours or creates it.
    pub(in crate::units) async fn upsert_comment(
        &self,
        _slug: &str,
        _number: u64,
        _marker: &str,
        _body: &str,
    ) -> Result<(), String> {
        Err("not implemented".to_owned())
    }
}
