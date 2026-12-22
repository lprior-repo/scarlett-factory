//! Versioned canonical digests over the immutable identities that determine an
//! action.
//!
//! Every standard input starts unresolved. Callers must provide either a
//! pinned identity or an explicit [`ActionIdentity::absent`] for each input
//! that does not apply. Mutable and unresolved inputs refuse to digest, so an
//! incomplete action scope cannot produce a reusable key. Named external
//! inputs are kept in canonical name order and must also be immutable.

use std::fmt;

use blake3::Hasher;

const DIGEST_DOMAIN: &str = "scarlett-action-inputs";
const DIGEST_VERSION: u8 = 1;
const MAX_IDENTITY_BYTES: usize = 4096;
const MAX_EXTERNAL_NAME_BYTES: usize = 256;
const MAX_EXTERNAL_INPUTS: usize = 128;
const MAX_TOTAL_BYTES: usize = 256 * 1024;

/// Whether a resolved action input is pinned or may still change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Resolved {
    /// The identity is pinned and cannot change for the lifetime of the key.
    Immutable,
    /// The identity may still change; actions over it must not be digested.
    Mutable,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum IdentityState {
    /// The caller has not resolved this input yet.
    Unresolved,
    /// The caller knows this input does not apply.
    Absent,
    /// This input is pinned to an immutable identity.
    Immutable(String),
    /// This input may still change.
    Mutable(String),
}

/// One action input identity, including whether it is pinned, mutable,
/// unresolved, or explicitly not applicable.
///
/// Use [`ActionIdentity::immutable`] for stable content IDs, commit IDs, policy
/// versions, environment digests, and similar pinned values. Use
/// [`ActionIdentity::mutable`] for moving refs or other changeable values;
/// those intentionally make [`ActionInputs::digest`] return `None`. A field
/// that truly does not apply must use [`ActionIdentity::absent`], not an empty
/// string or an unresolved value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ActionIdentity {
    state: IdentityState,
}

impl ActionIdentity {
    /// Creates a pinned identity.
    ///
    /// Empty or overlong values are retained as supplied but cannot be used in
    /// an action digest; [`ActionInputs::digest`] then returns `None`.
    pub fn immutable(identity: impl AsRef<str>) -> Self {
        Self {
            state: IdentityState::Immutable(identity.as_ref().to_owned()),
        }
    }

    /// Creates a resolved identity that may still change.
    pub fn mutable(identity: impl AsRef<str>) -> Self {
        Self {
            state: IdentityState::Mutable(identity.as_ref().to_owned()),
        }
    }

    /// Marks the input as not yet resolved. Any action containing this value
    /// cannot be digested.
    pub fn unresolved() -> Self {
        Self {
            state: IdentityState::Unresolved,
        }
    }

    /// Marks the input as known not to apply to this action.
    pub fn absent() -> Self {
        Self {
            state: IdentityState::Absent,
        }
    }

    /// Returns the identity for resolved immutable or mutable inputs.
    pub fn identity(&self) -> Option<&str> {
        match &self.state {
            IdentityState::Immutable(identity) | IdentityState::Mutable(identity) => Some(identity),
            IdentityState::Unresolved | IdentityState::Absent => None,
        }
    }

    /// Returns whether this is a valid, pinned identity.
    pub fn is_immutable(&self) -> bool {
        matches!(&self.state, IdentityState::Immutable(identity) if valid_identity(identity))
    }

    /// Returns whether this input is unresolved.
    pub fn is_unresolved(&self) -> bool {
        matches!(&self.state, IdentityState::Unresolved)
    }

    /// Returns whether this is a resolved but mutable identity.
    pub fn is_mutable(&self) -> bool {
        matches!(&self.state, IdentityState::Mutable(_))
    }

    /// Returns whether the input is explicitly not applicable.
    pub fn is_absent(&self) -> bool {
        matches!(&self.state, IdentityState::Absent)
    }

    /// Returns the resolved immutability for present identities.
    ///
    /// Unresolved and absent inputs return `None`.
    pub fn resolution(&self) -> Option<Resolved> {
        match &self.state {
            IdentityState::Immutable(_) => Some(Resolved::Immutable),
            IdentityState::Mutable(_) => Some(Resolved::Mutable),
            IdentityState::Unresolved | IdentityState::Absent => None,
        }
    }
}

