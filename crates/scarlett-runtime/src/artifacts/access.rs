use std::io;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ArtifactAccessScope {
    tenant: String,
    resource: String,
}

impl ArtifactAccessScope {
    pub fn new(tenant: impl Into<String>, resource: impl Into<String>) -> io::Result<Self> {
        let tenant = tenant.into();
        let resource = resource.into();
        if !valid_scope_component(&tenant) || !valid_scope_component(&resource) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "artifact access scope components must be nonempty bounded identifiers",
            ));
        }
        Ok(Self { tenant, resource })
    }

    pub fn tenant(&self) -> &str {
        &self.tenant
    }

    pub fn resource(&self) -> &str {
        &self.resource
    }

    pub(crate) fn key(&self) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"scarlett-artifact-access-scope\0");
        update_component(&mut hasher, &self.tenant);
        update_component(&mut hasher, &self.resource);
        *hasher.finalize().as_bytes()
    }

    pub(crate) fn directory(&self) -> String {
        blake3::Hash::from_bytes(self.key()).to_hex().to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TrustedCallerScope {
    scope: ArtifactAccessScope,
}

impl TrustedCallerScope {
    pub(crate) fn from_verified_database_scope(scope: ArtifactAccessScope) -> Self {
        Self { scope }
    }

    /// For a scope read from the verifier operator's own policy file.
    pub(crate) fn from_operator_scope(scope: ArtifactAccessScope) -> Self {
        Self { scope }
    }

    #[cfg(test)]
    pub(crate) fn from_signed_binding(
        tenant: impl Into<String>,
        resource: impl Into<String>,
        signature: &[u8],
        pinned_public_key: &[u8],
    ) -> io::Result<Self> {
        let scope = ArtifactAccessScope::new(tenant, resource)?;
        let payload = signed_scope_payload(&scope);
        ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, pinned_public_key)
            .verify(&payload, signature)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "artifact caller binding signature is invalid",
                )
            })?;
        Ok(Self { scope })
    }

    pub fn scope(&self) -> &ArtifactAccessScope {
        &self.scope
    }
}

pub fn signed_scope_payload(scope: &ArtifactAccessScope) -> Vec<u8> {
    let mut payload = Vec::with_capacity(32 + scope.tenant.len() + scope.resource.len());
    payload.extend_from_slice(b"scarlett-artifact-caller-scope-v1:");
    update_component_bytes(&mut payload, scope.tenant());
    update_component_bytes(&mut payload, scope.resource());
    payload
}

fn decode_signed_binding(bytes: &[u8], pinned_public_key: &[u8]) -> io::Result<TrustedCallerScope> {
    const MAGIC: &[u8] = b"SCARLETT-CALLER-SCOPE-V1:";
    let Some(header) = bytes.get(..MAGIC.len()) else {
        return invalid_binding();
    };
    if header != MAGIC {
        return invalid_binding();
    }
    let lengths = bytes
        .get(MAGIC.len()..MAGIC.len() + 4)
        .ok_or_else(binding_error)?;
    let tenant_len = usize::from(u16::from_be_bytes([lengths[0], lengths[1]]));
    let resource_len = usize::from(u16::from_be_bytes([lengths[2], lengths[3]]));
    let scope_end = MAGIC.len() + 4 + tenant_len + resource_len;
    if tenant_len == 0 || resource_len == 0 || bytes.len() != scope_end + 64 {
        return invalid_binding();
    }
    let tenant = std::str::from_utf8(&bytes[MAGIC.len() + 4..MAGIC.len() + 4 + tenant_len])
        .map_err(|_| binding_error())?;
    let resource = std::str::from_utf8(&bytes[MAGIC.len() + 4 + tenant_len..scope_end])
        .map_err(|_| binding_error())?;
    let scope = ArtifactAccessScope::new(tenant, resource)?;
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, pinned_public_key)
        .verify(&signed_scope_payload(&scope), &bytes[scope_end..])
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "artifact caller binding signature is invalid",
            )
        })?;
    Ok(TrustedCallerScope { scope })
}

