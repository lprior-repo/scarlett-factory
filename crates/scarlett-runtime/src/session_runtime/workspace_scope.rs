use uuid::Uuid;

use super::workspace_registration::WorkspaceBinding;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceScope {
    org_id: String,
    user_id: String,
    project_id: Uuid,
}

impl WorkspaceScope {
    pub fn new(org_id: impl Into<String>, project_id: Uuid, user_id: impl Into<String>) -> Self {
        Self {
            org_id: org_id.into(),
            user_id: user_id.into(),
            project_id,
        }
    }

    pub fn of(binding: &WorkspaceBinding) -> Self {
        Self::new(
            binding.org_id.clone(),
            binding.project_id,
            binding.owner_id.clone(),
        )
    }

    pub fn org_id(&self) -> &str {
        &self.org_id
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn project_id(&self) -> Uuid {
        self.project_id
    }

    pub fn permits(&self, binding: &WorkspaceBinding) -> bool {
        binding.org_id == self.org_id && binding.project_id == self.project_id
    }
}