/// The immutable input scope for one action.
///
/// All standard fields default to unresolved. Set each field to its immutable
/// identity or explicitly to [`ActionIdentity::absent`] before asking for a
/// digest. This fail-closed default prevents reuse when a caller forgets to
/// resolve part of the action scope.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ActionInputs {
    tenant: ActionIdentity,
    trust: ActionIdentity,
    producer: ActionIdentity,
    repository: ActionIdentity,
    base: ActionIdentity,
    candidate: ActionIdentity,
    lockfile: ActionIdentity,
    compiler: ActionIdentity,
    system_image: ActionIdentity,
    target: ActionIdentity,
    features: ActionIdentity,
    flags: ActionIdentity,
    environment: ActionIdentity,
    generator: ActionIdentity,
    tests: ActionIdentity,
    policy: ActionIdentity,
    // Kept sorted by name at insertion time so digesting never allocates or
    // depends on the order in which callers supplied equivalent inputs.
    external: Vec<(String, ActionIdentity)>,
}

impl ActionInputs {
    /// Creates an unresolved action scope.
    pub fn new() -> Self {
        let unresolved = ActionIdentity::unresolved();
        Self {
            tenant: unresolved.clone(),
            trust: unresolved.clone(),
            producer: unresolved.clone(),
            repository: unresolved.clone(),
            base: unresolved.clone(),
            candidate: unresolved.clone(),
            lockfile: unresolved.clone(),
            compiler: unresolved.clone(),
            system_image: unresolved.clone(),
            target: unresolved.clone(),
            features: unresolved.clone(),
            flags: unresolved.clone(),
            environment: unresolved.clone(),
            generator: unresolved.clone(),
            tests: unresolved.clone(),
            policy: unresolved,
            external: Vec::new(),
        }
    }

    /// Sets the tenant identity.
    pub fn tenant(mut self, identity: ActionIdentity) -> Self {
        self.tenant = identity;
        self
    }

    /// Sets the trust-level identity under which the action runs.
    pub fn trust(mut self, identity: ActionIdentity) -> Self {
        self.trust = identity;
        self
    }

    /// Sets the producing agent or service identity.
    pub fn producer(mut self, identity: ActionIdentity) -> Self {
        self.producer = identity;
        self
    }

    /// Sets the repository identity (project scope, not a moving ref).
    pub fn repository(mut self, identity: ActionIdentity) -> Self {
        self.repository = identity;
        self
    }

    /// Sets the base commit identity the action builds on.
    pub fn base(mut self, identity: ActionIdentity) -> Self {
        self.base = identity;
        self
    }

    /// Sets the candidate artifact identity the action produces or applies.
    pub fn candidate(mut self, identity: ActionIdentity) -> Self {
        self.candidate = identity;
        self
    }

    /// Sets the resolved lockfile identity.
    pub fn lockfile(mut self, identity: ActionIdentity) -> Self {
        self.lockfile = identity;
        self
    }

    /// Sets the compiler or toolchain identity.
    pub fn compiler(mut self, identity: ActionIdentity) -> Self {
        self.compiler = identity;
        self
    }

    /// Sets the system-image identity the action runs against.
    pub fn system_image(mut self, identity: ActionIdentity) -> Self {
        self.system_image = identity;
        self
    }

    /// Sets the target platform identity.
    pub fn target(mut self, identity: ActionIdentity) -> Self {
        self.target = identity;
        self
    }

    /// Sets the enabled-features identity.
    pub fn features(mut self, identity: ActionIdentity) -> Self {
        self.features = identity;
        self
    }

    /// Sets the build-flags identity.
    pub fn flags(mut self, identity: ActionIdentity) -> Self {
        self.flags = identity;
        self
    }

    /// Sets the environment identity, representing the exact variable scope.
    pub fn environment(mut self, identity: ActionIdentity) -> Self {
        self.environment = identity;
        self
    }

    /// Sets the generator identity (template or tool that produced the input).
    pub fn generator(mut self, identity: ActionIdentity) -> Self {
        self.generator = identity;
        self
    }

    /// Sets the required-test manifest identity.
    pub fn tests(mut self, identity: ActionIdentity) -> Self {
        self.tests = identity;
        self
    }

