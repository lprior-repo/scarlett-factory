//! Port of `session/thread-title-mirror.js`: projects the bound thread's title
//! onto the session row. The async row read and rename stay with the caller,
//! which must re-check `is_bound` before each write.

use crate::session_title::normalize_session_title;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TitleMirror {
    bound: Option<String>,
}

/// A title the caller should persist if the stored row differs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleCandidate {
    pub thread_id: String,
    pub title: String,
}

impl TitleMirror {
    pub fn new() -> Self {
        Self::default()
    }

    /// `thread_changed`: the session now binds this thread. The caller then reads the
    /// thread's title and calls `project` for it, as the JS does after `thread.getById`.
    pub fn bind(&mut self, thread_id: &str) {
        self.bound = Some(thread_id.to_owned());
    }

    /// Whether a write for `thread_id` is still current.
    pub fn is_bound(&self, thread_id: &str) -> bool {
        self.bound.as_deref() == Some(thread_id)
    }

    /// A title event (`thread_title_updated` or `om_thread_title_updated`) or a
    /// bound thread's read title. The first thread seen binds if nothing bound.
    /// Returns the normalized title to persist, if any.
    pub fn project(&mut self, thread_id: &str, raw_title: Option<&str>) -> Option<TitleCandidate> {
        let bound = self.bound.get_or_insert_with(|| thread_id.to_owned());
        if bound != thread_id {
            return None;
        }
        let title = normalize_session_title(raw_title?)?;
        Some(TitleCandidate {
            thread_id: thread_id.to_owned(),
            title,
        })
    }
}

/// Whether a rename is needed: `stored` is `None` when the session row is
/// missing (nothing to rename), otherwise the row's current title.
pub fn rename_needed(stored: Option<Option<&str>>, title: &str) -> bool {
    match stored {
        None => false,
        Some(current) => current != Some(title),
    }
}
