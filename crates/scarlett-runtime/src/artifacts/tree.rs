use std::io;

use super::{ArtifactStore, MAX_ARTIFACT_BYTES, access::AuthorizedAccess};

const TREE_MAGIC: &[u8; 16] = b"SCARLETT-TREE\0\0\0";
pub const TREE_ENCODING_VERSION: u16 = 1;
const MAX_TREE_ENTRIES: usize = 1_000_000;
const MAX_PATH_BYTES: usize = 4096;
const MAX_SYMLINK_TARGET_BYTES: usize = 4096;
const MAX_SYMLINK_CHAIN_HOPS: usize = 256;
const MAX_SYMLINK_CHAIN_STEPS: usize = 4096;
const MAX_TREE_SYMLINK_RESOLUTION_STEPS: usize = MAX_TREE_ENTRIES * 4;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TreeEntry {
    pub path: Vec<u8>,
    pub mode: u32,
    pub kind: TreeEntryKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TreeEntryKind {
    File { digest: String },
    Directory,
    Symlink { target: Vec<u8> },
}

pub fn encode(entries: &[TreeEntry]) -> io::Result<Vec<u8>> {
    validate_entries(entries)?;
    encode_validated(entries)
}

fn encode_validated(entries: &[TreeEntry]) -> io::Result<Vec<u8>> {
    let mut encoded = Vec::new();
    append(&mut encoded, TREE_MAGIC)?;
    append(&mut encoded, &TREE_ENCODING_VERSION.to_le_bytes())?;
    append(
        &mut encoded,
        &u64::try_from(entries.len())
            .map_err(|_| invalid_input("tree entry count is not representable"))?
            .to_le_bytes(),
    )?;

    for entry in entries {
        append_length_prefixed(&mut encoded, &entry.path)?;
        append(&mut encoded, &[entry_tag(&entry.kind)])?;
        append(&mut encoded, &entry.mode.to_le_bytes())?;
        match &entry.kind {
            TreeEntryKind::File { digest } => {
                append(&mut encoded, &decode_digest(digest)?)?;
            }
            TreeEntryKind::Directory => {}
            TreeEntryKind::Symlink { target } => append_length_prefixed(&mut encoded, target)?,
        }
    }
    Ok(encoded)
}

pub fn decode(bytes: &[u8]) -> io::Result<Vec<TreeEntry>> {
    if bytes.len() > MAX_ARTIFACT_BYTES {
        return Err(invalid_input("canonical tree exceeds artifact size limit"));
    }
    let mut cursor = Cursor { bytes, offset: 0 };
    if cursor.take(TREE_MAGIC.len())? != TREE_MAGIC {
        return Err(invalid_data("unknown canonical tree domain"));
    }
    let version = u16::from_le_bytes(cursor.array()?);
    if version != TREE_ENCODING_VERSION {
        return Err(invalid_data("unsupported canonical tree version"));
    }
    let count = usize::try_from(u64::from_le_bytes(cursor.array()?))
        .map_err(|_| invalid_data("tree entry count is not representable"))?;
    if count > MAX_TREE_ENTRIES {
        return Err(invalid_data("tree contains too many entries"));
    }

    let mut entries = Vec::new();
    entries
        .try_reserve(count.min(bytes.len() / 13))
        .map_err(|_| io::Error::other("could not reserve tree entry buffer"))?;
    for _ in 0..count {
        let path = cursor.length_prefixed_bounded(MAX_PATH_BYTES)?.to_vec();
        let tag = cursor.take(1)?[0];
        let mode = u32::from_le_bytes(cursor.array()?);
        let kind = match tag {
            1 => TreeEntryKind::File {
                digest: encode_digest(cursor.array()?),
            },
            2 => TreeEntryKind::Directory,
            3 => TreeEntryKind::Symlink {
                target: cursor
                    .length_prefixed_bounded(MAX_SYMLINK_TARGET_BYTES)?
                    .to_vec(),
            },
            _ => return Err(invalid_data("unknown canonical tree entry type")),
        };
        entries
            .try_reserve(1)
            .map_err(|_| io::Error::other("could not grow tree entry buffer"))?;
        entries.push(TreeEntry { path, mode, kind });
    }
    if cursor.offset != bytes.len() {
        return Err(invalid_data("canonical tree has trailing bytes"));
    }
    validate_entries(&entries).map_err(|_| invalid_data("canonical tree entries are invalid"))?;
    Ok(entries)
}

impl ArtifactStore {
    pub fn get_tree_scoped(
        &self,
        digest: &str,
        access: &AuthorizedAccess,
    ) -> io::Result<Vec<TreeEntry>> {
        decode(&self.get_scoped(digest, access)?)
    }
}

impl ArtifactStore {
    pub fn put_tree(&self, access: &AuthorizedAccess, entries: &[TreeEntry]) -> io::Result<String> {
        validate_entries(entries)?;
        for entry in entries {
            if let TreeEntryKind::File { digest } = &entry.kind {
                self.pin_scoped(digest, access)
                    .and_then(|pin| pin.finish())
                    .map_err(|error| {
                        if error.kind() == io::ErrorKind::NotFound
                            || error.kind() == io::ErrorKind::InvalidInput
                        {
                            io::Error::new(
                                io::ErrorKind::PermissionDenied,
                                "tree references a missing or unauthorized file object",
                            )
                        } else {
                            error
                        }
                    })?;
            }
        }
        self.put_scoped(access, &encode_validated(entries)?)
    }
}

fn validate_entries(entries: &[TreeEntry]) -> io::Result<()> {
    if entries.len() > MAX_TREE_ENTRIES {
        return Err(invalid_input("tree contains too many entries"));
    }
    let mut previous: Option<&[u8]> = None;
    let mut resolution_budget = MAX_TREE_SYMLINK_RESOLUTION_STEPS;
    for (entry_index, entry) in entries.iter().enumerate() {
        validate_path(&entry.path)?;
        if let Some(previous_path) = previous
            && previous_path.cmp(entry.path.as_slice()).is_ge()
        {
            return Err(invalid_input(
                "tree paths must be unique and ordered by raw bytes",
            ));
        }
        previous = Some(&entry.path);
        validate_parent_directories(entries, entry_index, &entry.path)?;
        let valid_mode = match &entry.kind {
            TreeEntryKind::File { .. } => matches!(entry.mode, 0o644 | 0o755),
            TreeEntryKind::Directory => entry.mode == 0o755,
            TreeEntryKind::Symlink { .. } => entry.mode == 0o777,
        };
        if !valid_mode {
            return Err(invalid_input(
                "tree entry mode is not canonical for its type",
            ));
        }
        match &entry.kind {
            TreeEntryKind::File { digest } => {
                decode_digest(digest)?;
            }
            TreeEntryKind::Directory => {}
            TreeEntryKind::Symlink { target } => {
                validate_symlink_target(&entry.path, target)?;
                validate_symlink_resolution(entries, &entry.path, target, &mut resolution_budget)?;
            }
        }
    }
    Ok(())
}

fn validate_parent_directories(
    entries: &[TreeEntry],
    entry_index: usize,
    path: &[u8],
) -> io::Result<()> {
    for (offset, byte) in path.iter().enumerate() {
        if *byte != b'/' {
            continue;
        }
        let parent = &path[..offset];
        let parent_entry = entries[..entry_index]
            .binary_search_by(|entry| entry.path.as_slice().cmp(parent))
            .ok()
            .and_then(|index| entries.get(index));
        if !matches!(
            parent_entry.map(|entry| &entry.kind),
            Some(TreeEntryKind::Directory)
        ) {
            return Err(invalid_input(
                "tree parent path is missing or not a directory",
            ));
        }
    }
    Ok(())
}

fn validate_path(path: &[u8]) -> io::Result<()> {
    if path.is_empty() || path.len() > MAX_PATH_BYTES || path[0] == b'/' || path.contains(&0) {
        return Err(invalid_input("tree path is empty, absolute, or oversized"));
    }
    if path
        .split(|byte| *byte == b'/')
        .any(|component| component.is_empty() || component == b"." || component == b"..")
    {
        return Err(invalid_input("tree path contains a noncanonical component"));
    }
    Ok(())
}

fn validate_symlink_target(path: &[u8], target: &[u8]) -> io::Result<()> {
    if target.is_empty()
        || target.len() > MAX_SYMLINK_TARGET_BYTES
        || target[0] == b'/'
        || target.contains(&0)
    {
        return Err(invalid_input(
            "symlink target is empty, absolute, or oversized",
        ));
    }

    let mut depth = path.split(|byte| *byte == b'/').count().saturating_sub(1);
    for component in target.split(|byte| *byte == b'/') {
        match component {
            b".." => {
                if depth == 0 {
                    return Err(invalid_input("symlink target escapes the tree root"));
                }
                depth -= 1;
            }
            b"" | b"." => {
                return Err(invalid_input("symlink target is not canonical"));
            }
            _ => {
                depth = depth
                    .checked_add(1)
                    .ok_or_else(|| invalid_input("symlink target depth overflow"))?;
            }
        }
    }
    Ok(())
}

struct ResolutionFrame<'a> {
    bytes: &'a [u8],
    offset: usize,
}

