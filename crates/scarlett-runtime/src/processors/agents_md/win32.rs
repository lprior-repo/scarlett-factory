fn split(path: &str) -> (&str, bool, &str) {
    if let Some(rest) = path.strip_prefix("\\\\") {
        let mut parts = rest.splitn(3, '\\');
        if let (Some(server), Some(share)) = (parts.next(), parts.next())
            && !server.is_empty()
            && !share.is_empty()
        {
            let device_len = 2 + server.len() + 1 + share.len();
            return match (path.get(..device_len), path.get(device_len..)) {
                (Some(device), Some(tail)) => (device, true, tail),
                _ => ("", true, path),
            };
        }
        return ("", true, path);
    }
    if let [first, b':', ..] = path.as_bytes()
        && first.is_ascii_alphabetic()
    {
        return match (path.get(..2), path.get(2..)) {
            (Some(device), Some(tail)) => (device, tail.starts_with('\\'), tail),
            _ => ("", path.starts_with('\\'), path),
        };
    }
    ("", path.starts_with('\\'), path)
}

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

pub fn join(base: &str, child: &str) -> String {
    normalize(&format!("{base}\\{child}"))
}

pub fn resolve(base: &str, rel: &str) -> String {
    let mut joined = normalize(&format!("{base}\\{rel}"));
    let (_, _, rest) = split(&joined);
    if joined.ends_with('\\') && !rest.is_empty() {
        let len = joined.trim_end_matches('\\').len();
        joined.truncate(len);
    }
    joined
}

pub fn dirname(path: &str) -> String {
    let normalized = normalize(path);
    let (device, absolute, _) = split(&normalized);
    let root_len = device.len() + usize::from(absolute);
    let Some(body) = normalized.get(root_len..) else {
        return ".".to_owned();
    };
    let trimmed = body.trim_end_matches('\\');
    let cut = match trimmed.rfind('\\') {
        Some(index) if !trimmed.is_empty() => root_len + index,
        _ => root_len,
    };
    match normalized.get(..cut) {
        Some(prefix) if cut > 0 => prefix.to_owned(),
        _ => ".".to_owned(),
    }
}

pub fn to_posix(path: &str) -> String {
    path.replace('\\', "/")
}