    /// Sets the policy identity that gates the action.
    pub fn policy(mut self, identity: ActionIdentity) -> Self {
        self.policy = identity;
        self
    }

    /// Adds one named external input. Names must be unique and bounded.
    ///
    /// Inputs are inserted in name order, so the same set of external
    /// identities digests identically regardless of insertion order.
    pub fn external(
        mut self,
        name: impl AsRef<str>,
        identity: ActionIdentity,
    ) -> Result<Self, ActionKeyError> {
        let name = name.as_ref();
        if name.is_empty() || name.len() > MAX_EXTERNAL_NAME_BYTES {
            return Err(ActionKeyError::InvalidExternalName);
        }
        if self.external.len() >= MAX_EXTERNAL_INPUTS {
            return Err(ActionKeyError::TooManyExternalInputs);
        }
        let index = match self
            .external
            .binary_search_by(|(existing, _)| existing.as_str().cmp(name))
        {
            Ok(_) => return Err(ActionKeyError::DuplicateExternalName),
            Err(index) => index,
        };
        self.external.insert(index, (name.to_owned(), identity));
        Ok(self)
    }

    /// The external inputs sorted by name.
    pub fn external_inputs(&self) -> &[(String, ActionIdentity)] {
        &self.external
    }

    /// Returns the canonical versioned BLAKE3 digest, or `None` if any
    /// standard or external input is unresolved, mutable, empty, or too large.
    ///
    /// The typed fields are encoded in fixed tagged order. Each field has an
    /// explicit present/absent state; present values and external names are
    /// length-prefixed. Thus concatenation boundaries, absent values, and
    /// external insertion order cannot make two different scopes ambiguous.
    pub fn digest(&self) -> Option<[u8; 32]> {
        let mut hasher = Hasher::new();
        write_len_prefixed(&mut hasher, DIGEST_DOMAIN)?;
        hasher.update(&[DIGEST_VERSION]);

        let mut total_bytes = 0usize;
        for (tag, input) in self.ordered_fields() {
            hasher.update(&[tag]);
            match &input.state {
                IdentityState::Absent => {
                    hasher.update(&[STATE_ABSENT]);
                }
                IdentityState::Immutable(value) => {
                    account(&mut total_bytes, value.len(), MAX_IDENTITY_BYTES)?;
                    hasher.update(&[STATE_PRESENT]);
                    write_len_prefixed(&mut hasher, value)?;
                }
                IdentityState::Unresolved | IdentityState::Mutable(_) => return None,
            }
        }

        hasher.update(&[FIELD_EXTERNAL]);
        let external_count = u64::try_from(self.external.len()).ok()?;
        hasher.update(&external_count.to_le_bytes());
        for (name, input) in &self.external {
            account(&mut total_bytes, name.len(), MAX_EXTERNAL_NAME_BYTES)?;
            hasher.update(&[STATE_PRESENT]);
            write_len_prefixed(&mut hasher, name)?;
            match &input.state {
                IdentityState::Immutable(value) => {
                    account(&mut total_bytes, value.len(), MAX_IDENTITY_BYTES)?;
                    write_len_prefixed(&mut hasher, value)?;
                }
                IdentityState::Unresolved | IdentityState::Absent | IdentityState::Mutable(_) => {
                    return None;
                }
            }
        }
        Some(hasher.finalize().into())
    }

    fn ordered_fields(&self) -> impl Iterator<Item = (u8, &ActionIdentity)> {
        [
            (FIELD_TENANT, &self.tenant),
            (FIELD_TRUST, &self.trust),
            (FIELD_PRODUCER, &self.producer),
            (FIELD_REPOSITORY, &self.repository),
            (FIELD_BASE, &self.base),
            (FIELD_CANDIDATE, &self.candidate),
            (FIELD_LOCKFILE, &self.lockfile),
            (FIELD_COMPILER, &self.compiler),
            (FIELD_SYSTEM_IMAGE, &self.system_image),
            (FIELD_TARGET, &self.target),
            (FIELD_FEATURES, &self.features),
            (FIELD_FLAGS, &self.flags),
            (FIELD_ENVIRONMENT, &self.environment),
            (FIELD_GENERATOR, &self.generator),
            (FIELD_TESTS, &self.tests),
            (FIELD_POLICY, &self.policy),
        ]
        .into_iter()
    }
}

