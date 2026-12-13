#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Private,
    Org,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub session_id: String,
    pub org_id: String,
    pub user_id: String,
    pub visibility: Visibility,
    pub factory_project_id: Option<String>,
    pub branch: Option<String>,
    pub origin_session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadRef {
    pub id: String,
    pub resource_id: String,
    pub factory_session_id: Option<String>,
}

pub trait SessionStore {
    fn session_by_id(&self, session_id: &str) -> Option<SessionRow>;
    fn has_source_control(&self, session_id: &str) -> bool;
}

pub trait ThreadStore {
    fn thread_by_id(&self, thread_id: &str) -> Option<ThreadRef>;
}

pub trait RunBindings {
    fn has_run_binding(&self, org_id: &str, factory_project_id: &str, session_id: &str) -> bool;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    Session(String),
    Unclaimed,
}

pub fn slack_thread_session_id(
    sessions: &impl SessionStore,
    threads: &impl ThreadStore,
    runs: &impl RunBindings,
    thread: &ThreadRef,
) -> Option<Resolved> {
    if thread.resource_id.starts_with("channel:") {
        return None;
    }
    let claims = |session_id: &str| -> bool {
        let Some(row) = sessions.session_by_id(session_id) else {
            return false;
        };
        if session_id != thread.id && !stamp_counts(&row, &thread.resource_id) {
            return false;
        }
        let own_resource = if session_id == thread.id {
            Some(thread.resource_id.clone())
        } else {
            threads.thread_by_id(session_id).map(|own| own.resource_id)
        };
        let run_bound = is_run_bound(&row, runs);
        thread.resource_id == memory_resource_of(&row, own_resource.as_deref(), run_bound)
    };

    if let Some(stamped) = thread
        .factory_session_id
        .as_deref()
        .filter(|id| !id.is_empty())
        && claims(stamped)
    {
        return Some(Resolved::Session(stamped.to_owned()));
    }
    if sessions.has_source_control(&thread.resource_id) {
        return Some(Resolved::Session(thread.resource_id.clone()));
    }
    if claims(&thread.id) {
        return Some(Resolved::Session(thread.id.clone()));
    }
    if sessions.session_by_id(&thread.id).is_some() {
        return Some(Resolved::Unclaimed);
    }
    Some(Resolved::Session(thread.id.clone()))
}

fn is_run_bound(row: &SessionRow, runs: &impl RunBindings) -> bool {
    match row.factory_project_id.as_deref() {
        Some(project) if !row.org_id.is_empty() && !project.is_empty() => {
            runs.has_run_binding(&row.org_id, project, &row.session_id)
        }
        _ => false,
    }
}

pub fn stamp_counts(session: &SessionRow, resource_id: &str) -> bool {
    !(session.visibility == Visibility::Private
        && session
            .factory_project_id
            .as_deref()
            .is_some_and(|project| !project.is_empty())
        && session.factory_project_id.as_deref() == Some(resource_id))
}

pub fn memory_resource_of(
    session: &SessionRow,
    own_resource: Option<&str>,
    run_bound: bool,
) -> String {
    let project = session
        .factory_project_id
        .as_deref()
        .filter(|id| !id.is_empty());
    let slack_branch = session
        .branch
        .as_deref()
        .is_some_and(|branch| branch.starts_with("slack/"));
    let side_session = session
        .origin_session_id
        .as_deref()
        .is_some_and(|origin| !origin.is_empty());
    let shared_branch = slack_branch || side_session;

    let own_resource = own_resource.filter(|own| !own.is_empty());
    let shared = if shared_branch {
        match session.visibility {
            Visibility::Private => Some(session.user_id.as_str()).filter(|id| !id.is_empty()),
            Visibility::Org => project,
        }
    } else {
        None
    };
    if let Some(shared) = shared {
        return match own_resource {
            Some(own) if own == session.session_id || own == shared => own.to_owned(),
            _ => shared.to_owned(),
        };
    }

    let mut allowed = vec![session.session_id.as_str(), session.user_id.as_str()];
    if (run_bound || session.visibility == Visibility::Org)
        && let Some(project) = project
    {
        allowed.push(project);
    }
    if let Some(own) = own_resource
        && allowed.contains(&own)
    {
        return own.to_owned();
    }
    match (session.visibility, project) {
        (Visibility::Org, Some(project)) => project.to_owned(),
        _ => session.user_id.clone(),
    }
}
