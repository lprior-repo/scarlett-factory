use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::error::{BenchError, Result};

const READ_CHUNK_BYTES: usize = 8 * 1024;

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn text(&self) -> Result<&str> {
        std::str::from_utf8(&self.body).map_err(|_| http("response body is not UTF-8"))
    }

    pub fn json(&self) -> Result<serde_json::Value> {
        Ok(serde_json::from_slice(&self.body)?)
    }

    pub fn expect(&self, status: u16) -> Result<()> {
        if self.status == status {
            Ok(())
        } else {
            Err(http(&format!(
                "expected status {status}, got {} with body {}",
                self.status,
                String::from_utf8_lossy(&self.body)
            )))
        }
    }
}

pub struct Client {
    stream: TcpStream,
    port: u16,
    buffer: Vec<u8>,
}

pub fn http(message: &str) -> BenchError {
    BenchError::Http(String::from(message))
}

fn header_end(buffer: &[u8]) -> Option<usize> {
    buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
}

fn line_end(buffer: &[u8], from: usize) -> Option<usize> {
    buffer
        .get(from..)?
        .windows(2)
        .position(|window| window == b"\r\n")
        .map(|index| index + from)
}

struct Head {
    status: u16,
    headers: Vec<(String, String)>,
    length: Option<usize>,
    chunked: bool,
}

fn parse_head(bytes: &[u8]) -> Result<Head> {
    let text = std::str::from_utf8(bytes).map_err(|_| http("response head is not UTF-8"))?;
    let mut lines = text.split("\r\n");
    let status_line = lines.next().ok_or_else(|| http("response has no status line"))?;
    let mut parts = status_line.split_whitespace();
    let version = parts.next().ok_or_else(|| http("status line has no version"))?;
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(http("response is not HTTP/1.x"));
    }
    let status = parts
        .next()
        .ok_or_else(|| http("status line has no status"))?
        .parse::<u16>()
        .map_err(|_| http("status is not a number"))?;
    let mut headers = Vec::new();
    let mut length = None;
    let mut chunked = false;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| http("response header has no colon"))?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(
                value
                    .parse()
                    .map_err(|_| http("content-length is not a number"))?,
            );
        }
        if name.eq_ignore_ascii_case("transfer-encoding")
            && value
                .split(',')
                .any(|coding| coding.trim().eq_ignore_ascii_case("chunked"))
        {
            chunked = true;
        }
        headers.push((name.trim().to_string(), value.to_string()));
    }
    Ok(Head {
        status,
        headers,
        length,
        chunked,
    })
}

fn decode_chunked(raw: &[u8]) -> Result<Option<(Vec<u8>, usize)>> {
    let mut body = Vec::new();
    let mut position = 0_usize;
    loop {
        let Some(end) = line_end(raw, position) else {
            return Ok(None);
        };
        let line = std::str::from_utf8(&raw[position..end])
            .map_err(|_| http("chunk size line is not UTF-8"))?;
        let size = usize::from_str_radix(
            line.split(';').next().unwrap_or(line).trim(),
            16,
        )
        .map_err(|_| http("chunk size is not hexadecimal"))?;
        position = end + 2;
        if size == 0 {
            loop {
                let Some(end) = line_end(raw, position) else {
                    return Ok(None);
                };
                if end == position {
                    return Ok(Some((body, end + 2)));
                }
                position = end + 2;
            }
        }
        let Some(data_end) = position.checked_add(size) else {
            return Err(http("chunk length overflows"));
        };
        let Some(chunk_end) = data_end.checked_add(2) else {
            return Err(http("chunk length overflows"));
        };
        if raw.len() < chunk_end {
            return Ok(None);
        }
        if &raw[data_end..chunk_end] != b"\r\n" {
            return Err(http("chunk is not terminated by CRLF"));
        }
        body.extend_from_slice(&raw[position..data_end]);
        position = chunk_end;
    }
}

impl Client {
    pub async fn connect(port: u16) -> Result<Self> {
        let stream = TcpStream::connect(("127.0.0.1", port)).await?;
        stream.set_nodelay(true)?;
        Ok(Self {
            stream,
            port,
            buffer: Vec::with_capacity(READ_CHUNK_BYTES),
        })
    }

    pub async fn reconnect(&mut self) -> Result<()> {
        self.stream = TcpStream::connect(("127.0.0.1", self.port)).await?;
        self.stream.set_nodelay(true)?;
        self.buffer.clear();
        Ok(())
    }

    pub async fn get(&mut self, target: &str, headers: &[(&str, &str)], limit: usize) -> Result<Response> {
        self.request("GET", target, headers, &[], limit).await
    }

