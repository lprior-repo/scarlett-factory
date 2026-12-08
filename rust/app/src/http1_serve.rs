//! HTTP/1-only accept loop. The original is Node's `http` server, which speaks HTTP/1 only.
//! `axum::serve` would negotiate HTTP/2 as well, so connections are driven by hyper's HTTP/1
//! connection builder directly.
//!
//! An HTTP/2 prior-knowledge preface (`PRI * HTTP/2.0`) is answered with the exact bytes the
//! original returned for it (recorded with `curl --http2-prior-knowledge` and raw sockets against
//! the shipped lab; see `rust/parity/h2-preface-original-response.bin`). Hyper would answer that
//! line with its own 400 and then reset the socket over the unread preface body, so it never
//! reaches the client.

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
                        let buffered = match probe_h2_preface(&mut stream).await {
                            Ok(Probe::H2Preface) => {
                                refuse_h2_preface(&mut stream).await;
                                return;
                            }
                            Ok(Probe::Http1(buffered)) => buffered,
                            Err(_) => return,
                        };
                        let connection = http1::Builder::new().serve_connection(
                            TokioIo::new(PrefixedIo::new(buffered, stream)),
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

/// Answers an already-consumed HTTP/2 preface exactly as the original did, then drains the read
/// side until the client closes so the close does not reset the response.
async fn refuse_h2_preface(stream: &mut TcpStream) {
    if stream.write_all(H2_PREFACE_RESPONSE).await.is_err() || stream.shutdown().await.is_err() {
        return;
    }
    let mut sink = [0_u8; 1024];
    let _ = tokio::time::timeout(DRAIN_TIMEOUT, async {
        while matches!(stream.read(&mut sink).await, Ok(read) if read > 0) {}
    })
    .await;
}