impl Default for ActionInputs {
    fn default() -> Self {
        Self::new()
    }
}

/// Failure modes of [`ActionInputs::external`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionKeyError {
    /// External input names must be non-empty and bounded.
    InvalidExternalName,
    /// The same external input name was added twice.
    DuplicateExternalName,
    /// More external inputs than the canonical digest can bound.
    TooManyExternalInputs,
}

impl fmt::Display for ActionKeyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::InvalidExternalName => "external input name is empty or too long",
            Self::DuplicateExternalName => "duplicate external input name",
            Self::TooManyExternalInputs => "too many external inputs",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for ActionKeyError {}

const STATE_ABSENT: u8 = 0;
const STATE_PRESENT: u8 = 1;
const FIELD_TENANT: u8 = 1;
const FIELD_TRUST: u8 = 2;
const FIELD_PRODUCER: u8 = 3;
const FIELD_REPOSITORY: u8 = 4;
const FIELD_BASE: u8 = 5;
const FIELD_CANDIDATE: u8 = 6;
const FIELD_LOCKFILE: u8 = 7;
const FIELD_COMPILER: u8 = 8;
const FIELD_SYSTEM_IMAGE: u8 = 9;
const FIELD_TARGET: u8 = 10;
const FIELD_FEATURES: u8 = 11;
const FIELD_FLAGS: u8 = 12;
const FIELD_ENVIRONMENT: u8 = 13;
const FIELD_GENERATOR: u8 = 14;
const FIELD_TESTS: u8 = 15;
const FIELD_POLICY: u8 = 16;
const FIELD_EXTERNAL: u8 = 0;

fn valid_identity(identity: &str) -> bool {
    !identity.is_empty() && identity.len() <= MAX_IDENTITY_BYTES
}

fn account(total: &mut usize, length: usize, field_limit: usize) -> Option<()> {
    if length == 0 || length > field_limit {
        return None;
    }
    *total = total.checked_add(length)?;
    (*total <= MAX_TOTAL_BYTES).then_some(())
}

fn write_len_prefixed(hasher: &mut Hasher, value: &str) -> Option<()> {
    let length = u64::try_from(value.len()).ok()?;
    hasher.update(&length.to_le_bytes());
    hasher.update(value.as_bytes());
    Some(())
}

#[cfg(test)]
mod tests {
    use super::{ActionIdentity, ActionInputs, ActionKeyError};

    fn immutable(value: &str) -> ActionIdentity {
        ActionIdentity::immutable(value)
    }

    fn absent() -> ActionIdentity {
        ActionIdentity::absent()
    }

    fn complete_scope() -> ActionInputs {
        ActionInputs::new()
            .tenant(immutable("tenant-a"))
            .trust(immutable("trust-verified"))
            .producer(immutable("producer-a"))
            .repository(immutable("repo-a"))
            .base(immutable("base-a"))
            .candidate(immutable("candidate-a"))
            .lockfile(immutable("lock-a"))
            .compiler(immutable("compiler-a"))
            .system_image(immutable("image-a"))
            .target(immutable("target-a"))
            .features(immutable("features-a"))
            .flags(immutable("flags-a"))
            .environment(immutable("environment-a"))
            .generator(immutable("generator-a"))
            .tests(immutable("tests-a"))
            .policy(immutable("policy-a"))
    }

    fn all_absent() -> ActionInputs {
        ActionInputs::new()
            .tenant(absent())
            .trust(absent())
            .producer(absent())
            .repository(absent())
            .base(absent())
            .candidate(absent())
            .lockfile(absent())
            .compiler(absent())
            .system_image(absent())
            .target(absent())
            .features(absent())
            .flags(absent())
            .environment(absent())
            .generator(absent())
            .tests(absent())
            .policy(absent())
    }

