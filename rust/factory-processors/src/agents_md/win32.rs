//! The `node:path` `win32` functions the AGENTS.md injector uses for drive-letter (`C:/…`) and
//! UNC (`//server/share`) paths. Internally backslash-separated; callers convert back to `/`.

/// Splits a backslash path into its device (`C:` or `\\server\share`), whether it is rooted,
/// and the remainder.
fn split(path: &str) -> (&str, bool, &str) {
    let bytes = path.as_bytes();
    if let Some(rest) = path.strip_prefix("\\\\") {
        let mut parts = rest.splitn(3, '\\');
        if let (Some(server), Some(share)) = (parts.next(), parts.next())
            && !server.is_empty()
            && !share.is_empty()
        {
            let device_len = 2 + server.len() + 1 + share.len();
            return (&path[..device_len], true, &path[device_len..]);
        }
        return ("", true, path);
    }
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return (&path[..2], path[2..].starts_with('\\'), &path[2..]);
    }
    ("", path.starts_with('\\'), path)
}

/// `win32.normalize`, returning backslashes. Keeps a trailing separator on a non-empty body.
pub fn normalize(path: &str) -> String {
    let converted = path.replace('/', "\\");
    let (device, absolute, rest) = split(&converted);
    let trailing = converted.ends_with('\\');
    let body = normalize_body(rest, !absolute);
    let mut out = device.to_owned();
    if absolute {
        out.push('\\');
    }
    if !body.is_empty() {
        out.push_str(&body);
        if trailing {
            out.push('\\');
        }
    }
    if out.is_empty() { ".".to_owned() } else { out }
}

/// Segment normalization with `\` separators; `..` past a rooted start is dropped.
fn normalize_body(rest: &str, allow_above_root: bool) -> String {
    let mut stack: Vec<&str> = Vec::new();
    for segment in rest.split('\\') {
        match segment {
            "" | "." => {}
            ".." => {
                if matches!(stack.last(), Some(last) if *last != "..") {
                    stack.pop();
                } else if allow_above_root {
                    stack.push("..");
                }
            }
            other => stack.push(other),
        }
    }
    stack.join("\\")
}

/// `win32.join(base, child)`.
pub fn join(base: &str, child: &str) -> String {
    normalize(&format!("{base}\\{child}"))
}

/// `win32.resolve(base, rel)` for an absolute `base` and a relative `rel`.
pub fn resolve(base: &str, rel: &str) -> String {
    let joined = normalize(&format!("{base}\\{rel}"));
    let (_, _, rest) = split(&joined);
    if joined.ends_with('\\') && !rest.is_empty() {
        joined.trim_end_matches('\\').to_owned()
    } else {
        joined
    }
}

/// `win32.dirname`: keeps the device and root, and returns the root for a root.
pub fn dirname(path: &str) -> String {
    let normalized = normalize(path);
    let (device, absolute, _) = split(&normalized);
    let root_len = device.len() + usize::from(absolute);
    let body = &normalized[root_len..];
    let trimmed = body.trim_end_matches('\\');
    let cut = match trimmed.rfind('\\') {
        Some(index) if !trimmed.is_empty() => root_len + index,
        _ => root_len,
    };
    if cut == 0 {
        ".".to_owned()
    } else {
        normalized[..cut].to_owned()
    }
}

/// Converts a backslash path to the forward-slash form the injector reports.
pub fn to_posix(path: &str) -> String {
    path.replace('\\', "/")
}
