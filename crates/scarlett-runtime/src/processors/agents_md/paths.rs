use super::posix;
use super::win32;

pub fn uses_windows_semantics(path: &str) -> bool {
    let drive = match path.as_bytes() {
        [first, b':', separator, ..] => {
            first.is_ascii_alphabetic() && (*separator == b'/' || *separator == b'\\')
        }
        _ => false,
    };
    drive || path.starts_with("//") || path.starts_with("\\\\")
}

pub fn to_absolute(candidate: &str, base: Option<&str>, cwd: &str) -> String {
    let base = base.filter(|b| !b.is_empty());
    if uses_windows_semantics(candidate) {
        return win32::to_posix(&win32::normalize(candidate));
    }
    if let Some(base) = base
        && !candidate.starts_with('/')
        && uses_windows_semantics(base)
    {
        return win32::to_posix(&win32::resolve(base, candidate));
    }
    if candidate.starts_with('/') {
        return posix::normalize(candidate);
    }
    let base = match base {
        Some(base) => base,
        None => cwd,
    };
    posix::normalize(&posix::resolve(base, candidate, cwd))
}

pub fn dirname(path: &str) -> String {
    if uses_windows_semantics(path) {
        win32::to_posix(&win32::dirname(path))
    } else {
        posix::dirname(path)
    }
}

pub fn join(base: &str, child: &str) -> String {
    if uses_windows_semantics(base) {
        win32::to_posix(&win32::join(base, child))
    } else {
        posix::join(base, child)
    }
}

pub fn is_within_root(candidate: &str, root: &str) -> bool {
    use std::borrow::Cow;
    let windows = uses_windows_semantics(root);
    fn fold(path: &str, windows: bool) -> Cow<'_, str> {
        let trimmed = path.trim_end_matches('/');
        if windows {
            Cow::Owned(trimmed.to_ascii_lowercase())
        } else {
            Cow::Borrowed(trimmed)
        }
    }
    let candidate = fold(candidate, windows);
    let root = fold(root, windows);
    let root: &str = &root;
    let candidate: &str = &candidate;
    if root.is_empty() {
        return true;
    }
    candidate == root
        || candidate
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
}