    #[test]
    fn equal_scopes_digest_identically_independent_of_builder_order() {
        let left = complete_scope()
            .external("artifact", immutable("sha-1"))
            .unwrap()
            .external("schema", immutable("schema-v1"))
            .unwrap();
        let right = ActionInputs::new()
            .policy(immutable("policy-a"))
            .tests(immutable("tests-a"))
            .generator(immutable("generator-a"))
            .environment(immutable("environment-a"))
            .flags(immutable("flags-a"))
            .features(immutable("features-a"))
            .target(immutable("target-a"))
            .system_image(immutable("image-a"))
            .compiler(immutable("compiler-a"))
            .lockfile(immutable("lock-a"))
            .candidate(immutable("candidate-a"))
            .base(immutable("base-a"))
            .repository(immutable("repo-a"))
            .producer(immutable("producer-a"))
            .trust(immutable("trust-verified"))
            .tenant(immutable("tenant-a"))
            .external("schema", immutable("schema-v1"))
            .unwrap()
            .external("artifact", immutable("sha-1"))
            .unwrap();
        assert_eq!(left.digest(), right.digest());
    }

    #[test]
    fn every_typed_scope_change_changes_the_digest() {
        let digest = complete_scope().digest().expect("scope is fully resolved");
        assert_ne!(
            digest,
            complete_scope()
                .tenant(immutable("tenant-b"))
                .digest()
                .unwrap()
        );
        assert_ne!(
            digest,
            complete_scope()
                .trust(immutable("trust-b"))
                .digest()
                .unwrap()
        );
        assert_ne!(
            digest,
            complete_scope()
                .producer(immutable("producer-b"))
                .digest()
                .unwrap()
        );
        assert_ne!(
            digest,
            complete_scope()
                .repository(immutable("repo-b"))
                .digest()
                .unwrap()
        );
        assert_ne!(
            digest,
            complete_scope().base(immutable("base-b")).digest().unwrap()
        );
        assert_ne!(
            digest,
            complete_scope()
                .candidate(immutable("candidate-b"))
                .digest()
                .unwrap()
        );
        assert_ne!(
            digest,
            complete_scope()
                .lockfile(immutable("lock-b"))
                .digest()
                .unwrap()
        );
        assert_ne!(
            digest,
            complete_scope()
                .compiler(immutable("compiler-b"))
                .digest()
                .unwrap()
        );
        assert_ne!(
            digest,
            complete_scope()
                .system_image(immutable("image-b"))
                .digest()
                .unwrap()
        );
        assert_ne!(
            digest,
            complete_scope()
                .target(immutable("target-b"))
                .digest()
                .unwrap()
        );
        assert_ne!(
            digest,
            complete_scope()
                .features(immutable("features-b"))
                .digest()
                .unwrap()
        );
        assert_ne!(
            digest,
            complete_scope()
                .flags(immutable("flags-b"))
                .digest()
                .unwrap()
        );
        assert_ne!(
            digest,
            complete_scope()
                .environment(immutable("environment-b"))
                .digest()
                .unwrap()
        );
        assert_ne!(
            digest,
            complete_scope()
                .generator(immutable("generator-b"))
                .digest()
                .unwrap()
        );
        assert_ne!(
            digest,
            complete_scope()
                .tests(immutable("tests-b"))
                .digest()
                .unwrap()
        );
        assert_ne!(
            digest,
            complete_scope()
                .policy(immutable("policy-b"))
                .digest()
                .unwrap()
        );
        assert_ne!(
            digest,
            complete_scope()
                .external("artifact", immutable("sha-1"))
                .unwrap()
                .digest()
                .unwrap()
        );
    }

    #[test]
    fn unresolved_is_the_default_and_blocks_digest() {
        assert_eq!(ActionInputs::new().digest(), None);
        assert_eq!(
            complete_scope()
                .trust(ActionIdentity::unresolved())
                .digest(),
            None
        );
        assert!(ActionIdentity::unresolved().is_unresolved());
    }

    #[test]
    fn mutable_standard_and_external_inputs_block_digest() {
        let standard = complete_scope().candidate(ActionIdentity::mutable("moving-ref"));
        assert!(ActionIdentity::mutable("moving-ref").is_mutable());
        assert_eq!(standard.digest(), None);

        let external = complete_scope()
            .external("live-tool", ActionIdentity::mutable("latest"))
            .unwrap();
        assert_eq!(external.digest(), None);
    }

    #[test]
    fn absent_is_explicit_and_cannot_alias_a_present_identity() {
        let absent_policy = complete_scope().policy(absent());
        let literal_marker = complete_scope().policy(immutable("\0absent"));
        assert_ne!(absent_policy.digest(), literal_marker.digest());
        assert!(absent_policy.digest().is_some());
        assert!(absent().is_absent());
    }