    pub async fn send(
        &mut self,
        method: &str,
        target: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        limit: usize,
    ) -> Result<Response> {
        self.request(method, target, headers, body, limit).await
    }

    pub async fn request(
        &mut self,
        method: &str,
        target: &str,
        headers: &[(&str, &str)],
        body: &[u8],
        limit: usize,
    ) -> Result<Response> {
        if target.bytes().any(|byte| byte <= b' ' || byte == 0x7f) {
            return Err(http("request target contains a control character"));
        }
        let mut head = format!(
            "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: keep-alive\r\nContent-Length: {}\r\n",
            self.port,
            body.len()
        );
        for (name, value) in headers {
            if name.bytes().any(|byte| byte <= b' ' || byte == b':' || byte == 0x7f)
                || value.bytes().any(|byte| byte == b'\r' || byte == b'\n')
            {
                return Err(http("request header is malformed"));
            }
            head.push_str(name);
            head.push_str(": ");
            head.push_str(value);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        self.stream.write_all(head.as_bytes()).await?;
        self.stream.write_all(body).await?;
        self.stream.flush().await?;
        self.read_response(limit).await
    }

    async fn read_more(&mut self, limit: usize) -> Result<()> {
        if self.buffer.len() >= limit {
            return Err(http("response exceeds the body limit"));
        }
        self.buffer.reserve(READ_CHUNK_BYTES);
        let read = self.stream.read_buf(&mut self.buffer).await?;
        if read == 0 {
            return Err(http("connection closed mid-response"));
        }
        Ok(())
    }

    async fn read_until(
        &mut self,
        limit: usize,
        done: impl Fn(&[u8]) -> Option<usize>,
    ) -> Result<usize> {
        let attempts = limit / 64 + 64;
        for _ in 0..attempts {
            if let Some(end) = done(&self.buffer) {
                return Ok(end);
            }
            self.read_more(limit).await?;
        }
        Err(http("response did not complete within the read limit"))
    }

    async fn read_response(&mut self, limit: usize) -> Result<Response> {
        let head_len = self.read_until(limit, header_end).await?;
        let head_bytes: Vec<u8> = self.buffer.drain(..head_len).collect();
        let head = parse_head(&head_bytes)?;
        let body = if head.chunked {
            self.read_chunked(limit).await?
        } else if let Some(length) = head.length {
            if length > limit {
                return Err(http("response exceeds the body limit"));
            }
            self.read_until(limit, |buffer| (buffer.len() >= length).then_some(length))
                .await?;
            self.buffer.drain(..length).collect()
        } else if head.status == 204 || head.status == 304 {
            Vec::new()
        } else {
            return Err(http("response has neither length nor chunking"));
        };
        Ok(Response {
            status: head.status,
            headers: head.headers,
            body,
        })
    }

    async fn read_chunked(&mut self, limit: usize) -> Result<Vec<u8>> {
        let attempts = limit / 64 + 64;
        for _ in 0..attempts {
            if let Some((body, used)) = decode_chunked(&self.buffer)? {
                self.buffer.drain(..used);
                return Ok(body);
            }
            self.read_more(limit).await?;
        }
        Err(http("chunked response did not complete within the read limit"))
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_chunked, parse_head};

    #[test]
    fn head_parses_status_length_and_chunking() {
        let head = parse_head(
            b"HTTP/1.1 201 Created\r\nContent-Length: 12\r\nX-Test: value\r\n\r\n",
        )
        .unwrap();
        assert_eq!(head.status, 201);
        assert_eq!(head.length, Some(12));
        assert!(!head.chunked);
        assert_eq!(head.headers[1].0, "X-Test");
        let chunked = parse_head(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip, chunked\r\n\r\n",
        )
        .unwrap();
        assert!(chunked.chunked);
        assert_eq!(chunked.length, None);
    }

    #[test]
    fn chunked_decoding_waits_for_a_complete_body() {
        assert!(decode_chunked(b"4\r\nWi").unwrap().is_none());
        let (body, used) = decode_chunked(b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\nrest").unwrap().unwrap();
        assert_eq!(body, b"Wikipedia");
        assert_eq!(used, b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n".len());
    }

    #[test]
    fn chunked_decoding_handles_extensions_and_trailers() {
        let raw = b"3;foo=bar\r\nabc\r\n0\r\nX-Trailer: yes\r\n\r\n";
        let (body, used) = decode_chunked(raw).unwrap().unwrap();
        assert_eq!(body, b"abc");
        assert_eq!(used, raw.len());
    }

    #[test]
    fn chunked_decoding_rejects_a_bad_terminator() {
        assert!(decode_chunked(b"1\r\naXX").is_err());
        assert!(decode_chunked(b"zz\r\n").is_err());
    }
}