pub fn encode_signed_binding(scope: &ArtifactAccessScope, signature: &[u8]) -> io::Result<Vec<u8>> {
    const MAGIC: &[u8] = b"SCARLETT-CALLER-SCOPE-V1:";
    if signature.len() != 64
        || scope.tenant.len() > usize::from(u16::MAX)
        || scope.resource.len() > usize::from(u16::MAX)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid caller binding",
        ));
    }
    let mut bytes =
        Vec::with_capacity(MAGIC.len() + 4 + scope.tenant.len() + scope.resource.len() + 64);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&(scope.tenant.len() as u16).to_be_bytes());
    bytes.extend_from_slice(&(scope.resource.len() as u16).to_be_bytes());
    bytes.extend_from_slice(scope.tenant.as_bytes());
    bytes.extend_from_slice(scope.resource.as_bytes());
    bytes.extend_from_slice(signature);
    Ok(bytes)
}

fn binding_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid supervisor caller binding",
    )
}

fn invalid_binding<T>() -> io::Result<T> {
    Err(binding_error())
}

fn update_component_bytes(payload: &mut Vec<u8>, value: &str) {
    payload.extend_from_slice(&(value.len() as u64).to_be_bytes());
    payload.extend_from_slice(value.as_bytes());
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorizedAccess {
    scope: ArtifactAccessScope,
}

impl AuthorizedAccess {
    pub fn for_verified_project(
        org_id: &str,
        factory_project_id: &str,
        project_repository_id: Option<&str>,
    ) -> io::Result<Self> {
        let scope = ArtifactAccessScope::new(
            org_id,
            crate::run_start::checkout::artifact_resource(
                factory_project_id,
                project_repository_id,
            ),
        )?;
        Self::authorize(
            &TrustedCallerScope::from_verified_database_scope(scope.clone()),
            &scope,
        )
    }

    pub(crate) fn authorize(
        caller: &TrustedCallerScope,
        resource_scope: &ArtifactAccessScope,
    ) -> io::Result<Self> {
        if caller.scope != *resource_scope {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "artifact access scope does not authorize this logical resource",
            ));
        }
        Ok(Self {
            scope: caller.scope.clone(),
        })
    }

    pub fn scope(&self) -> &ArtifactAccessScope {
        &self.scope
    }
}

fn valid_scope_component(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && !value.bytes().any(|byte| byte.is_ascii_control())
}

fn update_component(hasher: &mut blake3::Hasher, value: &str) {
    hasher.update(&(value.len() as u64).to_be_bytes());
    hasher.update(value.as_bytes());
}

const ACCESS_GRANT_VERSION: u8 = 1;

impl super::ArtifactStore {
    pub fn initialize_with_trusted_caller_authority(
        root: &std::path::Path,
        public_key: &[u8],
    ) -> io::Result<Self> {
        let store = Self::open(root)?;
        store.provision_trusted_caller_authority(public_key)?;
        Ok(store)
    }

