use crate::sessions::session_title::normalize_session_title;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TitleMirror {
    bound: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleCandidate {
    pub thread_id: String,
    pub title: String,
}

impl TitleMirror {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bind(&mut self, thread_id: &str) {
        self.bound = Some(thread_id.to_owned());
    }

    pub fn is_bound(&self, thread_id: &str) -> bool {
        self.bound.as_deref() == Some(thread_id)
    }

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

pub fn rename_needed(stored: Option<Option<&str>>, title: &str) -> bool {
    match stored {
        None => false,
        Some(current) => current != Some(title),
    }
}
