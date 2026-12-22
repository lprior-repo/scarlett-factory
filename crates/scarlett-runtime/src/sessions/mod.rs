use std::future::Future;

pub mod first_exec_capture;
pub mod first_message_capture;
pub mod memory_resource;
pub mod session_create;
pub mod session_recovery;
pub mod session_title;
pub mod suspended_runs;
pub mod thread_stamp;
pub mod thread_title_mirror;
pub mod unloader;

async fn warn_on_persist_failure<F, E>(
    write: F,
    message: &'static str,
    warn: impl FnOnce(&'static str, E) + Send,
) where
    F: Future<Output = Result<(), E>> + Send,
{
    if let Err(error) = write.await {
        warn(message, error);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionIdentity {
    pub session_id: String,
    pub user_id: String,
    pub factory_project_id: Option<String>,
    pub branch: Option<String>,
    pub origin_session_id: Option<String>,
    pub visibility: Visibility,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Org,
    Private,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub id: String,
    pub resource_id: Option<String>,
    pub updated_at_ms: i64,
}

pub(crate) fn truthy(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.is_empty())
}