fn validate_symlink_resolution(
    entries: &[TreeEntry],
    path: &[u8],
    target: &[u8],
    budget: &mut usize,
) -> io::Result<()> {
    let parent = path
        .iter()
        .rposition(|byte| *byte == b'/')
        .map(|slash| &path[..slash])
        .unwrap_or_default();
    let mut components: Vec<&[u8]> = Vec::new();
    let mut frames = Vec::new();
    let mut resolved = Vec::new();
    let mut resolved_len = 0;
    let mut steps = 0;
    let mut hops = 0;

    components
        .try_reserve(parent.len().min(MAX_SYMLINK_CHAIN_STEPS))
        .map_err(|_| io::Error::other("could not reserve symlink resolution components"))?;
    for component in parent
        .split(|byte| *byte == b'/')
        .filter(|part| !part.is_empty())
    {
        consume_symlink_resolution_step(&mut steps, budget)?;
        push_component(component, &mut components, &mut resolved_len)?;
    }
    frames
        .try_reserve(1)
        .map_err(|_| io::Error::other("could not reserve symlink resolution frames"))?;
    frames.push(ResolutionFrame {
        bytes: target,
        offset: 0,
    });

    while let Some(component) = next_resolution_component(&mut frames)? {
        consume_symlink_resolution_step(&mut steps, budget)?;
        if component == b".." {
            pop_component(&mut components, &mut resolved_len)?;
            continue;
        }
        push_component(component, &mut components, &mut resolved_len)?;
        if resolved_len > MAX_PATH_BYTES {
            continue;
        }
        let Some(link_target) =
            find_symlink_target(entries, &components, resolved_len, &mut resolved)?
        else {
            continue;
        };
        hops += 1;
        if hops > MAX_SYMLINK_CHAIN_HOPS {
            return Err(invalid_input("symlink chain exceeds its configured limit"));
        }
        pop_component(&mut components, &mut resolved_len)?;
        if frames.len() >= MAX_SYMLINK_CHAIN_STEPS {
            return Err(invalid_input(
                "symlink resolution has too many pending paths",
            ));
        }
        frames
            .try_reserve(1)
            .map_err(|_| io::Error::other("could not grow symlink resolution frames"))?;
        frames.push(ResolutionFrame {
            bytes: link_target,
            offset: 0,
        });
    }
    Ok(())
}

