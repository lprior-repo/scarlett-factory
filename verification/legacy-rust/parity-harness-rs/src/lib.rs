use std::io::{self, BufRead, Read, Write};

use anyhow::{Context, Result, ensure};

pub fn serve_json(
    handler: impl FnOnce(&str, &str, &str) -> Result<(u16, &'static str, String)>,
) -> Result<()> {
    let mut input = io::stdin().lock();
    let mut request = String::new();
    if input.read_line(&mut request)? == 0 {
        return Ok(());
    }
    let mut fields = request.split_whitespace();
    let method = fields.next().context("missing request method")?;
    let path = fields.next().context("missing request path")?;
    let mut length = 0;
    for line in input.by_ref().lines() {
        let line = line?;
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse()?;
        }
    }
    ensure!(length <= 1_048_576, "fixture request too large");
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    let (status, reason, output) = handler(method, path, std::str::from_utf8(&bytes)?)?;
    if status == 0 {
        return Ok(());
    }
    write!(
        io::stdout().lock(),
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{output}",
        output.len()
    )?;
    Ok(())
}
