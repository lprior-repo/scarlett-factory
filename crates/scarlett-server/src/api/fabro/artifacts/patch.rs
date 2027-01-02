use std::borrow::Cow;
use std::sync::LazyLock;

use globset::{Glob, GlobSet, GlobSetBuilder};

use super::files::ChangeKind;

const BASENAME_GLOBS: &[&str] = &[
    ".env",
    ".env.*",
    "*.pem",
    "id_rsa",
    "id_rsa.*",
    "id_ed25519",
    "id_ed25519.*",
    "*.p12",
    "*.keystore",
    "*.key",
];
const PATH_GLOBS: &[&str] = &["**/.aws/credentials", "**/.git/config", "**/.ssh/**"];

static BASENAMES: LazyLock<Option<GlobSet>> = LazyLock::new(|| glob_set(BASENAME_GLOBS));
static PATHS: LazyLock<Option<GlobSet>> = LazyLock::new(|| glob_set(PATH_GLOBS));

fn glob_set(patterns: &[&str]) -> Option<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        builder.add(Glob::new(pattern).ok()?);
    }
    builder.build().ok()
}

pub(super) fn is_sensitive(path: &str) -> bool {
    let normalized = path.replace('\\', "/").to_ascii_lowercase();
    let mut path = normalized.as_str();
    while let Some(rest) = path
        .strip_prefix("./")
        .or_else(|| path.strip_prefix("../"))
        .or_else(|| path.strip_prefix('/'))
    {
        path = rest;
    }
    if path.is_empty() {
        return true;
    }
    let basename = path.rsplit_once('/').map_or(path, |(_, name)| name);
    let matches =
        |set: &Option<GlobSet>, value: &str| set.as_ref().is_none_or(|set| set.is_match(value));
    matches(&BASENAMES, basename) || matches(&PATHS, path)
}

#[derive(Debug)]
pub(super) struct PatchEntry<'a> {
    pub old_name: String,
    pub new_name: String,
    pub kind: ChangeKind,
    pub binary: bool,
    pub additions: u64,
    pub deletions: u64,
    pub text: Option<&'a str>,
}

impl PatchEntry<'_> {
    pub(super) fn sensitive(&self) -> bool {
        let mut names = [&self.old_name, &self.new_name]
            .into_iter()
            .filter(|name| !name.is_empty())
            .peekable();
        names.peek().is_none() || names.any(|name| is_sensitive(name))
    }
}

pub(super) fn split_sections(patch: &str) -> Vec<&str> {
    let mut starts = Vec::new();
    let mut offset = 0;
    for line in patch.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            starts.push(offset);
        }
        offset += line.len();
    }
    let ends = starts.iter().skip(1).copied().chain([patch.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|(start, end)| &patch[*start..end])
        .collect()
}

pub(super) fn parse_section(text: &str) -> PatchEntry<'_> {
    let hunks = text.find("\n@@ ").map_or(text.len(), |index| index + 1);
    let (head, hunks) = text.split_at(hunks);
    let mut lines = head.lines();
    let header = lines
        .next()
        .and_then(|line| line.strip_prefix("diff --git "))
        .unwrap_or_default();
    let (mut old_name, mut new_name) = header_names(header);
    let (mut added, mut deleted, mut binary) = (false, false, false);
    let (mut renamed_from, mut renamed_to) = (false, false);
    let (mut symlink, mut submodule) = (false, false);
    for line in lines {
        symlink |= mode_line(line, "120000");
        submodule |= mode_line(line, "160000");
        added |= line.starts_with("new file mode ");
        deleted |= line.starts_with("deleted file mode ");
        binary |= line == "GIT binary patch"
            || line.starts_with("Binary files ") && line.ends_with(" differ");
        if let Some(name) = line.strip_prefix("rename from ") {
            old_name = unquote(name).into_owned();
            renamed_from = true;
        } else if let Some(name) = line.strip_prefix("rename to ") {
            new_name = unquote(name).into_owned();
            renamed_to = true;
        } else if let Some(name) = line
            .strip_prefix("--- ")
            .and_then(|name| marker(name, "a/"))
        {
            old_name = name;
        } else if let Some(name) = line
            .strip_prefix("+++ ")
            .and_then(|name| marker(name, "b/"))
        {
            new_name = name;
        }
    }
    if added {
        old_name.clear();
    }
    if deleted {
        new_name.clear();
    }
    let kind = if symlink {
        ChangeKind::Symlink
    } else if submodule {
        ChangeKind::Submodule
    } else if added {
        ChangeKind::Added
    } else if deleted {
        ChangeKind::Deleted
    } else if renamed_from && renamed_to {
        ChangeKind::Renamed
    } else {
        ChangeKind::Modified
    };
    let count = |sign: char| {
        let lines = hunks.lines().filter(|line| line.starts_with(sign)).count();
        u64::try_from(lines).unwrap_or(u64::MAX)
    };
    PatchEntry {
        old_name,
        new_name,
        kind,
        binary,
        additions: count('+'),
        deletions: count('-'),
        text: Some(text),
    }
}