    #[test]
    fn length_prefixes_prevent_cross_field_boundary_ambiguity() {
        let left = all_absent().tenant(immutable("ab")).trust(immutable("c"));
        let right = all_absent().tenant(immutable("a")).trust(immutable("bc"));
        assert_ne!(left.digest(), right.digest());
    }

    #[test]
    fn external_order_is_canonical_and_name_value_are_scoped() {
        let left = complete_scope()
            .external("a", immutable("1"))
            .unwrap()
            .external("b", immutable("2"))
            .unwrap();
        let reversed = complete_scope()
            .external("b", immutable("2"))
            .unwrap()
            .external("a", immutable("1"))
            .unwrap();
        let changed_value = complete_scope()
            .external("a", immutable("3"))
            .unwrap()
            .external("b", immutable("2"))
            .unwrap();
        let changed_name = complete_scope()
            .external("x", immutable("1"))
            .unwrap()
            .external("b", immutable("2"))
            .unwrap();
        assert_eq!(left.digest(), reversed.digest());
        assert_ne!(left.digest(), changed_value.digest());
        assert_ne!(left.digest(), changed_name.digest());
    }

    #[test]
    fn rejects_invalid_duplicate_and_excess_external_names() {
        assert_eq!(
            complete_scope()
                .external("", immutable("value"))
                .unwrap_err(),
            ActionKeyError::InvalidExternalName
        );
        let one = complete_scope().external("a", immutable("1")).unwrap();
        assert_eq!(
            one.clone().external("a", immutable("2")).unwrap_err(),
            ActionKeyError::DuplicateExternalName
        );
        let mut many = complete_scope();
        for index in 0..super::MAX_EXTERNAL_INPUTS {
            many = many
                .external(format!("input-{index}"), immutable("value"))
                .unwrap();
        }
        assert!(many.digest().is_some());
        assert_eq!(
            many.external("overflow", immutable("value")).unwrap_err(),
            ActionKeyError::TooManyExternalInputs
        );
    }

    #[test]
    fn invalid_or_oversized_identity_cannot_be_reused() {
        assert_eq!(complete_scope().candidate(immutable("")).digest(), None);
        let too_long = "x".repeat(super::MAX_IDENTITY_BYTES + 1);
        assert_eq!(
            complete_scope().candidate(immutable(&too_long)).digest(),
            None
        );
    }

    #[test]
    fn digest_encoding_is_versioned_and_length_prefixed() {
        let inputs = all_absent().tenant(immutable("ab")).trust(immutable("c"));
        let mut expected = blake3::Hasher::new();
        expected.update(&(super::DIGEST_DOMAIN.len() as u64).to_le_bytes());
        expected.update(super::DIGEST_DOMAIN.as_bytes());
        expected.update(&[super::DIGEST_VERSION]);
        for (tag, value) in [
            (super::FIELD_TENANT, Some("ab")),
            (super::FIELD_TRUST, Some("c")),
            (super::FIELD_PRODUCER, None),
            (super::FIELD_REPOSITORY, None),
            (super::FIELD_BASE, None),
            (super::FIELD_CANDIDATE, None),
            (super::FIELD_LOCKFILE, None),
            (super::FIELD_COMPILER, None),
            (super::FIELD_SYSTEM_IMAGE, None),
            (super::FIELD_TARGET, None),
            (super::FIELD_FEATURES, None),
            (super::FIELD_FLAGS, None),
            (super::FIELD_ENVIRONMENT, None),
            (super::FIELD_GENERATOR, None),
            (super::FIELD_TESTS, None),
            (super::FIELD_POLICY, None),
        ] {
            expected.update(&[tag]);
            match value {
                Some(value) => {
                    expected.update(&[super::STATE_PRESENT]);
                    expected.update(&(value.len() as u64).to_le_bytes());
                    expected.update(value.as_bytes());
                }
                None => {
                    expected.update(&[super::STATE_ABSENT]);
                }
            }
        }
        expected.update(&[super::FIELD_EXTERNAL]);
        expected.update(&0u64.to_le_bytes());
        assert_eq!(inputs.digest(), Some(expected.finalize().into()));
    }
}