fn next_resolution_component<'a>(
    frames: &mut Vec<ResolutionFrame<'a>>,
) -> io::Result<Option<&'a [u8]>> {
    let Some(frame) = frames.last() else {
        return Ok(None);
    };
    let rest = frame
        .bytes
        .get(frame.offset..)
        .ok_or_else(|| invalid_input("symlink resolution frame offset is invalid"))?;
    let length = rest
        .iter()
        .position(|byte| *byte == b'/')
        .unwrap_or(rest.len());
    let component = &rest[..length];
    let next_offset = frame.offset.saturating_add(length).saturating_add(1);
    if next_offset >= frame.bytes.len() {
        frames.pop();
    } else if let Some(frame) = frames.last_mut() {
        frame.offset = next_offset;
    }
    Ok(Some(component))
}

fn find_symlink_target<'a>(
    entries: &'a [TreeEntry],
    components: &[&[u8]],
    resolved_len: usize,
    resolved: &mut Vec<u8>,
) -> io::Result<Option<&'a [u8]>> {
    resolved.clear();
    resolved
        .try_reserve(resolved_len)
        .map_err(|_| io::Error::other("could not reserve resolved symlink path"))?;
    for part in components {
        if !resolved.is_empty() {
            resolved.push(b'/');
        }
        resolved.extend_from_slice(part);
    }
    Ok(entries
        .binary_search_by(|entry| entry.path.as_slice().cmp(resolved))
        .ok()
        .and_then(|index| entries.get(index))
        .and_then(|entry| match &entry.kind {
            TreeEntryKind::Symlink { target } => Some(target.as_slice()),
            _ => None,
        }))
}

