#![cfg(target_os = "linux")]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

use std::error::Error;
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use reqwest::{Client, Url};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[path = "../../../crates/scarlett-server/src/api/factory-spa.rs"]
mod factory_spa;

use factory_spa::UiDist;

const LIMIT: u64 = 32 * 1024 * 1024;
const MAX_ASSET_ENTRIES: usize = 256;
const CACHE_INDEX: &str = "no-cache";
const CACHE_ASSET: &str = "public, max-age=31536000, immutable";
const NAVIGATION: &str = "text/html";
const ARTIFACT: &str = "*/*";
const MISSING: &str = "assets/scarlett-smoke-not-emitted.js";
type Smoke<T> = Result<T, Box<dyn Error>>;

fn require(ok: bool, why: impl Into<String>) -> io::Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::other(why.into()))
    }
}

async fn serve_static(State(dist): State<UiDist>, request: Request) -> Response {
    match dist
        .serve(
            request.method(),
            request.uri(),
            request.headers(),
            true,
            false,
            true,
        )
        .await
    {
        Ok(Some(response)) => response,
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            eprintln!("{error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

struct Emitted {
    relative: String,
    mime: &'static str,
    bytes: Vec<u8>,
}

fn read(dir: &Path, relative: &str, mime: &'static str) -> Smoke<Emitted> {
    use std::io::Read;
    let mut file = std::fs::File::open(dir.join(relative))?.take(LIMIT + 1);
    let mut bytes = Vec::new();
    let count = file.read_to_end(&mut bytes)?;
    require(
        count > 0 && u64::try_from(count)? <= LIMIT,
        format!("{relative}: empty or oversized"),
    )?;
    Ok(Emitted {
        relative: relative.into(),
        mime,
        bytes,
    })
}

fn unique_asset(dir: &Path, prefix: &str, suffix: &str, mime: &'static str) -> Smoke<Emitted> {
    let mut found = None;
    for (index, entry) in std::fs::read_dir(dir.join("assets"))?
        .take(MAX_ASSET_ENTRIES + 1)
        .enumerate()
    {
        require(index < MAX_ASSET_ENTRIES, "too many emitted asset entries")?;
        let Some(name) = entry?.file_name().into_string().ok() else {
            continue;
        };
        if let Some(digest) = name
            .strip_prefix(prefix)
            .and_then(|name| name.strip_suffix(suffix))
            && !digest.is_empty()
            && digest.bytes().all(|byte| byte.is_ascii_alphanumeric())
        {
            require(
                found.is_none(),
                format!("ambiguous bundled {prefix}*{suffix}"),
            )?;
            found = Some(name);
        }
    }
    let found =
        found.ok_or_else(|| io::Error::other(format!("missing bundled {prefix}*{suffix}")))?;
    read(dir, &format!("assets/{found}"), mime)
}

fn bundle(dir: &Path) -> Smoke<[Emitted; 4]> {
    let index = read(dir, "index.html", "text/html; charset=utf-8")?;
    let loader = unique_asset(
        dir,
        "scarlett-web-",
        ".js",
        "text/javascript; charset=utf-8",
    )?;
    let wasm = unique_asset(dir, "scarlett-web_bg-", ".wasm", "application/wasm")?;
    let css = unique_asset(dir, "factory-", ".css", "text/css; charset=utf-8")?;
    require(
        std::str::from_utf8(&index.bytes)?.contains(&format!("/{}", loader.relative)),
        "index does not reference emitted loader",
    )?;
    require(
        std::str::from_utf8(&loader.bytes)?.contains(&format!("/{}", wasm.relative)),
        "loader does not reference emitted Wasm",
    )?;
    require(
        wasm.bytes.starts_with(b"\0asm\x01\0\0\0"),
        "invalid WebAssembly header",
    )?;
    require(
        !dir.join(MISSING).exists(),
        "missing-asset control exists on disk",
    )?;
    Ok([index, loader, wasm, css])
}

async fn compare(
    client: &Client,
    origin: &Url,
    path: &str,
    accept: &str,
    cache: &str,
    expected: &Emitted,
) -> Smoke<()> {
    for method in [Method::GET, Method::HEAD] {
        let response = client
            .request(method.clone(), origin.join(path)?)
            .header(header::ACCEPT, accept)
            .send()
            .await?;
        require(
            response.status() == StatusCode::OK,
            format!("{method} {path}: {}", response.status()),
        )?;
        require(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .is_some_and(|value| value == expected.mime),
            format!("{method} {path}: incorrect Content-Type"),
        )?;
        require(
            response
                .headers()
                .get(header::CACHE_CONTROL)
                .is_some_and(|value| value == cache),
            format!("{method} {path}: incorrect Cache-Control"),
        )?;
        if method == Method::GET {
            require(
                response.content_length() == Some(u64::try_from(expected.bytes.len())?),
                format!("{method} {path}: incorrect Content-Length"),
            )?;
            require(
                response.bytes().await?.as_ref() == expected.bytes,
                format!("{method} {path}: bytes differ"),
            )?;
        } else {
            require(
                response.bytes().await?.is_empty(),
                format!("{method} {path}: nonempty body"),
            )?;
        }
        println!("{method} /{path} 200 {} {cache}", expected.mime);
    }
    Ok(())
}

async fn require_empty_head_wire(
    address: SocketAddr,
    relative: &str,
    accept: &str,
    status: u16,
) -> Smoke<()> {
    let mut socket = TcpStream::connect(address).await?;
    socket.write_all(format!(
        "HEAD /{relative} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\nAccept: {accept}\r\n\r\n"
    ).as_bytes()).await?;
    let mut bytes = Vec::new();
    socket.take(16 * 1024).read_to_end(&mut bytes).await?;
    let (headers, body) = std::str::from_utf8(&bytes)?
        .split_once("\r\n\r\n")
        .ok_or_else(|| io::Error::other("HEAD response has no header boundary"))?;
    require(
        headers.starts_with(&format!("HTTP/1.1 {status} ")),
        format!("HEAD /{relative}: wrong wire status"),
    )?;
    require(
        body.is_empty(),
        format!("HEAD /{relative}: unexpected bytes on wire"),
    )?;
    Ok(())
}

async fn check(address: SocketAddr, package: [Emitted; 4]) -> Smoke<()> {
    let origin = format!("http://{address}/").parse()?;
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()?;
    let [index, loader, wasm, css] = package;
    compare(&client, &origin, "", NAVIGATION, CACHE_INDEX, &index).await?;
    compare(
        &client,
        &origin,
        "settings/models",
        NAVIGATION,
        CACHE_INDEX,
        &index,
    )
    .await?;
    for page in ["", "settings/models"] {
        require_empty_head_wire(address, page, NAVIGATION, 200).await?;
    }
    for asset in [loader, wasm, css] {
        compare(
            &client,
            &origin,
            &asset.relative,
            ARTIFACT,
            CACHE_ASSET,
            &asset,
        )
        .await?;
        require_empty_head_wire(address, &asset.relative, ARTIFACT, 200).await?;
    }
    for method in [Method::GET, Method::HEAD] {
        let response = client
            .request(method.clone(), origin.join(MISSING)?)
            .header(header::ACCEPT, ARTIFACT)
            .send()
            .await?;
        require(
            response.status() == StatusCode::NOT_FOUND,
            format!("{method} {MISSING}: {}", response.status()),
        )?;
        require(
            response.bytes().await?.is_empty(),
            format!("{method} {MISSING}: unexpected body"),
        )?;
        println!("{method} /{MISSING} 404");
    }
    require_empty_head_wire(address, MISSING, ARTIFACT, 404).await?;
    println!("Verified zero body bytes on the wire for all six HEAD requests.");
    Ok(())
}

fn argument() -> Smoke<PathBuf> {
    let mut arguments = std::env::args_os().skip(1);
    let dir = arguments
        .next()
        .ok_or_else(|| io::Error::other("usage: static-ui-smoke DIOXUS_RELEASE_PUBLIC_DIR"))?;
    require(
        arguments.next().is_none(),
        "expected one Dioxus release public directory",
    )?;
    Ok(PathBuf::from(dir))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Smoke<()> {
    let dir = argument()?;
    let package = bundle(&dir)?;
    let dist = UiDist::open(&dir).await?;
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).await?;
    let address = listener.local_addr()?;
    let router = Router::new().fallback(serve_static).with_state(dist);
    let (stop, stopping) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(listener, router).with_graceful_shutdown(async {
        match stopping.await {
            Ok(()) => {}
            Err(error) => eprintln!("static smoke shutdown signal lost: {error}"),
        }
    });
    let verify = async {
        let outcome = tokio::time::timeout(Duration::from_secs(25), check(address, package)).await;
        stop.send(())
            .map_err(|()| io::Error::other("static adapter stopped before checks completed"))?;
        outcome?
    };
    let (served, checked) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(server.into_future(), verify)
    })
    .await?;
    checked?;
    served?;
    Ok(())
}
