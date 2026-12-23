use anyhow::{Context, Result, bail};
use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

struct Case {
    name: &'static str,
    payload: Vec<u8>,
    wait: u64,
    half_close: bool,
}

fn head_of_len(total: usize) -> Vec<u8> {
    let pre = b"GET / HTTP/1.1\r\nHost: a\r\nX: ";
    let post = b"\r\n\r\n";
    let mut head = pre.to_vec();
    head.extend(std::iter::repeat_n(b'a', total - pre.len() - post.len()));
    head.extend_from_slice(post);
    head
}

fn cases() -> Vec<Case> {
    let h2 = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n".to_vec();
    let mut h2_settings = h2.clone();
    h2_settings.extend_from_slice(b"\x00\x00\x00\x04\x00\x00\x00\x00\x00");
    let raw = [
        ("idle-silent", b"".as_slice(), 75, false),
        ("partial-head-408", b"GET / HTTP/1.1\r\nHost: a\r\n", 75, false),
        ("method_unknown", b"FOO / HTTP/1.1\r\nHost: a\r\n\r\n", 5, false),
        ("method_lower", b"get / HTTP/1.1\r\nHost: a\r\n\r\n", 5, false),
        ("version_2", b"GET / HTTP/2.0\r\nHost: a\r\n\r\n", 5, false),
        ("version_1_2", b"GET / HTTP/1.2\r\nHost: a\r\n\r\n", 5, false),
        ("version_missing", b"GET /\r\nHost: a\r\n\r\n", 5, false),
        ("url_space", b"GET /a b HTTP/1.1\r\nHost: a\r\n\r\n", 5, false),
        ("url_ctl", b"GET /a\x01 HTTP/1.1\r\nHost: a\r\n\r\n", 5, false),
        ("url_nonascii", b"GET /\xc3\xa9 HTTP/1.1\r\nHost: a\r\n\r\n", 5, false),
        ("hname_space", b"GET / HTTP/1.1\r\nFoo Bar: x\r\nHost: a\r\n\r\n", 5, false),
        ("hname_nocolon", b"GET / HTTP/1.1\r\nFoo\r\nHost: a\r\n\r\n", 5, false),
        ("hname_empty", b"GET / HTTP/1.1\r\n: x\r\nHost: a\r\n\r\n", 5, false),
        ("hvalue_ctl", b"GET / HTTP/1.1\r\nX: a\x01b\r\nHost: a\r\n\r\n", 5, false),
        ("hvalue_tab", b"GET / HTTP/1.1\r\nX: a\tb\r\nHost: a\r\n\r\n", 5, false),
        ("hvalue_obstext", b"GET / HTTP/1.1\r\nX: a\xe9b\r\nHost: a\r\n\r\n", 5, false),
        ("lone_lf_header", b"GET / HTTP/1.1\nHost: a\r\n\r\n", 5, false),
        ("lone_lf_value", b"GET / HTTP/1.1\r\nX: a\nHost: a\r\n\r\n", 5, false),
        ("bare_cr_value", b"GET / HTTP/1.1\r\nX: a\rb\r\nHost: a\r\n\r\n", 5, false),
        ("obs_fold", b"GET / HTTP/1.1\r\nX: a\r\n b\r\nHost: a\r\n\r\n", 5, false),
        ("cl_te", b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n", 5, false),
        ("cl_two_diff", b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\nab", 5, false),
        ("cl_two_same", b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\nab", 5, false),
        ("cl_nondigit", b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: abc\r\n\r\n", 5, false),
        ("cl_plus", b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: +2\r\n\r\nab", 5, false),
        ("te_gzip", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: gzip\r\n\r\n", 5, false),
        ("te_chunked_gzip", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: gzip, chunked\r\n\r\n0\r\n\r\n", 5, false),
        ("leading_crlf", b"\r\nGET / HTTP/1.1\r\nHost: a\r\n\r\n", 5, false),
        ("chunk_ok", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n0\r\n\r\n", 5, false),
        ("chunk_bad_size", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\nZZ\r\nab\r\n0\r\n\r\n", 5, false),
        ("chunk_no_crlf", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nabXX0\r\n\r\n", 5, false),
        ("chunk_mid_bad", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\nZ\r\ncd\r\n0\r\n\r\n", 5, false),
        ("chunk_bad_trailer", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n0\r\nbad trailer\r\n\r\n", 5, false),
        ("chunk_truncated_half_close", b"POST / HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab", 5, true),
        ("body_short_half_close", b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 5\r\n\r\nab", 5, true),
    ];
    let mut cases = vec![
        Case {
            name: "h2-preface",
            payload: h2,
            wait: 5,
            half_close: false,
        },
        Case {
            name: "h2-preface-settings",
            payload: h2_settings,
            wait: 5,
            half_close: false,
        },
        Case {
            name: "header-limit-ok",
            payload: head_of_len(16408),
            wait: 5,
            half_close: false,
        },
        Case {
            name: "header-limit-431",
            payload: head_of_len(16409),
            wait: 5,
            half_close: false,
        },
    ];
    cases.extend(
        raw.into_iter()
            .map(|(name, payload, wait, half_close)| Case {
                name,
                payload: payload.to_vec(),
                wait,
                half_close,
            }),
    );
    cases
}

fn exchange(port: u16, case: &Case) -> Result<Vec<u8>> {
    let address = ("127.0.0.1", port)
        .to_socket_addrs()
        .context("resolve loopback address")?
        .next()
        .context("no loopback address")?;
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(case.wait))
        .context("connect to candidate")?;
    stream
        .set_read_timeout(Some(Duration::from_secs(case.wait)))
        .context("set read timeout")?;
    stream
        .set_write_timeout(Some(Duration::from_secs(case.wait)))
        .context("set write timeout")?;
    if !case.payload.is_empty() {
        stream
            .write_all(&case.payload)
            .context("send raw request")?;
    }
    if case.half_close {
        stream
            .shutdown(Shutdown::Write)
            .context("half-close request")?;
    }
    let mut data = Vec::new();
    let mut buffer = [0; 65536];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                data.extend_from_slice(&buffer[..count]);
                stream
                    .set_read_timeout(Some(Duration::from_millis(1500)))
                    .context("set response read timeout")?;
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                break;
            }
            Err(error) => return Err(error).context("read raw response"),
        }
    }
    Ok(data)
}

fn is_client_error(encoded: &str) -> bool {
    encoded.len() < 400
        && encoded.starts_with(&hex(b"HTTP/1.1 4"))
        && encoded.ends_with(&hex(b"\r\nConnection: close\r\n\r\n"))
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

fn record(port: u16, here: &Path) -> Result<()> {
    let mut values = std::collections::BTreeMap::new();
    for case in cases() {
        let response = exchange(port, &case)?;
        println!("{:28} {:?}", case.name, &response[..response.len().min(80)]);
        values.insert(case.name, hex(&response));
    }
    let h2 = fs::read(here.join("h2-preface-original-response.bin"))
        .context("read h2 preface oracle")?;
    if values.get("h2-preface").map(String::as_str) != Some(hex(&h2).as_str()) {
        bail!("original h2-preface reply differs from h2-preface-original-response.bin");
    }
    fs::write(
        here.join("raw-socket-original.json"),
        serde_json::to_vec_pretty(&values)?,
    )
    .context("write raw socket oracle")
}

fn check(port: u16, here: &Path) -> Result<()> {
    let expected: std::collections::BTreeMap<String, String> = serde_json::from_slice(
        &fs::read(here.join("raw-socket-original.json")).context("read raw socket oracle")?,
    )?;
    let h2 = fs::read(here.join("h2-preface-original-response.bin"))
        .context("read h2 preface oracle")?;
    if expected.get("h2-preface").map(String::as_str) != Some(hex(&h2).as_str()) {
        bail!("original h2-preface reply differs from h2-preface-original-response.bin");
    }
    let requests = cases();
    if requests.len() != expected.len() {
        bail!("request count differs from oracle");
    }
    let mut failures = Vec::new();
    for case in requests {
        let original = expected
            .get(case.name)
            .with_context(|| format!("missing oracle case {}", case.name))?;
        let got = exchange(port, &case)?;
        let got_hex = hex(&got);
        let ok = if original.is_empty() || is_client_error(original) {
            got_hex == *original
        } else {
            !is_client_error(&got_hex)
        };
        println!(
            "{} {:28} got {:?}",
            if ok { "ok  " } else { "FAIL" },
            case.name,
            String::from_utf8_lossy(&got[..got.len().min(80)])
        );
        if !ok {
            failures.push(format!("{}: got {:?}, want {:?}", case.name, got, original));
        }
    }
    for failure in &failures {
        eprintln!("{failure}");
    }
    if failures.is_empty() {
        Ok(())
    } else {
        bail!("{} raw socket cases failed", failures.len())
    }
}

fn run() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.len() == 3 && args[0] == "--record" {
        return record(args[1].parse()?, Path::new(&args[2]));
    }
    if args.len() == 2 {
        return check(args[0].parse()?, Path::new(&args[1]));
    }
    bail!("usage: raw-socket-check [--record] PORT ORACLE_DIRECTORY")
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}