fn consume_symlink_resolution_step(steps: &mut usize, budget: &mut usize) -> io::Result<()> {
    *steps = steps
        .checked_add(1)
        .filter(|steps| *steps <= MAX_SYMLINK_CHAIN_STEPS)
        .ok_or_else(|| invalid_input("symlink resolution exceeds its configured work limit"))?;
    *budget = budget
        .checked_sub(1)
        .ok_or_else(|| invalid_input("tree symlink resolution exceeds its work limit"))?;
    Ok(())
}

fn push_component<'a>(
    component: &'a [u8],
    components: &mut Vec<&'a [u8]>,
    resolved_len: &mut usize,
) -> io::Result<()> {
    *resolved_len = resolved_len
        .checked_add(if components.is_empty() { 0 } else { 1 })
        .and_then(|length| length.checked_add(component.len()))
        .ok_or_else(|| invalid_input("symlink resolution path length overflow"))?;
    if components.len() >= MAX_SYMLINK_CHAIN_STEPS {
        return Err(invalid_input("symlink resolution has too many components"));
    }
    components
        .try_reserve(1)
        .map_err(|_| io::Error::other("could not grow symlink resolution components"))?;
    components.push(component);
    Ok(())
}

fn pop_component(components: &mut Vec<&[u8]>, resolved_len: &mut usize) -> io::Result<()> {
    let removed = components
        .pop()
        .ok_or_else(|| invalid_input("symlink target escapes the tree root"))?;
    *resolved_len = resolved_len
        .checked_sub(removed.len() + if components.is_empty() { 0 } else { 1 })
        .ok_or_else(|| invalid_input("symlink resolution path length underflow"))?;
    Ok(())
}

fn decode_digest(digest: &str) -> io::Result<[u8; 32]> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(invalid_input(
            "tree file reference must be a lowercase BLAKE3 digest",
        ));
    }
    let mut bytes = [0; 32];
    for (index, pair) in digest.as_bytes().chunks_exact(2).enumerate() {
        let high = hex_nibble(pair[0]).ok_or_else(|| invalid_input("invalid BLAKE3 digest"))?;
        let low = hex_nibble(pair[1]).ok_or_else(|| invalid_input("invalid BLAKE3 digest"))?;
        bytes[index] = (high << 4) | low;
    }
    Ok(bytes)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn entry_tag(kind: &TreeEntryKind) -> u8 {
    match kind {
        TreeEntryKind::File { .. } => 1,
        TreeEntryKind::Directory => 2,
        TreeEntryKind::Symlink { .. } => 3,
    }
}

fn append_length_prefixed(output: &mut Vec<u8>, value: &[u8]) -> io::Result<()> {
    let length = u32::try_from(value.len())
        .map_err(|_| invalid_input("tree field length is not representable"))?;
    append(output, &length.to_le_bytes())?;
    append(output, value)
}

fn append(output: &mut Vec<u8>, value: &[u8]) -> io::Result<()> {
    let length = output
        .len()
        .checked_add(value.len())
        .filter(|length| *length <= MAX_ARTIFACT_BYTES)
        .ok_or_else(|| invalid_input("canonical tree exceeds artifact size limit"))?;
    output
        .try_reserve(value.len())
        .map_err(|_| io::Error::other("could not reserve canonical tree buffer"))?;
    output.extend_from_slice(value);
    if output.len() != length {
        return Err(io::Error::other(
            "canonical tree length changed unexpectedly",
        ));
    }
    Ok(())
}

fn encode_digest(bytes: [u8; 32]) -> String {
    let mut encoded = String::with_capacity(64);
    for byte in bytes {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        encoded.push(char::from(HEX[usize::from(byte >> 4)]));
        encoded.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    encoded
}

struct Cursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl Cursor<'_> {
    fn take(&mut self, length: usize) -> io::Result<&[u8]> {
        let end = self
            .offset
            .checked_add(length)
            .ok_or_else(|| invalid_data("canonical tree offset overflow"))?;
        let value = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| invalid_data("canonical tree is truncated"))?;
        self.offset = end;
        Ok(value)
    }

    fn array<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        self.take(N)?
            .try_into()
            .map_err(|_| invalid_data("canonical tree field has wrong size"))
    }

    fn length_prefixed_bounded(&mut self, limit: usize) -> io::Result<&[u8]> {
        let length = usize::try_from(u32::from_le_bytes(self.array()?))
            .map_err(|_| invalid_data("tree field length is not representable"))?;
        if length > limit {
            return Err(invalid_data("tree field exceeds its configured size limit"));
        }
        self.take(length)
    }
}

