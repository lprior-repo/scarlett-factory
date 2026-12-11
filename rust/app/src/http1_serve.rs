//! HTTP/1-only accept loop. The original is Node's `http` server, which speaks HTTP/1 only.
//! `axum::serve` would negotiate HTTP/2 as well, so connections are driven by hyper's HTTP/1
//! connection builder directly.
//!
//! An HTTP/2 prior-knowledge preface (`PRI * HTTP/2.0`) is answered with the exact bytes the
//! original returned for it (recorded with `curl --http2-prior-knowledge` and raw sockets against
//! the shipped lab; see `rust/parity/h2-preface-original-response.bin`). Hyper would answer that
//! line with its own 400 and then reset the socket over the unread preface body, so it never
//! reaches the client.
//!
//! The first request head of each connection is judged by `http1_front` before hyper parses it,
//! so malformed heads get the bytes Node's default `clientError` writes.

use std::convert::Infallible;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::Request;
use axum::response::Response;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper_util::rt::TokioIo;
use hyper_util::server::graceful::GracefulShutdown;
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tower::Service;

use crate::http1_front::{self, HEADERS_TIMEOUT, Verdict};

const H2_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\n";
const H2_PREFACE_RESPONSE: &[u8] = b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n";
const DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

/// Serves `service` on `listener` over HTTP/1 until `shutdown` resolves, then waits for open
/// connections to finish their in-flight requests.
pub(crate) async fn serve<S>(
    listener: TcpListener,
    service: S,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()>
where
    S: Service<Request<Incoming>, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    let graceful = GracefulShutdown::new();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    if let Err(error) = stream.set_nodelay(true) {
                        eprintln!("Could not enable TCP_NODELAY on parity connection: {error}");
                    }
                    let watcher = graceful.watcher();
                    let service = service.clone();
                    tokio::spawn(async move {
                        let mut stream = stream;
                        let deadline = tokio::time::Instant::now() + HEADERS_TIMEOUT;
                        let buffered = match tokio::time::timeout_at(deadline, probe_h2_preface(&mut stream)).await {
                            Ok(Ok(Probe::H2Preface)) => {
                                answer_and_drain(&mut stream, H2_PREFACE_RESPONSE).await;
                                return;
                            }
                            Ok(Ok(Probe::Http1(buffered))) => buffered,
                            Ok(Err(_)) => return,
                            Err(_elapsed) => {
                                answer_and_drain(&mut stream, http1_front::REQUEST_TIMEOUT).await;
                                return;
                            }
                        };
                        let Some(head) = gate_request_head(&mut stream, buffered, deadline).await else {
                            return;
                        };
                        let connection = http1::Builder::new().serve_connection(
                            TokioIo::new(PrefixedIo::new(head, stream)),
                            TowerToHyperService::new(service),
                        );
                        drop(watcher.watch(connection).await);
                    });
                }
                Err(error) => {
                    eprintln!("Could not accept parity connection: {error}");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            },
            () = &mut shutdown => break,
        }
    }
    graceful.shutdown().await;
    Ok(())
}

enum Probe {
    H2Preface,
    Http1(Vec<u8>),
}

/// Reads until the bytes either match the HTTP/2 preface or diverge from it. Every byte read is
/// kept and replayed to hyper, so an HTTP/1 connection sees its full request. Each `read` suspends
/// until the client sends more bytes; a short matching prefix never leaves the socket ready.
async fn probe_h2_preface(stream: &mut TcpStream) -> io::Result<Probe> {
    let mut buffered = Vec::with_capacity(H2_PREFACE.len());
    loop {
        let comparable = buffered.len().min(H2_PREFACE.len());
        if buffered[..comparable] != H2_PREFACE[..comparable] {
            return Ok(Probe::Http1(buffered));
        }
        if comparable == H2_PREFACE.len() {
            return Ok(Probe::H2Preface);
        }
        if stream.read_buf(&mut buffered).await? == 0 {
            return Ok(Probe::Http1(buffered));
        }
    }
}

/// Reads the first request head until `deadline` and returns the bytes hyper should parse.
/// `None` means the connection was answered (or closed silently) and must not be served.
async fn gate_request_head(
    stream: &mut TcpStream,
    mut buffered: Vec<u8>,
    deadline: tokio::time::Instant,
) -> Option<Vec<u8>> {
    match tokio::time::timeout_at(deadline, read_gated(stream, &mut buffered)).await {
        Ok(Ok(head)) => Some(head),
        Ok(Err(response)) => {
            if response.is_empty() {
                let _ = stream.shutdown().await;
            } else {
                answer_and_drain(stream, response).await;
            }
            None
        }
        // Idle and half-sent heads both time out with 408 in the original.
        Err(_elapsed) => {
            answer_and_drain(stream, http1_front::REQUEST_TIMEOUT).await;
            None
        }
    }
}

/// Reads until `http1_front` decides the head. `Err` carries the response to write; an empty one
/// means the peer closed before the head was complete.
async fn read_gated(
    stream: &mut TcpStream,
    buffered: &mut Vec<u8>,
) -> Result<Vec<u8>, &'static [u8]> {
    loop {
        match http1_front::inspect(buffered) {
            Verdict::Accept(head) => return Ok(head),
            Verdict::Reject(response) => return Err(response),
            Verdict::Incomplete => {}
        }
        match stream.read_buf(buffered).await {
            Ok(0) | Err(_) => return Err(&[]),
            Ok(_) => {}
        }
    }
}

/// Replays `prefix` before reading from `inner`; writes go straight to `inner`.
struct PrefixedIo {
    prefix: Vec<u8>,
    position: usize,
    inner: TcpStream,
}

impl PrefixedIo {
    fn new(prefix: Vec<u8>, inner: TcpStream) -> Self {
        Self {
            prefix,
            position: 0,
            inner,
        }
    }
}

impl AsyncRead for PrefixedIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if this.position < this.prefix.len() {
            let remaining = &this.prefix[this.position..];
            let count = remaining.len().min(buf.remaining());
            buf.put_slice(&remaining[..count]);
            this.position += count;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for PrefixedIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Writes `response`, closes the write side, and drains the read side until the client closes
/// so the close does not reset the response.
async fn answer_and_drain(stream: &mut TcpStream, response: &[u8]) {
    if stream.write_all(response).await.is_err() || stream.shutdown().await.is_err() {
        return;
    }
    let mut sink = [0_u8; 1024];
    let _ = tokio::time::timeout(DRAIN_TIMEOUT, async {
        while matches!(stream.read(&mut sink).await, Ok(read) if read > 0) {}
    })
    .await;
}
