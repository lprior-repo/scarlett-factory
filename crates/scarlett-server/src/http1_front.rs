use std::time::Duration;

pub(crate) const HEADERS_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) const MAX_HEAD_BYTES: usize = 16_408;

pub(crate) const BAD_REQUEST: &[u8] = b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n";
pub(crate) const HEADER_OVERFLOW: &[u8] =
    b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n\r\n";
pub(crate) const REQUEST_TIMEOUT: &[u8] =
    b"HTTP/1.1 408 Request Timeout\r\nConnection: close\r\n\r\n";

const METHODS: &[&[u8]] = &[
    b"ACL",
    b"BIND",
    b"CHECKOUT",
    b"CONNECT",
    b"COPY",
    b"DELETE",
    b"GET",
    b"HEAD",
    b"LINK",
    b"LOCK",
    b"M-SEARCH",
    b"MERGE",
    b"MKACTIVITY",
    b"MKCALENDAR",
    b"MKCOL",
    b"MOVE",
    b"NOTIFY",
    b"OPTIONS",
    b"PATCH",
    b"POST",
    b"PROPFIND",
    b"PROPPATCH",
    b"PURGE",
    b"PUT",
    b"QUERY",
    b"REBIND",
    b"REPORT",
    b"SEARCH",
    b"SOURCE",
    b"SUBSCRIBE",
    b"TRACE",
    b"UNBIND",
    b"UNLINK",
    b"UNLOCK",
    b"UNSUBSCRIBE",
];

pub(crate) enum Verdict {
    Incomplete,
    Accept(Vec<u8>),
    Reject(&'static [u8]),
}

pub(crate) fn inspect(buffered: &[u8]) -> Verdict {
    let mut position = skip_leading_crlf(buffered);
    let mut request_line: Option<RequestLine<'_>> = None;
    let mut kept_headers: Vec<&[u8]> = Vec::new();
    let mut content_length_seen = false;
    let mut transfer_encoding_seen = false;
    loop {
        let line = match next_line(buffered, position) {
            Ok(Some(line)) => line,
            Ok(None) if buffered.len() >= MAX_HEAD_BYTES => {
                return Verdict::Reject(HEADER_OVERFLOW);
            }
            Ok(None) => return Verdict::Incomplete,
            Err(()) => return Verdict::Reject(BAD_REQUEST),
        };
        position = line.end;
        if line.content.is_empty() {
            if line.end > MAX_HEAD_BYTES {
                return Verdict::Reject(HEADER_OVERFLOW);
            }
            break;
        }
        if line.end + 2 > MAX_HEAD_BYTES {
            return Verdict::Reject(HEADER_OVERFLOW);
        }
        if request_line.is_none() {
            let Some(parsed) = parse_request_line(line.content) else {
                return Verdict::Reject(BAD_REQUEST);
            };
            request_line = Some(parsed);
            continue;
        }

        let Some(header) = parse_header(line.content) else {
            return Verdict::Reject(BAD_REQUEST);
        };
        if header.name.eq_ignore_ascii_case(b"content-length") {
            if content_length_seen || !is_digits(header.value) {
                return Verdict::Reject(BAD_REQUEST);
            }
            content_length_seen = true;
        } else if header.name.eq_ignore_ascii_case(b"transfer-encoding") {
            transfer_encoding_seen = true;
            if !ends_with_chunked(header.value) {
                continue;
            }
        }
        kept_headers.push(line.content);
    }
    let Some(request_line) = request_line else {
        return Verdict::Reject(BAD_REQUEST);
    };
    if content_length_seen && transfer_encoding_seen {
        return Verdict::Reject(BAD_REQUEST);
    }
    let Some(rest) = buffered.get(position..) else {
        return Verdict::Incomplete;
    };
    Verdict::Accept(rewrite_head(request_line, &kept_headers, rest))
}

struct Line<'a> {
    content: &'a [u8],
    end: usize,
}

fn skip_leading_crlf(buffered: &[u8]) -> usize {
    let mut position = 0;
    while buffered.get(position..position + 2) == Some(b"\r\n") {
        position += 2;
    }
    position
}