fn invalid_data(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::{
        ArtifactStore, MAX_SYMLINK_CHAIN_HOPS, TREE_ENCODING_VERSION, TreeEntry, TreeEntryKind,
        encode,
    };
    use crate::artifacts::access::{ArtifactAccessScope, AuthorizedAccess, TrustedCallerScope};
    use ring::signature::KeyPair;
    use std::io;
    fn symlink_chain(link_count: usize) -> Vec<TreeEntry> {
        (0..link_count)
            .map(|index| {
                let target = if index + 1 < link_count {
                    format!("link-{:04}", index + 1).into_bytes()
                } else {
                    b"dangling-target".to_vec()
                };
                entry(
                    format!("link-{index:04}").as_bytes(),
                    TreeEntryKind::Symlink { target },
                )
            })
            .collect()
    }

    fn encode_unvalidated(entries: &[TreeEntry]) -> io::Result<Vec<u8>> {
        let mut bytes = b"SCARLETT-TREE\0\0\0".to_vec();
        bytes.extend_from_slice(&TREE_ENCODING_VERSION.to_le_bytes());
        bytes.extend_from_slice(
            &u64::try_from(entries.len())
                .map_err(|_| io::Error::other("test entry count overflow"))?
                .to_le_bytes(),
        );
        for entry in entries {
            super::append_length_prefixed(&mut bytes, &entry.path)?;
            bytes.push(super::entry_tag(&entry.kind));
            bytes.extend_from_slice(&entry.mode.to_le_bytes());
            match &entry.kind {
                TreeEntryKind::File { digest } => {
                    bytes.extend_from_slice(&super::decode_digest(digest)?);
                }
                TreeEntryKind::Directory => {}
                TreeEntryKind::Symlink { target } => {
                    super::append_length_prefixed(&mut bytes, target)?;
                }
            }
        }
        Ok(bytes)
    }

    fn entry(path: &[u8], kind: TreeEntryKind) -> TreeEntry {
        let mode = match &kind {
            TreeEntryKind::File { .. } => 0o644,
            TreeEntryKind::Directory => 0o755,
            TreeEntryKind::Symlink { .. } => 0o777,
        };
        TreeEntry {
            path: path.to_vec(),
            mode,
            kind,
        }
    }

    #[test]
    fn tree_bytes_follow_the_versioned_canonical_layout_and_store_identity() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
            .map_err(|_| io::Error::other("invalid test signing seed"))?;
        let store = ArtifactStore::initialize_with_trusted_caller_authority(
            directory.path(),
            private.public_key().as_ref(),
        )?;
        let file_bytes = b"tree child bytes";
        let child_digest = blake3::hash(file_bytes).to_hex().to_string();
        let scope = ArtifactAccessScope::new("tenant", "repository")?;
        let access = AuthorizedAccess::authorize(
            &TrustedCallerScope::from_verified_database_scope(scope.clone()),
            &scope,
        )?;
        store.put_scoped(&access, file_bytes)?;
        let entries = [entry(
            b"a",
            TreeEntryKind::File {
                digest: child_digest.clone(),
            },
        )];
        let mut expected = b"SCARLETT-TREE\0\0\0".to_vec();
        expected.extend_from_slice(&1_u16.to_le_bytes());
        expected.extend_from_slice(&1_u64.to_le_bytes());
        expected.extend_from_slice(&1_u32.to_le_bytes());
        expected.push(b'a');
        expected.push(1);
        expected.extend_from_slice(&0o644_u32.to_le_bytes());
        expected.extend_from_slice(blake3::hash(file_bytes).as_bytes());

        assert_eq!(TREE_ENCODING_VERSION, 1);
        assert_eq!(encode(&entries)?, expected);
        let digest = store.put_tree(&access, &entries)?;
        assert_eq!(digest, blake3::hash(&expected).to_hex().as_str());
        assert_eq!(store.get_tree_scoped(&digest, &access)?, entries);
        assert_eq!(store.get_scoped(&child_digest, &access)?, file_bytes);
        Ok(())
    }

    #[test]
    fn tree_ingest_rejects_missing_child_without_publishing_tree() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
            .map_err(|_| io::Error::other("invalid test signing seed"))?;
        let store = ArtifactStore::initialize_with_trusted_caller_authority(
            directory.path(),
            private.public_key().as_ref(),
        )?;
        let scope = ArtifactAccessScope::new("tenant", "repository")?;
        let access = AuthorizedAccess::authorize(
            &TrustedCallerScope::from_verified_database_scope(scope.clone()),
            &scope,
        )?;
        let entries = [entry(
            b"missing",
            TreeEntryKind::File {
                digest: "00".repeat(32),
            },
        )];
        assert_eq!(
            store
                .put_tree(&access, &entries)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::PermissionDenied),
        );
        let tree_digest = blake3::hash(&encode(&entries)?).to_hex().to_string();
        assert_eq!(
            store
                .get_scoped(&tree_digest, &access)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::PermissionDenied),
        );
        Ok(())
    }

    #[test]
    fn tree_ingest_rejects_cross_scope_child_without_publishing_tree() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
            .map_err(|_| io::Error::other("invalid test signing seed"))?;
        let store = ArtifactStore::initialize_with_trusted_caller_authority(
            directory.path(),
            private.public_key().as_ref(),
        )?;
        let source_scope = ArtifactAccessScope::new("tenant-a", "repository")?;
        let destination_scope = ArtifactAccessScope::new("tenant-b", "repository")?;
        let source_access = AuthorizedAccess::authorize(
            &TrustedCallerScope::from_verified_database_scope(source_scope.clone()),
            &source_scope,
        )?;
        let destination_access = AuthorizedAccess::authorize(
            &TrustedCallerScope::from_verified_database_scope(destination_scope.clone()),
            &destination_scope,
        )?;
        let child_digest = store.put_scoped(&source_access, b"private child")?;
        let tree = [entry(
            b"child",
            TreeEntryKind::File {
                digest: child_digest,
            },
        )];

        assert_eq!(
            store
                .put_tree(&destination_access, &tree)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::PermissionDenied),
        );
        Ok(())
    }

    #[test]
    fn rejects_ambiguous_paths_ordering_modes_references_and_escaping_links() {
        let cases = [
            vec![entry(b"../escape", TreeEntryKind::Directory)],
            vec![entry(b"a//b", TreeEntryKind::Directory)],
            vec![
                entry(b"a", TreeEntryKind::Directory),
                entry(b"a", TreeEntryKind::Directory),
            ],
            vec![
                entry(b"b", TreeEntryKind::Directory),
                entry(b"a", TreeEntryKind::Directory),
            ],
            vec![TreeEntry {
                path: b"a".to_vec(),
                mode: 0o100644,
                kind: TreeEntryKind::Directory,
            }],
            vec![TreeEntry {
                path: b"a".to_vec(),
                mode: 0o644,
                kind: TreeEntryKind::Directory,
            }],
            vec![TreeEntry {
                path: b"a".to_vec(),
                mode: 0o600,
                kind: TreeEntryKind::File {
                    digest: "00".repeat(32),
                },
            }],
            vec![entry(
                b"a",
                TreeEntryKind::File {
                    digest: "A0".repeat(32),
                },
            )],
            vec![entry(
                b"root/link",
                TreeEntryKind::Symlink {
                    target: b"../../outside".to_vec(),
                },
            )],
            vec![entry(
                b"link",
                TreeEntryKind::Symlink {
                    target: b"..".to_vec(),
                },
            )],
            vec![
                entry(b"dir", TreeEntryKind::Directory),
                entry(
                    b"dir/link",
                    TreeEntryKind::Symlink {
                        target: b"../../outside".to_vec(),
                    },
                ),
            ],
        ];
        for entries in cases {
            assert_eq!(
                encode(&entries).err().map(|error| error.kind()),
                Some(io::ErrorKind::InvalidInput)
            );
        }
    }

    #[test]
    fn rejects_noncanonical_serialized_trees() -> io::Result<()> {
        let valid = encode(&[entry(b"file", TreeEntryKind::Directory)])?;
        for bytes in [
            [&valid[..], &[0][..]].concat(),
            {
                let mut bytes = valid.clone();
                bytes[16..18].copy_from_slice(&2_u16.to_le_bytes());
                bytes
            },
            {
                let mut bytes = valid.clone();
                let tag_offset = 16 + 2 + 8 + 4 + b"file".len();
                bytes[tag_offset] = 9;
                bytes
            },
            {
                let mut bytes = valid.clone();
                let path_length_offset = 16 + 2 + 8;
                bytes[path_length_offset..path_length_offset + 4]
                    .copy_from_slice(&4097_u32.to_le_bytes());
                bytes
            },
            {
                let mut bytes = valid.clone();
                let mode_offset = 16 + 2 + 8 + 4 + b"file".len() + 1;
                bytes[mode_offset..mode_offset + 4].copy_from_slice(&0o644_u32.to_le_bytes());
                bytes
            },
        ] {
            assert_eq!(
                super::decode(&bytes).err().map(|error| error.kind()),
                Some(io::ErrorKind::InvalidData)
            );
        }
        Ok(())
    }

    #[test]
    fn tree_access_requires_matching_persisted_scope() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
            .map_err(|_| io::Error::other("invalid test signing seed"))?;
        let store = ArtifactStore::initialize_with_trusted_caller_authority(
            directory.path(),
            private.public_key().as_ref(),
        )?;
        let tree = [entry(b"file", TreeEntryKind::Directory)];
        let scope = ArtifactAccessScope::new("tenant-a", "repository-a")?;
        let other_scope = ArtifactAccessScope::new("tenant-b", "repository-a")?;
        let access = AuthorizedAccess::authorize(
            &TrustedCallerScope::from_verified_database_scope(scope.clone()),
            &scope,
        )?;
        let digest = store.put_tree(&access, &tree)?;
        assert_eq!(store.get_tree_scoped(&digest, &access)?, tree);
        let missing_digest = blake3::hash(b"not present").to_hex().to_string();
        assert_eq!(
            store
                .get_tree_scoped(&missing_digest, &access)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::PermissionDenied),
        );
        let malformed_digest = store.put_scoped(&access, b"not a canonical tree")?;
        assert_eq!(
            store
                .get_tree_scoped(&malformed_digest, &access)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData),
        );

        let other_access = AuthorizedAccess::authorize(
            &TrustedCallerScope::from_verified_database_scope(other_scope.clone()),
            &other_scope,
        )?;
        assert_eq!(
            store
                .get_tree_scoped(&digest, &other_access)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::PermissionDenied),
        );
        Ok(())
    }

    #[test]
    fn scoped_put_tree_is_readable_by_owner_and_denied_to_other_tenant() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let private = ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
            .map_err(|_| io::Error::other("invalid test signing seed"))?;
        let store = ArtifactStore::initialize_with_trusted_caller_authority(
            directory.path(),
            private.public_key().as_ref(),
        )?;
        let owner_scope = ArtifactAccessScope::new("tenant-a", "repository")?;
        let other_scope = ArtifactAccessScope::new("tenant-b", "repository")?;
        let owner_access = AuthorizedAccess::authorize(
            &TrustedCallerScope::from_verified_database_scope(owner_scope.clone()),
            &owner_scope,
        )?;
        let other_access = AuthorizedAccess::authorize(
            &TrustedCallerScope::from_verified_database_scope(other_scope.clone()),
            &other_scope,
        )?;

        let child_digest = store.put_scoped(&owner_access, b"private tree child")?;
        let tree = [entry(
            b"child",
            TreeEntryKind::File {
                digest: child_digest.clone(),
            },
        )];
        let tree_digest = store.put_tree(&owner_access, &tree)?;

        assert_eq!(store.get_tree_scoped(&tree_digest, &owner_access)?, tree);
        assert_eq!(
            store.get_scoped(&child_digest, &owner_access)?,
            b"private tree child"
        );
        for error in [
            store
                .get_tree_scoped(&tree_digest, &other_access)
                .map(|_| ()),
            store.get_scoped(&tree_digest, &other_access).map(|_| ()),
            store.get_scoped(&child_digest, &other_access).map(|_| ()),
        ]
        .into_iter()
        .map(Result::err)
        {
            assert_eq!(
                error.map(|error| error.kind()),
                Some(io::ErrorKind::PermissionDenied)
            );
        }
        Ok(())
    }

    #[test]
    fn decoder_rejects_duplicate_and_out_of_order_serialized_paths() -> io::Result<()> {
        let entries = [
            entry(b"a", TreeEntryKind::Directory),
            entry(b"b", TreeEntryKind::Directory),
        ];
        let encoded = encode(&entries)?;
        let first_path = 16 + 2 + 8 + 4;
        let second_path = first_path + 1 + 1 + 4 + 4;
        for second in [b'a', b'0'] {
            let mut mutated = encoded.clone();
            mutated[second_path] = second;
            assert_eq!(
                super::decode(&mutated).err().map(|error| error.kind()),
                Some(io::ErrorKind::InvalidData)
            );
        }
        Ok(())
    }

    #[test]
    fn nested_entries_require_explicit_directory_parents() {
        let missing = [entry(b"parent/child", TreeEntryKind::Directory)];
        let wrong_type = [
            entry(
                b"parent",
                TreeEntryKind::File {
                    digest: "00".repeat(32),
                },
            ),
            entry(b"parent/child", TreeEntryKind::Directory),
        ];
        assert_eq!(
            encode(&missing).err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        assert_eq!(
            encode(&wrong_type).err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
    }

    #[test]
    fn digest_text_has_one_canonical_lowercase_form() {
        let uppercase = [entry(
            b"a",
            TreeEntryKind::File {
                digest: "AB".repeat(32),
            },
        )];
        assert_eq!(
            encode(&uppercase).err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
    }

    #[test]
    fn accepts_internal_relative_symlink_and_empty_tree() -> io::Result<()> {
        let entries = [
            entry(b"dir", TreeEntryKind::Directory),
            entry(
                b"dir/link",
                TreeEntryKind::Symlink {
                    target: b"../file".to_vec(),
                },
            ),
            entry(b"file", TreeEntryKind::Directory),
        ];
        let encoded = encode(&entries)?;
        assert!(encoded.starts_with(b"SCARLETT-TREE\0\0\0"));
        assert_eq!(super::decode(&encoded)?, entries);
        assert_eq!(encode(&[])?.len(), 26);
        Ok(())
    }

    #[test]
    fn symlink_chains_stay_inside_root_and_cycles_are_bounded() -> io::Result<()> {
        let safe = [
            entry(
                b"a",
                TreeEntryKind::Symlink {
                    target: b"dir/mid".to_vec(),
                },
            ),
            entry(
                b"dangling",
                TreeEntryKind::Symlink {
                    target: b"missing/child".to_vec(),
                },
            ),
            entry(b"dir", TreeEntryKind::Directory),
            entry(
                b"dir/mid",
                TreeEntryKind::Symlink {
                    target: b"target".to_vec(),
                },
            ),
            entry(b"dir/target", TreeEntryKind::Directory),
        ];
        assert_eq!(super::decode(&encode(&safe)?)?, safe);

        let escaping_chain = [
            entry(b"a", TreeEntryKind::Directory),
            entry(b"a/b", TreeEntryKind::Directory),
            entry(
                b"a/b/up",
                TreeEntryKind::Symlink {
                    target: b"../..".to_vec(),
                },
            ),
            entry(
                b"outer",
                TreeEntryKind::Symlink {
                    target: b"a/b/up/..".to_vec(),
                },
            ),
        ];
        assert_eq!(
            encode(&escaping_chain).err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidInput),
        );

        let cycle = [
            entry(
                b"a",
                TreeEntryKind::Symlink {
                    target: b"b".to_vec(),
                },
            ),
            entry(
                b"b",
                TreeEntryKind::Symlink {
                    target: b"a".to_vec(),
                },
            ),
        ];
        assert_eq!(
            encode(&cycle).err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidInput),
        );
        Ok(())
    }

    #[test]
    fn symlink_chain_limit_is_enforced_on_encode_and_decode() -> io::Result<()> {
        let at_limit = symlink_chain(MAX_SYMLINK_CHAIN_HOPS + 1);
        let encoded = encode(&at_limit)?;
        assert_eq!(super::decode(&encoded)?, at_limit);

        let over_limit = symlink_chain(MAX_SYMLINK_CHAIN_HOPS + 2);
        assert_eq!(
            encode(&over_limit).err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidInput),
        );
        assert_eq!(
            super::decode(&encode_unvalidated(&over_limit)?)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData),
        );
        Ok(())
    }

    #[test]
    fn decoder_rejects_symlink_cycles() -> io::Result<()> {
        let cycle = [
            entry(
                b"a",
                TreeEntryKind::Symlink {
                    target: b"b".to_vec(),
                },
            ),
            entry(
                b"b",
                TreeEntryKind::Symlink {
                    target: b"a".to_vec(),
                },
            ),
        ];
        assert_eq!(
            super::decode(&encode_unvalidated(&cycle)?)
                .err()
                .map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData),
        );
        Ok(())
    }

    #[test]
    fn decoder_rejects_symlink_chain_that_escapes_root() -> io::Result<()> {
        let entries = [
            entry(b"a", TreeEntryKind::Directory),
            entry(b"a/b", TreeEntryKind::Directory),
            entry(
                b"a/b/up",
                TreeEntryKind::Symlink {
                    target: b"../..".to_vec(),
                },
            ),
            entry(
                b"outer",
                TreeEntryKind::Symlink {
                    target: b"a/b/up/..".to_vec(),
                },
            ),
        ];
        let bytes = encode_unvalidated(&entries)?;
        assert_eq!(
            super::decode(&bytes).err().map(|error| error.kind()),
            Some(io::ErrorKind::InvalidData),
        );
        Ok(())
    }
}
