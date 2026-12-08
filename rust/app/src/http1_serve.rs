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
use std::time::Duration;

use axum::extract::Request;
use axum::response::Response;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper_util::rt::TokioIo;
use hyper_util::server::graceful::GracefulShutdown;
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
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
                        if starts_with_h2_preface(&mut stream).await {
                            refuse_h2_preface(&mut stream).await;
                            return;
                        }
                        let connection = http1::Builder::new()
                            .serve_connection(TokioIo::new(stream), TowerToHyperService::new(service));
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

/// Waits until the peeked bytes either match the HTTP/2 preface or diverge from it. Peeking leaves
/// the bytes in the socket so an HTTP/1 connection is handed to hyper unchanged.
async fn starts_with_h2_preface(stream: &mut TcpStream) -> bool {
    let mut buffer = [0_u8; H2_PREFACE.len()];
    loop {
        let Ok(filled) = stream.peek(&mut buffer).await else {
            return false;
        };
        if filled == 0 || buffer[..filled] != H2_PREFACE[..filled] {
            return false;
        }
        if filled == H2_PREFACE.len() {
            return true;
        }
        if stream.readable().await.is_err() {
            return false;
        }
    }
}

/// Consumes the preface and whatever follows it, then answers exactly as the original did. The
/// read side is drained until the client closes so the close does not reset the response.
async fn refuse_h2_preface(stream: &mut TcpStream) {
    let mut preface = [0_u8; H2_PREFACE.len()];
    if stream.read_exact(&mut preface).await.is_err() {
        return;
    }
    if stream.write_all(H2_PREFACE_RESPONSE).await.is_err() || stream.shutdown().await.is_err() {
        return;
    }
    let mut sink = [0_u8; 1024];
    let _ = tokio::time::timeout(DRAIN_TIMEOUT, async {
        while matches!(stream.read(&mut sink).await, Ok(read) if read > 0) {}
    })
    .await;
}