fn next_line(buffered: &[u8], from: usize) -> Result<Option<Line<'_>>, ()> {
    let Some(rest) = buffered.get(from..) else {
        return Ok(None);
    };
    let Some(offset) = rest.iter().position(|byte| matches!(byte, b'\r' | b'\n')) else {
        return Ok(None);
    };
    match (rest[offset], rest.get(offset + 1)) {
        (b'\r', Some(b'\n')) => Ok(Some(Line {
            content: &rest[..offset],
            end: from + offset + 2,
        })),
        (b'\r', None) => Ok(None),
        _ => Err(()),
    }
}

struct RequestLine<'a> {
    method: &'a [u8],
    target: &'a [u8],
    version: Version,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Version {
    Http10,
    Http11,
    Closing,
}

fn parse_request_line(line: &[u8]) -> Option<RequestLine<'_>> {
    let mut parts = line.split(|byte| *byte == b' ');
    let method = parts.next()?;
    let target = parts.next()?;
    let version = parts.next();
    if parts.next().is_some()
        || !METHODS.contains(&method)
        || target.is_empty()
        || !target.iter().all(|byte| (0x21..=0x7e).contains(byte))
    {
        return None;
    }
    let version = match version {
        None | Some(b"HTTP/2.0") => Version::Closing,
        Some(b"HTTP/1.0") => Version::Http10,
        Some(b"HTTP/1.1") => Version::Http11,
        Some(_) => return None,
    };
    Some(RequestLine {
        method,
        target,
        version,
    })
}

struct Header<'a> {
    name: &'a [u8],
    value: &'a [u8],
}

fn parse_header(line: &[u8]) -> Option<Header<'_>> {
    if matches!(line.first(), Some(b' ' | b'\t')) {
        return None;
    }
    let colon = line.iter().position(|byte| *byte == b':')?;
    let name = line.get(..colon)?;
    if name.is_empty() || !name.iter().all(|byte| is_token_byte(*byte)) {
        return None;
    }
    let value = trim_ows(line.get(colon + 1..)?);
    let controls_free = value
        .iter()
        .all(|byte| *byte == b'\t' || (*byte >= 0x20 && *byte != 0x7f));
    controls_free.then_some(Header { name, value })
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn trim_ows(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|byte| !matches!(byte, b' ' | b'\t'))
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|byte| !matches!(byte, b' ' | b'\t'))
        .map_or(start, |last| last + 1);
    &bytes[start..end]
}

fn is_digits(value: &[u8]) -> bool {
    !value.is_empty() && value.iter().all(u8::is_ascii_digit)
}

fn ends_with_chunked(value: &[u8]) -> bool {
    value
        .rsplit(|byte| *byte == b',')
        .next()
        .is_some_and(|coding| trim_ows(coding).eq_ignore_ascii_case(b"chunked"))
}

fn rewrite_head(request_line: RequestLine<'_>, headers: &[&[u8]], rest: &[u8]) -> Vec<u8> {
    let version = match request_line.version {
        Version::Http10 => b"HTTP/1.0".as_slice(),
        Version::Http11 => b"HTTP/1.1".as_slice(),
        Version::Closing => b"HTTP/1.0".as_slice(),
    };
    let header_len = request_line.method.len()
        + 1
        + request_line.target.len()
        + 1
        + version.len()
        + 2
        + headers.iter().map(|header| header.len() + 2).sum::<usize>()
        + 2;
    let mut head = Vec::with_capacity(header_len + rest.len());
    head.extend_from_slice(request_line.method);
    head.push(b' ');
    head.extend_from_slice(request_line.target);
    head.push(b' ');
    head.extend_from_slice(version);
    head.extend_from_slice(b"\r\n");
    for header in headers {
        head.extend_from_slice(header);
        head.extend_from_slice(b"\r\n");
    }
    head.extend_from_slice(b"\r\n");
    head.extend_from_slice(rest);
    head
}

#[cfg(test)]
mod tests {
    use super::{Verdict, inspect};

    #[test]
    fn rewrite_preserves_kept_header_bytes_and_body_remainder() {
        let input = b"\r\nPOST /path HTTP/2.0\r\nX-Custom:\t value \t\r\nTransfer-Encoding: gzip\r\nTransfer-Encoding: gzip, chunked\r\n\r\nbody\0bytes";
        let Verdict::Accept(rewritten) = inspect(input) else {
            panic!("valid request should be accepted");
        };
        assert_eq!(
            rewritten,
            b"POST /path HTTP/1.0\r\nX-Custom:\t value \t\r\nTransfer-Encoding: gzip, chunked\r\n\r\nbody\0bytes"
        );
    }
}
