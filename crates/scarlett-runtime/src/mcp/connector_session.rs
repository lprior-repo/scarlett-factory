use std::future::Future;

use crate::mcp::session::connector_session_id;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceSessionRequest<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub branch: &'a str,
    pub attribute_to_user_id: &'a str,
    pub session_id: &'a str,
    pub visibility: SessionVisibility,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionVisibility {
    Private,
}

impl SessionVisibility {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Private => "private",
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum SourceSessionFailure<E> {
    Resolution,
    Other(E),
}

pub trait ConnectorSessionPorts: Send {
    type SourceControl: Sync;
    type Error: Send;

    fn get_by_session_id<'a>(
        &'a mut self,
        session_id: &'a str,
    ) -> impl Future<Output = Result<bool, Self::Error>> + Send + 'a;

    fn ensure_factory_source_session<'a>(
        &'a mut self,
        source_control: &'a Self::SourceControl,
        request: SourceSessionRequest<'a>,
    ) -> impl Future<Output = Result<(), SourceSessionFailure<Self::Error>>> + Send + 'a;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectorSessionResult {
    pub session_id: String,
    pub persisted: bool,
}

pub async fn ensure_connector_session<P: ConnectorSessionPorts>(
    ports: &mut P,
    org_id: &str,
    user_id: &str,
    factory_project_id: &str,
    source_controls: &[P::SourceControl],
) -> Result<ConnectorSessionResult, P::Error> {
    let session_id = connector_session_id(org_id, user_id, factory_project_id);
    if ports.get_by_session_id(&session_id).await? {
        return Ok(ConnectorSessionResult {
            session_id,
            persisted: true,
        });
    }

    let mut branch = None;
    for source_control in source_controls {
        let branch = branch.get_or_insert_with(|| connector_branch(&session_id));
        let request = SourceSessionRequest {
            org_id,
            factory_project_id,
            branch,
            attribute_to_user_id: user_id,
            session_id: &session_id,
            visibility: SessionVisibility::Private,
        };
        match ports
            .ensure_factory_source_session(source_control, request)
            .await
        {
            Ok(()) => {
                return Ok(ConnectorSessionResult {
                    session_id,
                    persisted: true,
                });
            }
            Err(SourceSessionFailure::Resolution) => {}
            Err(SourceSessionFailure::Other(error)) => return Err(error),
        }
    }

    Ok(ConnectorSessionResult {
        session_id,
        persisted: false,
    })
}

fn connector_branch(session_id: &str) -> String {
    let mut branch = String::with_capacity("factory/mcp-".len() + 8);
    branch.push_str("factory/mcp-");
    branch.extend(session_id.chars().take(8));
    branch
}