fn mode_line(line: &str, mode: &str) -> bool {
    [
        "new file mode ",
        "deleted file mode ",
        "old mode ",
        "new mode ",
    ]
    .iter()
    .any(|prefix| line.strip_prefix(prefix) == Some(mode))
        || line
            .strip_prefix("index ")
            .and_then(|rest| rest.split_once(' '))
            .is_some_and(|(_, found)| found == mode)
}

fn marker(name: &str, side: &str) -> Option<String> {
    let name = unquote(name.strip_suffix('\t').unwrap_or(name));
    (name != "/dev/null").then(|| name.strip_prefix(side).unwrap_or(&name).to_owned())
}

fn header_names(header: &str) -> (String, String) {
    let split = if header.starts_with('"') {
        quoted_end(header).map(|end| (&header[..end], header[end..].trim_start()))
    } else if header.ends_with('"') {
        header
            .split_once(" \"")
            .map(|(old, _)| (old, &header[old.len() + 1..]))
    } else {
        header
            .match_indices(" b/")
            .map(|(index, _)| (&header[..index], &header[index + 1..]))
            .find(|(old, new)| old.strip_prefix("a/") == new.strip_prefix("b/"))
            .or_else(|| {
                header
                    .rfind(" b/")
                    .map(|index| (&header[..index], &header[index + 1..]))
            })
    };
    let Some((old, new)) = split else {
        return (String::new(), String::new());
    };
    let (old, new) = (unquote(old), unquote(new));
    (
        old.strip_prefix("a/").unwrap_or(&old).to_owned(),
        new.strip_prefix("b/").unwrap_or(&new).to_owned(),
    )
}

fn quoted_end(value: &str) -> Option<usize> {
    let mut escaped = false;
    for (index, character) in value.char_indices().skip(1) {
        match character {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return Some(index + 1),
            _ => {}
        }
    }
    None
}

fn unquote(value: &str) -> Cow<'_, str> {
    let Some(inner) = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
    else {
        return Cow::Borrowed(value);
    };
    let mut output = Vec::with_capacity(inner.len());
    let mut bytes = inner.bytes().peekable();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            output.push(byte);
            continue;
        }
        match bytes.next() {
            Some(b'a') => output.push(7),
            Some(b'b') => output.push(8),
            Some(b't') => output.push(b'\t'),
            Some(b'n') => output.push(b'\n'),
            Some(b'v') => output.push(11),
            Some(b'f') => output.push(12),
            Some(b'r') => output.push(b'\r'),
            Some(digit @ b'0'..=b'7') => {
                let mut code = digit - b'0';
                for _ in 0..2 {
                    if let Some(next) = bytes.next_if(|next| matches!(next, b'0'..=b'7')) {
                        code = code.wrapping_mul(8).wrapping_add(next - b'0');
                    }
                }
                output.push(code);
            }
            Some(other) => output.push(other),
            None => output.push(b'\\'),
        }
    }
    Cow::Owned(String::from_utf8_lossy(&output).into_owned())
}
