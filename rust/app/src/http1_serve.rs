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
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tower::Service;

use crate::http1_front::{self, HEADERS_TIMEOUT, Verdict};

const H2_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\n";
const H2_PREFACE_RESPONSE: &[u8] = b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n";
const DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

pub(crate) async fn serve<S>(
    listener: TcpListener,
    service: S,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()>
where
    S: Service<Request<Incoming>, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    let (drain, _) = tokio::sync::watch::channel(());
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    if let Err(error) = stream.set_nodelay(true) {
                        eprintln!("Could not enable TCP_NODELAY on parity connection: {error}");
                    }
                    let mut watcher = drain.subscribe();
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
                        ).with_upgrades();
                        tokio::pin!(connection);
                        tokio::select! {
                            _ = &mut connection => {}
                            _ = watcher.changed() => {
                                connection.as_mut().graceful_shutdown();
                                drop(connection.await);
                            }
                        }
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
    drain.send_replace(());
    drain.closed().await;
    Ok(())
}

enum Probe {
    H2Preface,
    Http1(Vec<u8>),
}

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
        Err(_elapsed) => {
            answer_and_drain(stream, http1_front::REQUEST_TIMEOUT).await;
            None
        }
    }
}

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
