use std::convert::Infallible;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::header::CONTENT_TYPE;
use axum::response::Response;
use futures_util::{StreamExt, future::BoxFuture};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tower::{Service, ServiceExt};

use crate::connection_metadata::ConnectionMetadata;
use crate::http1_front::{self, HEADERS_TIMEOUT, Verdict};

const H2_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\n";
const H2_PREFACE_RESPONSE: &[u8] = b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n";
const DRAIN_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_CONCURRENT_CONNECTIONS: usize = 256;
const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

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
    let mut connections = tokio::task::JoinSet::new();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            biased;
            () = &mut shutdown => break,
            Some(joined) = connections.join_next(), if !connections.is_empty() => {
                if let Err(error) = joined {
                    tracing::error!(%error, "HTTP connection task failed");
                }
            }
            accepted = listener.accept() => match accepted {
                Ok((stream, peer)) => {
                    let local = stream.local_addr().ok();
                    if let Err(error) = stream.set_nodelay(true) {
                        eprintln!("Could not enable TCP_NODELAY on HTTP connection: {error}");
                    }
                    let mut watcher = drain.subscribe();
                    let service = service.clone();
                    if connections.len() < MAX_CONCURRENT_CONNECTIONS {
                        connections.spawn(async move {
                            let mut stream = stream;
                        // Without a complete request there is nothing to finish on shutdown.
                        let head = tokio::select! {
                            head = first_request_head(&mut stream) => head,
                            _ = watcher.changed() => return,
                        };
                        let Some(head) = head else {
                            return;
                        };
                        let connection = http1::Builder::new().serve_connection(
                            TokioIo::new(PrefixedIo::new(head, stream)),
                            TowerToHyperService::new(close_streams_on_shutdown(
                                service,
                                watcher.clone(),
                                local.map(|local| ConnectionMetadata::new(peer, local)),
                            )),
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
                }
                Err(error) => {
                    eprintln!("Could not accept HTTP connection: {error}");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            },
        }
    }
    drop(listener);
    drain.send_replace(());
    drain_connections(connections).await
}

async fn drain_connections(mut tasks: tokio::task::JoinSet<()>) -> io::Result<()> {
    let drain = async {
        let mut failure = Ok(());
        while let Some(result) = tasks.join_next().await {
            if let Err(error) = result {
                failure = Err(io::Error::other(error));
            }
        }
        failure
    };
    match tokio::time::timeout(SHUTDOWN_DRAIN_TIMEOUT, drain).await {
        Ok(result) => result,
        Err(_) => {
            tasks.abort_all();
            let _ = tokio::time::timeout(DRAIN_TIMEOUT, tasks.shutdown()).await;
            Err(io::Error::new(io::ErrorKind::TimedOut, "HTTP connections did not drain"))
        }
    }
}

async fn first_request_head(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let deadline = tokio::time::Instant::now() + HEADERS_TIMEOUT;
    match tokio::time::timeout_at(deadline, probe_h2_preface(stream)).await {
        Ok(Ok(Probe::H2Preface)) => {
            answer_and_drain(stream, H2_PREFACE_RESPONSE).await;
            None
        }
        Ok(Ok(Probe::Http1(buffered))) => gate_request_head(stream, buffered, deadline).await,
        Ok(Err(_)) => None,
        Err(_elapsed) => {
            answer_and_drain(stream, http1_front::REQUEST_TIMEOUT).await;
            None
        }
    }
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

fn close_streams_on_shutdown<S>(
    service: S,
    shutdown: tokio::sync::watch::Receiver<()>,
    connection: Option<ConnectionMetadata>,
) -> impl Service<
    Request<Incoming>,
    Response = Response,
    Error = Infallible,
    Future = BoxFuture<'static, Result<Response, Infallible>>,
> + Clone
where
    S: Service<Request<Incoming>, Response = Response, Error = Infallible> + Clone + Send + 'static,
    S::Future: Send + 'static,
{
    tower::service_fn(move |mut request: Request<Incoming>| {
        let service = service.clone();
        let shutdown = shutdown.clone();
        if let Some(connection) = connection {
            request.extensions_mut().insert(connection);
        }
        let response: BoxFuture<'static, Result<Response, Infallible>> = Box::pin(async move {
            let response = service.oneshot(request).await?;
            if response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.starts_with("text/event-stream"))
            {
                let (parts, body) = response.into_parts();
                let body_stream = futures_util::stream::unfold(
                    (body.into_data_stream(), shutdown),
                    |(mut body, mut shutdown)| async move {
                        tokio::select! {
                            biased;
                            _ = shutdown.changed() => None,
                            item = body.next() => item.map(|item| (item, (body, shutdown))),
                        }
                    },
                );
                Ok(Response::from_parts(parts, Body::from_stream(body_stream)))
            } else {
                Ok(response)
            }
        });
        response
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use futures_util::{StreamExt, future::BoxFuture, stream};
    use tokio::sync::{Notify, watch};
    use tower::service_fn;

    #[tokio::test(start_paused = true)]
    async fn shutdown_reaps_stalled_connection_and_reports_timeout() {
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let mut connections = tokio::task::JoinSet::new();
        connections.spawn(async move { drop(rx.await) });
        let error = drain_connections(connections).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(tx.is_closed());
    }

    fn app(
        work_started: std::sync::Arc<Notify>,
    ) -> impl Service<
        Request<Incoming>,
        Response = Response,
        Error = Infallible,
        Future = BoxFuture<'static, Result<Response, Infallible>>,
    > + Clone {
        service_fn(move |request: Request<Incoming>| {
            let path = request.uri().path().to_owned();
            let work_started = work_started.clone();
            let response: BoxFuture<'static, Result<Response, Infallible>> = Box::pin(async move {
                let response = match path.as_str() {
                    "/stream" => Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "text/event-stream")
                        .body(Body::from_stream(
                            stream::iter([Ok::<_, Infallible>("data: ready\n\n".to_owned())])
                                .chain(stream::pending::<Result<String, Infallible>>()),
                        ))
                        .unwrap(),
                    _ => {
                        work_started.notify_one();
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        Response::new(Body::from("done"))
                    }
                };
                Ok::<_, Infallible>(response)
            });
            response
        })
    }

    #[tokio::test]
    async fn accepted_requests_carry_real_connection_addresses() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let observed = std::sync::Arc::new(tokio::sync::Mutex::new(None));
        let service_observed = observed.clone();
        let service = service_fn(move |request: Request<Incoming>| {
            let observed = service_observed.clone();
            async move {
                *observed.lock().await = request.extensions().get::<ConnectionMetadata>().copied();
                Ok::<_, Infallible>(Response::new(Body::empty()))
            }
        });
        let serving = tokio::spawn(serve(listener, service, std::future::pending()));
        let mut stream = TcpStream::connect(address).await.unwrap();
        let peer = stream.local_addr().unwrap();
        stream
            .write_all(b"GET / HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        serving.abort();
        let metadata = observed.lock().await.unwrap();
        assert_eq!(metadata.peer(), peer);
        assert_eq!(metadata.local(), address);
        assert!(metadata.is_loopback());
    }

    #[tokio::test]
    async fn shutdown_does_not_wait_for_connections_without_a_request() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, _) = watch::channel(false);
        let mut shutdown = stop.subscribe();
        let serving = tokio::spawn(serve(
            listener,
            app(std::sync::Arc::new(Notify::new())),
            async move {
                drop(shutdown.wait_for(|stopped| *stopped).await);
            },
        ));

        let _silent = TcpStream::connect(address).await.unwrap();
        let mut partial = TcpStream::connect(address).await.unwrap();
        partial
            .write_all(b"GET /work HTTP/1.1\r\nhost:")
            .await
            .unwrap();
        // Connections are accepted in order, so an answer here means both are being served.
        let mut work = TcpStream::connect(address).await.unwrap();
        work.write_all(b"GET /work HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = Vec::new();
        work.read_to_end(&mut response).await.unwrap();
        assert!(String::from_utf8_lossy(&response).contains("done"));

        stop.send_replace(true);
        tokio::time::timeout(Duration::from_secs(5), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn shutdown_closes_live_streams_and_finishes_in_flight_requests() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, _) = watch::channel(false);
        let mut shutdown = stop.subscribe();
        let work_started = std::sync::Arc::new(Notify::new());
        let serving = tokio::spawn(serve(listener, app(work_started.clone()), async move {
            drop(shutdown.wait_for(|stopped| *stopped).await);
        }));

        let mut stream_io = TcpStream::connect(address).await.unwrap();
        stream_io
            .write_all(b"GET /stream HTTP/1.1\r\nhost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut buffer = [0_u8; 4096];
        let mut received = Vec::new();
        loop {
            let read = tokio::time::timeout(Duration::from_secs(5), stream_io.read(&mut buffer))
                .await
                .unwrap()
                .unwrap();
            assert!(read > 0, "stream closed before its first chunk");
            received.extend_from_slice(&buffer[..read]);
            if received
                .windows(b"data: ready".len())
                .any(|window| window == b"data: ready")
            {
                break;
            }
        }

        let mut work_io = TcpStream::connect(address).await.unwrap();
        work_io
            .write_all(b"GET /work HTTP/1.1\r\nhost: localhost\r\n\r\n")
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), work_started.notified())
            .await
            .unwrap();

        stop.send_replace(true);
        tokio::time::timeout(Duration::from_secs(10), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();

        let mut response = Vec::new();
        work_io.read_to_end(&mut response).await.unwrap();
        assert!(String::from_utf8_lossy(&response).contains("done"));

        let mut rest = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), stream_io.read_to_end(&mut rest))
            .await
            .unwrap()
            .unwrap();
    }
}
