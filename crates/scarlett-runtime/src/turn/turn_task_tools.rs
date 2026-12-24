#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskToolName {
    Write,
    Update,
    Complete,
    Check,
}

impl TaskToolName {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Write => "task_write",
            Self::Update => "task_update",
            Self::Complete => "task_complete",
            Self::Check => "task_check",
        }
    }
}

impl AsRef<str> for TaskToolName {
    fn as_ref(&self) -> &str {
        (*self).as_str()
    }
}