    pub(crate) fn provision_trusted_caller_authority(&self, public_key: &[u8]) -> io::Result<()> {
        if public_key.len() != 32 {
            return Err(super::invalid_input(
                "trusted caller key must contain 32 bytes",
            ));
        }
        let path = self.trusted_caller_authority_path();
        let result = super::publish_immutable(&path, public_key)?;
        if !result && super::read_bounded(&path, 32)? != public_key {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "artifact store caller authority is already pinned to another key",
            ));
        }
        Ok(())
    }

    pub fn open_with_trusted_caller_authority(
        root: &std::path::Path,
        expected_public_key: &[u8],
    ) -> io::Result<Self> {
        let store = Self::open(root)?;
        let metadata = std::fs::symlink_metadata(store.trusted_caller_authority_path())?;
        if !metadata.file_type().is_file() || metadata.len() != 32 {
            return Err(super::invalid_data(
                "artifact store caller authority is invalid",
            ));
        }
        let pinned = super::read_bounded(&store.trusted_caller_authority_path(), 32)?;
        if pinned != expected_public_key {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "artifact store caller authority does not match trusted configuration",
            ));
        }
        Ok(store)
    }

    pub fn authorize_signed_binding(&self, bytes: &[u8]) -> io::Result<AuthorizedAccess> {
        let public_key = super::read_bounded(&self.trusted_caller_authority_path(), 32)?;
        let caller = decode_signed_binding(bytes, &public_key)?;
        AuthorizedAccess::authorize(&caller, caller.scope())
    }

    pub(crate) fn trusted_caller_authority_path(&self) -> std::path::PathBuf {
        self.root.join("trusted-caller.pub")
    }

    pub fn put_scoped(&self, access: &AuthorizedAccess, bytes: &[u8]) -> io::Result<String> {
        let digest = self.put(bytes)?;
        if let Some(remote) = &self.remote {
            let remote = std::sync::Arc::clone(remote);
            let scope = access.scope().clone();
            let bytes = bytes.to_vec();
            let mirrored =
                super::s3::run_bounded(async move { remote.put_scoped(&scope, &bytes).await })?;
            if mirrored != digest {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "remote artifact mirror digest did not match the local digest",
                ));
            }
        }
        self.publish_scope_grant(access.scope(), &digest)?;
        Ok(digest)
    }

    pub fn get_scoped(&self, digest: &str, access: &AuthorizedAccess) -> io::Result<Vec<u8>> {
        self.pin_scoped(digest, access)?.finish()
    }

    pub fn put_evidence_excerpt(
        &self,
        access: &AuthorizedAccess,
        evidence: &str,
        excerpt_limit: usize,
    ) -> io::Result<(String, String)> {
        if excerpt_limit > 4096 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "evidence excerpt limit exceeds 4096 bytes"));
        }
        let digest = self.put_scoped(access, evidence.as_bytes())?;
        let end = evidence.char_indices().map(|(index, _)| index)
            .take_while(|index| *index <= excerpt_limit)
            .last().map_or(0, |index| index);
        let end = if evidence.len() <= excerpt_limit { evidence.len() } else { end };
        Ok((digest, evidence[..end].to_owned()))
    }

    pub fn pin_scoped(
        &self,
        digest: &str,
        access: &AuthorizedAccess,
    ) -> io::Result<super::ArtifactPin> {
        self.pin_scoped_authorized(digest, access, false)
    }

    pub(crate) fn pin_scoped_authorized(
        &self,
        digest: &str,
        access: &AuthorizedAccess,
        exclusive: bool,
    ) -> io::Result<super::ArtifactPin> {
        super::validate_digest(digest)?;
        if !self.holds_grant(access.scope(), digest)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "artifact is not authorized for this logical scope",
            ));
        }
        let pinned = if exclusive {
            self.pin_with_lock(digest, true, true)
        } else {
            self.pin(digest)
        };
        match pinned {
            Ok(pinned) => Ok(pinned),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let Some(remote) = &self.remote else {
                    return Err(error);
                };
                self.fetch_remote(remote, digest, access)?;
                if exclusive {
                    self.pin_with_lock(digest, true, true)
                } else {
                    self.pin(digest)
                }
            }
            Err(error) => Err(error),
        }
    }

    fn fetch_remote(
        &self,
        remote: &std::sync::Arc<super::s3::S3Artifacts>,
        digest: &str,
        access: &AuthorizedAccess,
    ) -> io::Result<()> {
        let remote = std::sync::Arc::clone(remote);
        let scope = access.scope().clone();
        let requested = digest.to_owned();
        let fetched =
            super::s3::run_bounded(async move { remote.get_scoped(&scope, &requested).await })?;
        let restored = self.put(&fetched)?;
        if restored != digest {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "remote artifact bytes did not match their digest",
            ));
        }
        Ok(())
    }

    pub fn list_scoped(&self, access: &AuthorizedAccess) -> io::Result<Vec<ScopedArtifact>> {
        let scope = access.scope();
        let key = scope.directory();
        let shard = self.root.join("access").join(&key[..2]);
        let mut digests = std::collections::BTreeSet::new();
        for (directory, prefix) in [(shard.join(&key), None), (shard, Some(format!("{key}-")))] {
            let entries = match std::fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            for entry in entries {
                let name = entry?.file_name();
                let digest = name.to_str().and_then(|name| match &prefix {
                    Some(prefix) => name.strip_prefix(prefix.as_str()),
                    None => Some(name),
                });
                let Some(digest) = digest.and_then(|name| name.strip_suffix(".grant")) else {
                    continue;
                };
                if super::validate_digest(digest).is_ok() && self.holds_grant(scope, digest)? {
                    digests.insert(digest.to_owned());
                }
            }
        }
        let mut remote_objects = match &self.remote {
            Some(remote) => {
                let remote = std::sync::Arc::clone(remote);
                let scope = scope.clone();
                match super::s3::run_bounded(async move { remote.list_scoped(&scope).await }) {
                    Ok(objects) => objects,
                    Err(error) => {
                        tracing::warn!(%error, "remote artifact listing failed; using local grants only");
                        Vec::new()
                    }
                }
            }
            None => Vec::new(),
        };
        remote_objects.retain(|object| {
            let Some(digest) = object.key.rsplit('/').next() else {
                return false;
            };
            super::validate_digest(digest).is_ok()
                && self.holds_grant(scope, digest).unwrap_or(false)
        });
        let mut artifacts = Vec::with_capacity(digests.len() + remote_objects.len());
        for digest in &digests {
            if let Some(bytes) = self.stored_bytes(digest)? {
                artifacts.push(ScopedArtifact {
                    digest: digest.clone(),
                    bytes,
                });
            }
        }
        for object in remote_objects {
            let Some(digest) = object.key.rsplit('/').next() else {
                continue;
            };
            if digests.contains(digest) {
                continue;
            }
            artifacts.push(ScopedArtifact {
                digest: digest.to_owned(),
                bytes: object.bytes,
            });
        }
        Ok(artifacts)
    }

    pub fn scoped_bytes(&self, digest: &str, access: &AuthorizedAccess) -> io::Result<Option<u64>> {
        super::validate_digest(digest)?;
        if !self.holds_grant(access.scope(), digest)? {
            return Ok(None);
        }
        match self.stored_bytes(digest)? {
            Some(bytes) => Ok(Some(bytes)),
            None => {
                let Some(remote) = &self.remote else {
                    return Ok(None);
                };
                let remote = std::sync::Arc::clone(remote);
                let scope = access.scope().clone();
                let digest = digest.to_owned();
                Ok(super::s3::run_bounded(async move {
                    remote.head_scoped(&scope, &digest).await
                })?)
            }
        }
    }

    fn stored_bytes(&self, digest: &str) -> io::Result<Option<u64>> {
        let path = self.root.join("objects").join(&digest[..2]).join(digest);
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() => Ok(Some(metadata.len())),
            Ok(_) => Ok(None),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn holds_grant(&self, scope: &ArtifactAccessScope, digest: &str) -> io::Result<bool> {
        let expected = encode_grant(scope, digest);
        for legacy in [false, true] {
            match self.read_grant(&scope.directory(), digest, expected.len(), legacy) {
                Ok(actual) => return Ok(actual == expected),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) if error.kind() == io::ErrorKind::InvalidData => return Ok(false),
                Err(error) => return Err(error),
            }
        }
        Ok(false)
    }

    #[cfg(unix)]
    fn read_grant(
        &self,
        key: &str,
        digest: &str,
        limit: usize,
        legacy: bool,
    ) -> io::Result<Vec<u8>> {
        let shard = self.open_shard_dir("access", &key[..2], false)?;
        if legacy {
            return super::read_bounded_at(&shard, &format!("{key}-{digest}.grant"), limit);
        }
        let directory = super::open_directory_at(&shard, key, false)?;
        super::read_bounded_at(&directory, &format!("{digest}.grant"), limit)
    }

    #[cfg(not(unix))]
    fn read_grant(
        &self,
        key: &str,
        digest: &str,
        limit: usize,
        legacy: bool,
    ) -> io::Result<Vec<u8>> {
        let shard = self.root.join("access").join(&key[..2]);
        let path = if legacy {
            shard.join(format!("{key}-{digest}.grant"))
        } else {
            shard.join(key).join(format!("{digest}.grant"))
        };
        super::read_bounded(&path, limit)
    }

    fn publish_scope_grant(&self, scope: &ArtifactAccessScope, digest: &str) -> io::Result<()> {
        super::validate_digest(digest)?;
        let key = scope.directory();
        let grant = encode_grant(scope, digest);
        #[cfg(unix)]
        let published = {
            let shard = self.open_shard_dir("access", &key[..2], true)?;
            let directory = super::open_directory_at(&shard, &key, true)?;
            super::publish_immutable_at(&directory, &format!("{digest}.grant"), &grant)?
        };
        #[cfg(not(unix))]
        let published = {
            let directory = self.root.join("access").join(&key[..2]).join(&key);
            std::fs::create_dir_all(&directory)?;
            super::publish_immutable(&directory.join(format!("{digest}.grant")), &grant)?
        };
        if !published && self.read_grant(&key, digest, grant.len(), false)? != grant {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "artifact access grant conflicts with its logical scope",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopedArtifact {
    pub digest: String,
    pub bytes: u64,
}

fn encode_grant(scope: &ArtifactAccessScope, digest: &str) -> Vec<u8> {
    let mut grant = Vec::with_capacity(1 + 32 + 64);
    grant.push(ACCESS_GRANT_VERSION);
    grant.extend_from_slice(&scope.key());
    grant.extend_from_slice(digest.as_bytes());
    grant
}

#[cfg(test)]
mod tests {
    use super::{ArtifactAccessScope, AuthorizedAccess, TrustedCallerScope};
    use ring::signature::KeyPair;
    use std::io;

    #[test]
    fn evidence_excerpt_preserves_full_content_and_scope() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = super::super::ArtifactStore::initialize_with_trusted_caller_authority(
            directory.path(), &public_key()?,
        )?;
        let owner = store.authorize_signed_binding(&scope_binding("tenant-a", "repository-1")?)?;
        let other = store.authorize_signed_binding(&scope_binding("tenant-b", "repository-1")?)?;
        let (reference, excerpt) = store.put_evidence_excerpt(&owner, "abé and evidence", 3)?;
        assert_eq!(excerpt, "ab");
        assert_eq!(store.get_scoped(&reference, &owner)?, "abé and evidence".as_bytes());
        assert_eq!(store.get_scoped(&reference, &other).err().map(|e| e.kind()), Some(io::ErrorKind::PermissionDenied));
        assert!(store.put_evidence_excerpt(&owner, "evidence", 4097).is_err());
        Ok(())
    }

    #[test]
    fn scoped_artifact_reads_require_prior_grant() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = super::super::ArtifactStore::initialize_with_trusted_caller_authority(
            directory.path(),
            &public_key()?,
        )?;
        let owner_access =
            store.authorize_signed_binding(&scope_binding("tenant-a", "repository-1")?)?;
        let digest = store.put_scoped(&owner_access, b"private bytes")?;
        let other_access =
            store.authorize_signed_binding(&scope_binding("tenant-b", "repository-1")?)?;

        assert_eq!(store.get_scoped(&digest, &owner_access)?, b"private bytes");
        let error = store
            .get_scoped(&digest, &other_access)
            .err()
            .ok_or_else(|| io::Error::other("cross-tenant artifact read succeeded"))?;
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        Ok(())
    }

    #[test]
    fn authorization_is_bound_to_tenant_and_resource() -> io::Result<()> {
        let first = ArtifactAccessScope::new("tenant-a", "repository-1")?;
        let same = ArtifactAccessScope::new("tenant-a", "repository-1")?;
        let other_tenant = ArtifactAccessScope::new("tenant-b", "repository-1")?;
        let other_resource = ArtifactAccessScope::new("tenant-a", "repository-2")?;

        let caller = TrustedCallerScope::from_signed_binding(
            "tenant-a",
            "repository-1",
            &scope_signature("tenant-a", "repository-1"),
            &public_key()?,
        )?;
        let access = AuthorizedAccess::authorize(&caller, &same)?;
        assert_eq!(access.scope(), &first);
        for denied in [&other_tenant, &other_resource] {
            let error = AuthorizedAccess::authorize(&caller, denied)
                .err()
                .ok_or_else(|| io::Error::other("cross-scope access was authorized"))?;
            assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        }
        Ok(())
    }

    fn public_key() -> io::Result<Vec<u8>> {
        let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
            .map_err(|_| io::Error::other("invalid test signing seed"))?;
        Ok(private.public_key().as_ref().to_vec())
    }

    fn scope_signature(tenant: &str, resource: &str) -> Vec<u8> {
        let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
            .expect("test signing seed is valid");
        let scope = ArtifactAccessScope::new(tenant, resource).expect("test scope is valid");
        private
            .sign(&super::signed_scope_payload(&scope))
            .as_ref()
            .to_vec()
    }

    fn scope_binding(tenant: &str, resource: &str) -> io::Result<Vec<u8>> {
        let scope = ArtifactAccessScope::new(tenant, resource)?;
        super::encode_signed_binding(&scope, &scope_signature(tenant, resource))
    }

    #[test]
    fn unsigned_or_wrong_key_caller_bindings_are_denied() -> io::Result<()> {
        let signature = scope_signature("tenant-a", "repository-1");
        TrustedCallerScope::from_signed_binding(
            "tenant-a",
            "repository-1",
            &signature,
            &public_key()?,
        )?;
        let wrong_key = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[8; 32])
            .map_err(|_| io::Error::other("invalid test signing seed"))?;
        assert_eq!(
            TrustedCallerScope::from_signed_binding(
                "tenant-a",
                "repository-1",
                &[],
                &public_key()?,
            )
            .err()
            .map(|error| error.kind()),
            Some(io::ErrorKind::PermissionDenied),
        );
        assert_eq!(
            TrustedCallerScope::from_signed_binding(
                "tenant-a",
                "repository-1",
                &signature,
                wrong_key.public_key().as_ref(),
            )
            .err()
            .map(|error| error.kind()),
            Some(io::ErrorKind::PermissionDenied),
        );
        Ok(())
    }

    #[test]
    fn scope_key_is_unambiguous_and_tenant_specific() -> io::Result<()> {
        let joined = ArtifactAccessScope::new("tenant:resource", "item")?;
        let split = ArtifactAccessScope::new("tenant", "resource:item")?;
        let other_tenant = ArtifactAccessScope::new("other", "item")?;
        assert_ne!(joined.key(), split.key());
        assert_ne!(joined.key(), other_tenant.key());
        Ok(())
    }

    #[test]
    fn listing_returns_every_grant_of_the_scope_and_no_other() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = super::super::ArtifactStore::open(directory.path())?;
        let mine = AuthorizedAccess::for_verified_project("org-a", "p1", None)?;
        let other = AuthorizedAccess::for_verified_project("org-a", "p2", None)?;
        let foreign = AuthorizedAccess::for_verified_project("org-b", "p1", None)?;
        let first = store.put_scoped(&mine, b"first")?;
        let second = store.put_scoped(&mine, b"second one")?;
        store.put_scoped(&other, b"elsewhere")?;
        let mut expected = vec![
            super::ScopedArtifact {
                digest: first.clone(),
                bytes: 5,
            },
            super::ScopedArtifact {
                digest: second,
                bytes: 10,
            },
        ];
        expected.sort_by(|left, right| left.digest.cmp(&right.digest));
        assert_eq!(store.list_scoped(&mine)?, expected);
        assert_eq!(store.list_scoped(&other)?.len(), 1);
        assert_eq!(store.list_scoped(&foreign)?, []);
        assert_eq!(store.scoped_bytes(&first, &mine)?, Some(5));
        assert_eq!(store.scoped_bytes(&first, &other)?, None);
        Ok(())
    }

    #[test]
    fn grants_written_before_scope_directories_still_authorize_and_list() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = super::super::ArtifactStore::open(directory.path())?;
        let access = AuthorizedAccess::for_verified_project("org-a", "p1", Some("repo"))?;
        let other = AuthorizedAccess::for_verified_project("org-a", "p1", None)?;
        let digest = store.put(b"older artifact")?;
        let key = access.scope().directory();
        let shard = directory.path().join("access").join(&key[..2]);
        std::fs::create_dir_all(&shard)?;
        std::fs::write(
            shard.join(format!("{key}-{digest}.grant")),
            super::encode_grant(access.scope(), &digest),
        )?;
        assert_eq!(store.get_scoped(&digest, &access)?, b"older artifact");
        assert_eq!(
            store.list_scoped(&access)?,
            [super::ScopedArtifact { digest, bytes: 14 }]
        );
        assert_eq!(store.list_scoped(&other)?, []);
        Ok(())
    }

    #[test]
    fn a_grant_with_other_contents_neither_authorizes_nor_lists() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let store = super::super::ArtifactStore::open(directory.path())?;
        let access = AuthorizedAccess::for_verified_project("org-a", "p1", None)?;
        store.put_scoped(&access, b"granted")?;
        let digest = store.put(b"never granted")?;
        let key = access.scope().directory();
        let grants = directory.path().join("access").join(&key[..2]).join(&key);
        std::fs::write(grants.join(format!("{digest}.grant")), b"forged")?;
        assert_eq!(
            store.get_scoped(&digest, &access).err().map(|e| e.kind()),
            Some(io::ErrorKind::PermissionDenied)
        );
        assert_eq!(store.list_scoped(&access)?.len(), 1);
        Ok(())
    }
}

#[cfg(test)]
mod remote_tests;
