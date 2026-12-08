use std::future::Future;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WorkosMcpCallerRequest<'a> {
    pub user_id: &'a str,
    pub org_id: &'a str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OrganizationMembershipStatus {
    Active,
}

impl OrganizationMembershipStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OrganizationMembershipRequest<'a> {
    pub user_id: &'a str,
    pub organization_id: &'a str,
    pub statuses: &'a [OrganizationMembershipStatus],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OrganizationMembership {
    pub organization_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkosUser {
    pub id: String,
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub email: Option<String>,
    pub profile_picture_url: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct McpCallerProfile {
    pub name: Option<String>,
    pub email: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkosMcpCaller {
    pub user_id: String,
    pub org_id: String,
    pub profile: McpCallerProfile,
}

pub trait HttpStatus {
    fn http_status(&self) -> Option<u16>;
}

pub trait WorkosMcpCallerPorts: Sync {
    type UserError: HttpStatus + Send;
    type MembershipsError: Send;

    fn get_user<'a>(
        &'a self,
        user_id: &'a str,
    ) -> impl Future<Output = Result<WorkosUser, Self::UserError>> + Send + 'a;

    fn list_organization_memberships<'a>(
        &'a self,
        request: OrganizationMembershipRequest<'a>,
    ) -> impl Future<Output = Result<Vec<OrganizationMembership>, Self::MembershipsError>> + Send + 'a;
}

#[derive(Debug, Eq, PartialEq)]
pub enum WorkosMcpCallerError<UserError, MembershipsError> {
    User(UserError),
    Memberships(MembershipsError),
}

pub async fn resolve_workos_mcp_caller<Ports: WorkosMcpCallerPorts>(
    ports: &Ports,
    request: WorkosMcpCallerRequest<'_>,
) -> Result<Option<WorkosMcpCaller>, WorkosMcpCallerError<Ports::UserError, Ports::MembershipsError>>
{
    let active_statuses = [OrganizationMembershipStatus::Active];
    let user_future = ports.get_user(request.user_id);
    let memberships_future = ports.list_organization_memberships(OrganizationMembershipRequest {
        user_id: request.user_id,
        organization_id: request.org_id,
        statuses: &active_statuses,
    });
    let (user_result, memberships_result) =
        join_concurrently(user_future, memberships_future).await;

    let memberships = memberships_result.map_err(WorkosMcpCallerError::Memberships)?;
    let user = match user_result {
        Ok(user) => user,
        Err(error) if error.http_status() == Some(404) => return Ok(None),
        Err(error) => return Err(WorkosMcpCallerError::User(error)),
    };
    if !memberships
        .iter()
        .any(|membership| membership.organization_id == request.org_id)
    {
        return Ok(None);
    }

    let name = profile_name(user.first_name, user.last_name);
    Ok(Some(WorkosMcpCaller {
        user_id: user.id,
        org_id: request.org_id.to_owned(),
        profile: McpCallerProfile {
            name,
            email: non_empty(user.email),
            avatar_url: non_empty(user.profile_picture_url),
        },
    }))
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.is_empty())
}

fn profile_name(first_name: Option<String>, last_name: Option<String>) -> Option<String> {
    match (non_empty(first_name), non_empty(last_name)) {
        (Some(first), Some(last)) => Some(format!("{first} {last}")),
        (Some(first), None) => Some(first),
        (None, Some(last)) => Some(last),
        (None, None) => None,
    }
}

async fn join_concurrently<FirstFuture: Future + Send, SecondFuture: Future + Send>(
    first_future: FirstFuture,
    second_future: SecondFuture,
) -> (FirstFuture::Output, SecondFuture::Output)
where
    FirstFuture::Output: Send,
    SecondFuture::Output: Send,
{
    let mut first_future = std::pin::pin!(first_future);
    let mut second_future = std::pin::pin!(second_future);
    let mut first_output = None;
    let mut second_output = None;

    std::future::poll_fn(|context| {
        if first_output.is_none()
            && let std::task::Poll::Ready(output) = first_future.as_mut().poll(context)
        {
            first_output = Some(output);
        }
        if second_output.is_none()
            && let std::task::Poll::Ready(output) = second_future.as_mut().poll(context)
        {
            second_output = Some(output);
        }
        match (first_output.take(), second_output.take()) {
            (Some(first), Some(second)) => std::task::Poll::Ready((first, second)),
            (first, second) => {
                first_output = first;
                second_output = second;
                std::task::Poll::Pending
            }
        }
    })
    .await
}
