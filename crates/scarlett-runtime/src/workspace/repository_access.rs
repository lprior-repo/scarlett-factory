use std::collections::{HashMap, HashSet};

pub const REPOSITORIES_PER_TOKEN: usize = 10;

pub const GROUP_RETRY_AFTER_MS: i64 = 60_000;

pub fn group_repository_ids(repository_ids: &[String]) -> Vec<Vec<String>> {
    let mut seen = HashSet::new();
    let unique: Vec<&String> = repository_ids
        .iter()
        .filter(|id| seen.insert(id.as_str()))
        .collect();
    unique
        .chunks(REPOSITORIES_PER_TOKEN)
        .map(|chunk| chunk.iter().map(|id| (*id).clone()).collect())
        .collect()
}

pub trait VersionControl {
    type Access: Clone;
    type Error;

    fn repositories_access(
        &mut self,
        org_id: &str,
        repository_ids: &[String],
    ) -> Result<Option<HashMap<String, Self::Access>>, Self::Error>;

    fn repository_access(
        &mut self,
        org_id: &str,
        repository_id: &str,
    ) -> Result<Self::Access, Self::Error>;
}

pub struct GroupedRepositoryAccess<V: VersionControl> {
    version_control: V,
    org_id: String,
    groups: Vec<Vec<String>>,
    skip_until: Vec<i64>,
}

impl<V: VersionControl> GroupedRepositoryAccess<V> {
    pub fn new(version_control: V, org_id: &str, repository_ids: &[String]) -> Self {
        let groups = group_repository_ids(repository_ids);
        let skip_until = vec![0; groups.len()];
        Self {
            version_control,
            org_id: org_id.to_owned(),
            groups,
            skip_until,
        }
    }

    pub fn access(&mut self, repository_id: &str, now_ms: i64) -> Result<V::Access, V::Error> {
        let group_index = self
            .groups
            .iter()
            .position(|group| group.iter().any(|id| id == repository_id));
        if let Some(index) = group_index {
            let group = &self.groups[index];
            if group.len() > 1 && self.skip_until[index] <= now_ms {
                match self
                    .version_control
                    .repositories_access(&self.org_id, group)
                {
                    Ok(Some(mut repositories)) => {
                        if let Some(own) = repositories.remove(repository_id) {
                            return Ok(own);
                        }
                    }
                    Ok(None) | Err(_) => {
                        self.skip_until[index] = now_ms + GROUP_RETRY_AFTER_MS;
                    }
                }
            }
        }
        self.version_control
            .repository_access(&self.org_id, repository_id)
    }
}
