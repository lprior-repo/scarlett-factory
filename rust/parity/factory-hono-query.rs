use std::borrow::Cow;

pub(super) fn pairs(raw: Option<&str>) -> Vec<(Cow<'_, str>, Cow<'_, str>)> {
    raw.unwrap_or_default()
        .split('&')
        .filter_map(|part| {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            let key = decode(key);
            (!key.is_empty()).then(|| (key, decode(value)))
        })
        .collect()
}

fn decode(raw: &str) -> Cow<'_, str> {
    let plus = if raw.contains('+') {
        Cow::Owned(raw.replace('+', " "))
    } else {
        Cow::Borrowed(raw)
    };
    if !plus.contains('%') {
        return plus;
    }
    let text = plus.as_ref();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let run = escape_run_len(rest.as_bytes());
        if run == 0 {
            out.push('%');
            rest = &rest[1..];
            continue;
        }
        let (escaped, tail) = rest.split_at(run);
        match decode_run(escaped) {
            Some(decoded) => out.push_str(&decoded),
            None => out.push_str(escaped),
        }
        rest = tail;
    }
    out.push_str(rest);
    Cow::Owned(out)
}

fn escape_run_len(bytes: &[u8]) -> usize {
    let mut len = 0;
    while let [b'%', high, low, ..] = bytes.get(len..).unwrap_or_default()
        && high.is_ascii_hexdigit()
        && low.is_ascii_hexdigit()
    {
        len += 3;
    }
    len
}

fn decode_run(escaped: &str) -> Option<String> {
    let bytes = escaped
        .as_bytes()
        .chunks_exact(3)
        .map(|escape| u8::from_str_radix(std::str::from_utf8(&escape[1..]).ok()?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
}
