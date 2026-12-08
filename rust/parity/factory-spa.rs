//! Native same-origin static serving for a built Factory Dioxus/Wasm UI.
//!
//! GET and HEAD serve existing files or the SPA shell for navigation. API,
//! authentication and health paths stay with their respective handlers.
//! Linux resolves assets relative to a pinned distribution directory descriptor
//! and opens them before inspection, so concurrent directory changes cannot
//! redirect a request outside that directory.

#![forbid(unsafe_code)]
#![cfg(target_os = "linux")]

use std::borrow::Cow;
use std::fmt;
use std::fs::File;
use std::io;
use std::path::{Component, Path};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::Response;
use rustix::fs::{Mode, OFlags, ResolveFlags, open, openat2};
use rustix::io::Errno;
use tokio::task::{JoinError, spawn_blocking};
use tokio_util::io::ReaderStream;

/// Server-owned prefixes. A path matches when it equals a prefix or continues with `/`.
const SERVER_OWNED_PREFIXES: [&str; 6] = ["api", "web", "auth", "connect", "health", "mcp"];

/// OAuth protected-resource metadata. Owned by the server only while discovery is mounted.
const MCP_DISCOVERY_PATH: &str = "/.well-known/oauth-protected-resource/mcp";

const IMMUTABLE_CACHE: &str = "public, max-age=31536000, immutable";
const REVALIDATE_CACHE: &str = "no-cache";
const DEFAULT_MIME: &str = "application/octet-stream";
const INVALID_PATH_BODY: &str = "invalid request path";

/// Extension (without dot, lower-case) to MIME type, as in `MIME` in the reference.
const MIME_TYPES: &[(&str, &str)] = &[
    ("html", "text/html; charset=utf-8"),
    ("js", "text/javascript; charset=utf-8"),
    ("mjs", "text/javascript; charset=utf-8"),
    ("css", "text/css; charset=utf-8"),
    ("json", "application/json"),
    ("webmanifest", "application/manifest+json"),
    ("map", "application/json"),
    ("svg", "image/svg+xml"),
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("ico", "image/x-icon"),
    ("txt", "text/plain; charset=utf-8"),
    ("woff", "font/woff"),
    ("woff2", "font/woff2"),
    ("ttf", "font/ttf"),
    ("wasm", "application/wasm"),
];

/// A pinned distribution directory. Publish new builds by replacing the tree, not by editing it.
#[derive(Debug, Clone)]
pub struct UiDist {
    root: Arc<File>,
}

/// Failure to accept a UI directory. Messages never include local paths.
#[derive(Debug)]
pub enum UiDistError {
    /// The directory or index could not be opened.
    Asset(AssetError),
    /// Opening the configured directory failed.
    Directory(io::Error),
    /// No regular index file was found under the root.
    MissingIndex,
}

/// Failure while answering a request that the SPA layer owns.
#[derive(Debug)]
pub enum AssetError {
    /// Reading an accepted file failed after it was resolved.
    Io(io::Error),
    /// The blocking filesystem job did not finish normally.
    Task(JoinError),
    /// `index.html` was present at startup but is no longer a contained file.
    IndexMissing,
    /// The response could not be built.
    Response(axum::http::Error),
}

impl fmt::Display for UiDistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Asset(_) => f.write_str("UI index.html could not be opened"),
            Self::Directory(_) => f.write_str("UI distribution directory could not be opened"),
            Self::MissingIndex => f.write_str("UI distribution has no index.html"),
        }
    }
}

impl fmt::Display for AssetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(_) => f.write_str("UI asset could not be read"),
            Self::Task(_) => f.write_str("UI asset lookup did not finish"),
            Self::IndexMissing => f.write_str("UI index.html is no longer available"),
            Self::Response(_) => f.write_str("UI response could not be built"),
        }
    }
}

impl std::error::Error for UiDistError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Asset(error) => Some(error),
            Self::Directory(error) => Some(error),
            Self::MissingIndex => None,
        }
    }
}

impl std::error::Error for AssetError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Task(error) => Some(error),
            Self::Response(error) => Some(error),
            Self::IndexMissing => None,
        }
    }
}

impl UiDist {
    /// Open the distribution once and require a readable, regular `index.html`.
    pub async fn open(dir: impl AsRef<Path>) -> Result<Self, UiDistError> {
        let dir = dir.as_ref().to_owned();
        let root = spawn_blocking(move || {
            open(
                dir,
                OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            )
        })
        .await
        .map_err(|error| UiDistError::Asset(AssetError::Task(error)))?
        .map_err(|error| UiDistError::Directory(error.into()))?;
        let dist = Self {
            root: Arc::new(File::from(root)),
        };
        if dist
            .open_file("index.html")
            .await
            .map_err(UiDistError::Asset)?
            .is_none()
        {
            return Err(UiDistError::MissingIndex);
        }
        Ok(dist)
    }

    /// Answer a request for the SPA.
    ///
    /// `Ok(None)` means the SPA layer does not own this request. `Ok(Some)` is
    /// a complete response, including the generic 400 for malformed paths.
    pub async fn serve(
        &self,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
        allow_vite_html_fallback: bool,
        mcp_discovery_mounted: bool,
        mcp_routes: bool,
    ) -> Result<Option<Response>, AssetError> {
        if *method != Method::GET && *method != Method::HEAD {
            return Ok(None);
        }
        let raw = uri.path();
        let accept = headers
            .get(header::ACCEPT)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        let html_navigation = allow_vite_html_fallback && accept.contains("text/html");
        if is_server_owned(raw, mcp_discovery_mounted) && (mcp_routes || !is_mcp_segment(raw)) {
            return Ok(None);
        }
        let Some(decoded) = percent_decode(raw) else {
            return bad_request().map(Some);
        };
        let relative = decoded.trim_start_matches('/');
        let path = Path::new(relative);
        let mut components = path
            .components()
            .skip_while(|part| *part == Component::CurDir);
        let first = components.next();
        if let Some(Component::Normal(name)) = first
            && name
                .to_str()
                .is_some_and(|segment| server_owned_segment(segment, mcp_routes))
        {
            return Ok(None);
        }

        let nested = components.clone().next().is_some();
        if matches!(first, Some(Component::Normal(_)))
            && !relative.contains('\\')
            && components.all(|part| matches!(part, Component::Normal(_)))
            && let Some(name) = path.file_name().and_then(|part| part.to_str())
            && let Some(file) = self.open_file(relative).await?
        {
            let immutable = nested && first == Some(Component::Normal("assets".as_ref()));
            let vite_index = relative == "index.html";
            return serve_file(file, name, immutable, method, vite_index, false).map(Some);
        }

        if allow_vite_html_fallback && (raw == "/" || html_navigation) {
            return self.serve_index(method, true, false).await.map(Some);
        }
        Ok(None)
    }

    pub async fn serve_fallback_index(&self, method: &Method) -> Result<Response, AssetError> {
        self.serve_index(method, false, true).await
    }

    async fn serve_index(
        &self,
        method: &Method,
        vite_index: bool,
        head_body: bool,
    ) -> Result<Response, AssetError> {
        let file = self
            .open_file("index.html")
            .await?
            .ok_or(AssetError::IndexMissing)?;
        serve_file(file, "index.html", false, method, vite_index, head_body)
    }

    async fn open_file(&self, relative: &str) -> Result<Option<OpenedFile>, AssetError> {
        let root = Arc::clone(&self.root);
        let relative = relative.to_owned();
        spawn_blocking(move || open_file(&root, &relative))
            .await
            .map_err(AssetError::Task)?
    }
}

struct OpenedFile {
    file: File,
    length: u64,
}

fn open_file(root: &File, relative: &str) -> Result<Option<OpenedFile>, AssetError> {
    let fd = match openat2(
        root,
        relative,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS | ResolveFlags::NO_XDEV,
    ) {
        Ok(fd) => fd,
        Err(
            Errno::NOENT
            | Errno::NOTDIR
            | Errno::XDEV
            | Errno::LOOP
            | Errno::ACCESS
            | Errno::NAMETOOLONG
            | Errno::AGAIN,
        ) => return Ok(None),
        Err(error) => return Err(AssetError::Io(error.into())),
    };
    let file = File::from(fd);
    let metadata = file.metadata().map_err(AssetError::Io)?;
    Ok(metadata.is_file().then_some(OpenedFile {
        file,
        length: metadata.len(),
    }))
}

fn is_server_prefix(segment: &str) -> bool {
    SERVER_OWNED_PREFIXES.contains(&segment)
}

fn server_owned_segment(segment: &str, mcp_routes: bool) -> bool {
    is_server_prefix(segment) && (mcp_routes || segment != "mcp")
}

fn is_mcp_segment(path: &str) -> bool {
    path.strip_prefix('/')
        .and_then(|relative| relative.split('/').next())
        == Some("mcp")
}

fn is_server_owned(path: &str, discovery_mounted: bool) -> bool {
    // The metadata route is registered only while discovery is mounted. Its trailing-slash form is
    // not server-owned: the original serves the SPA shell for HTML navigation there.
    if discovery_mounted && path == MCP_DISCOVERY_PATH {
        return true;
    }
    path.strip_prefix('/')
        .and_then(|relative| relative.split('/').next())
        .is_some_and(is_server_prefix)
}

/// Strict percent-decoding. Returns `None` for a truncated or non-hex escape,
/// bytes that are not UTF-8 after decoding, or an encoded NUL.
pub(crate) fn percent_decode(raw: &str) -> Option<Cow<'_, str>> {
    if !raw.as_bytes().contains(&b'%') {
        return Some(Cow::Borrowed(raw));
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = hex_value(*bytes.get(index + 1)?)?;
            let low = hex_value(*bytes.get(index + 2)?)?;
            out.push((high << 4) | low);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    if out.contains(&0) {
        return None;
    }
    String::from_utf8(out).ok().map(Cow::Owned)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn mime_for(name: &str) -> &'static str {
    let extension = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    MIME_TYPES
        .iter()
        .find(|(known, _)| *known == extension)
        .map(|(_, mime)| *mime)
        .unwrap_or(DEFAULT_MIME)
}

fn serve_file(
    opened: OpenedFile,
    name: &str,
    immutable: bool,
    method: &Method,
    vite_index: bool,
    head_body: bool,
) -> Result<Response, AssetError> {
    let body = if *method == Method::HEAD && !head_body {
        Body::empty()
    } else {
        Body::from_stream(ReaderStream::new(tokio::fs::File::from_std(opened.file)))
    };
    let cache = if immutable {
        IMMUTABLE_CACHE
    } else {
        REVALIDATE_CACHE
    };
    let response = Response::builder().status(StatusCode::OK).header(
        header::CONTENT_TYPE,
        if name == "index.html" && vite_index {
            "text/html; charset=utf-8"
        } else if name == "index.html" {
            "text/html"
        } else {
            mime_for(name)
        },
    );
    let response = if name == "index.html" && !vite_index {
        response
    } else {
        response.header(header::CACHE_CONTROL, cache)
    };
    let response = if *method == Method::HEAD && head_body {
        response
    } else {
        response.header(header::CONTENT_LENGTH, opened.length)
    };
    response.body(body).map_err(AssetError::Response)
}

fn bad_request() -> Result<Response, AssetError> {
    Response::builder()
        .status(StatusCode::BAD_REQUEST)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from(INVALID_PATH_BODY))
        .map_err(AssetError::Response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;

    type TestResult = Result<(), Box<dyn Error>>;

    use tempfile::TempDir;

    /// `<tree>/dist` is the UI root; `<tree>/outside/secret.txt` lies beside it.
    async fn fixture() -> Result<(TempDir, UiDist), Box<dyn Error>> {
        let tree = TempDir::new()?;
        let dist_dir = tree.path().join("dist");
        std::fs::create_dir_all(dist_dir.join("assets"))?;
        std::fs::create_dir_all(tree.path().join("outside"))?;
        std::fs::write(dist_dir.join("index.html"), "<main>shell</main>")?;
        std::fs::write(dist_dir.join("assets/app.js"), "console.log(1)")?;
        std::fs::write(dist_dir.join("logo.png"), b"png-bytes")?;
        std::fs::write(tree.path().join("outside/secret.txt"), "secret")?;
        let dist = UiDist::open(&dist_dir).await?;
        Ok((tree, dist))
    }

    async fn request(
        dist: &UiDist,
        method: Method,
        path: &str,
        accept: Option<&str>,
    ) -> Result<Option<Response>, Box<dyn Error>> {
        let uri: Uri = path.parse()?;
        let mut headers = HeaderMap::new();
        if let Some(accept) = accept {
            headers.insert(header::ACCEPT, accept.parse()?);
        }
        Ok(dist
            .serve(&method, &uri, &headers, true, false, true)
            .await?)
    }

    async fn body_text(response: Response) -> Result<String, Box<dyn Error>> {
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20).await?;
        Ok(String::from_utf8(bytes.to_vec())?)
    }

    #[test]
    fn percent_decode_rejects_malformed_nul_and_invalid_utf8() {
        assert_eq!(percent_decode("%zz"), None);
        assert_eq!(percent_decode("%2"), None);
        assert_eq!(percent_decode("%"), None);
        assert_eq!(percent_decode("%00"), None);
        assert_eq!(percent_decode("%FF"), None);
        assert_eq!(percent_decode("%2F").as_deref(), Some("/"));
        assert_eq!(percent_decode("%E2%9C%93").as_deref(), Some("\u{2713}"));
    }

    #[test]
    fn server_owned_prefixes_match_exact_or_nested_only() {
        assert!(is_server_owned("/api", false));
        assert!(is_server_owned("/api/x", false));
        assert!(is_server_owned("/connect/x", false));
        assert!(is_server_owned("/health", false));
        assert!(is_server_owned("/mcp", false));
        assert!(is_server_owned(MCP_DISCOVERY_PATH, true));
        assert!(!is_server_owned(
            "/.well-known/oauth-protected-resource/mcp/",
            true
        ));
        assert!(!is_server_owned(MCP_DISCOVERY_PATH, false));
        assert!(!is_server_owned("/.well-known/other", true));
        assert!(!is_server_owned("/apix", false));
        assert!(!is_server_owned("/healthz", false));
        assert!(!is_server_owned("/mcp-guide", false));
        assert!(!is_server_owned("/projects", false));
    }

    #[tokio::test]
    async fn open_rejects_directory_without_index() -> TestResult {
        let tree = TempDir::new()?;
        let result = UiDist::open(tree.path()).await;
        assert!(matches!(result, Err(UiDistError::MissingIndex)));
        Ok(())
    }

    #[tokio::test]
    async fn exact_asset_is_served_with_mime_and_immutable_cache() -> TestResult {
        let (_tree, dist) = fixture().await?;
        let response = request(&dist, Method::GET, "/assets/app.js", None)
            .await?
            .ok_or("asset not handled")?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], IMMUTABLE_CACHE);
        assert_eq!(body_text(response).await?, "console.log(1)");
        Ok(())
    }

    #[tokio::test]
    async fn head_reports_length_without_body() -> TestResult {
        let (_tree, dist) = fixture().await?;
        let response = request(&dist, Method::HEAD, "/logo.png", None)
            .await?
            .ok_or("asset not handled")?;
        assert_eq!(response.headers()[header::CONTENT_LENGTH], "9");
        assert_eq!(response.headers()[header::CACHE_CONTROL], REVALIDATE_CACHE);
        assert_eq!(body_text(response).await?, "");
        Ok(())
    }

    #[tokio::test]
    async fn navigation_falls_back_to_index_only_for_html_accept() -> TestResult {
        let (_tree, dist) = fixture().await?;
        let navigation = request(&dist, Method::GET, "/projects/1", Some("text/html"))
            .await?
            .ok_or("navigation not handled")?;
        assert_eq!(
            navigation.headers()[header::CONTENT_TYPE],
            "text/html; charset=utf-8"
        );
        assert_eq!(
            navigation.headers()[header::CACHE_CONTROL],
            REVALIDATE_CACHE
        );
        assert_eq!(body_text(navigation).await?, "<main>shell</main>");
        assert!(
            request(&dist, Method::GET, "/projects/1", None)
                .await?
                .is_none()
        );
        assert!(
            request(&dist, Method::POST, "/projects/1", Some("text/html"))
                .await?
                .is_none()
        );
        Ok(())
    }
    #[tokio::test]
    async fn denied_html_fallback_does_not_serve_the_index() -> TestResult {
        let (_tree, dist) = fixture().await?;
        let uri: Uri = "/missing.js".parse()?;
        let headers = HeaderMap::from_iter([(
            header::ACCEPT,
            axum::http::HeaderValue::from_static("text/html"),
        )]);
        assert!(
            dist.serve(&Method::GET, &uri, &headers, false, false, true)
                .await?
                .is_none()
        );
        Ok(())
    }

    #[tokio::test]
    async fn root_serves_index_without_accept_header() -> TestResult {
        let (_tree, dist) = fixture().await?;
        let response = request(&dist, Method::GET, "/", None)
            .await?
            .ok_or("root not handled")?;
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/html; charset=utf-8"
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], REVALIDATE_CACHE);
        assert_eq!(body_text(response).await?, "<main>shell</main>");
        Ok(())
    }

    #[tokio::test]
    async fn generic_fallback_index_keeps_hono_catch_all_headers() -> TestResult {
        let (_tree, dist) = fixture().await?;
        let response = dist.serve_fallback_index(&Method::GET).await?;
        assert_eq!(response.headers()[header::CONTENT_TYPE], "text/html");
        assert!(!response.headers().contains_key(header::CACHE_CONTROL));
        assert_eq!(body_text(response).await?, "<main>shell</main>");
        Ok(())
    }
    #[tokio::test]
    async fn server_owned_paths_pass_through_without_vite_permission() -> TestResult {
        let (_tree, dist) = fixture().await?;
        let headers = HeaderMap::from_iter([(
            header::ACCEPT,
            axum::http::HeaderValue::from_static("text/html"),
        )]);
        for path in ["/api/x", "/web", "/auth/login", "/connect", "/health"] {
            let uri: Uri = path.parse()?;
            assert!(
                dist.serve(&Method::GET, &uri, &headers, false, false, true)
                    .await?
                    .is_none(),
                "{path} must pass through"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn encoded_traversal_never_serves_outside_file() -> TestResult {
        let (_tree, dist) = fixture().await?;
        assert!(
            request(&dist, Method::GET, "/%2e%2e/outside/secret.txt", None)
                .await?
                .is_none()
        );
        let fallback = request(
            &dist,
            Method::GET,
            "/%2e%2e/outside/secret.txt",
            Some("text/html"),
        )
        .await?
        .ok_or("navigation not handled")?;
        assert_eq!(body_text(fallback).await?, "<main>shell</main>");
        Ok(())
    }

    #[tokio::test]
    async fn malformed_encoding_is_generic_bad_request() -> TestResult {
        let (tree, dist) = fixture().await?;
        let response = request(&dist, Method::GET, "/%zz", None)
            .await?
            .ok_or("malformed path not handled")?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let text = body_text(response).await?;
        assert_eq!(text, INVALID_PATH_BODY);
        assert!(!text.contains(tree.path().to_str().unwrap()));
        Ok(())
    }

    #[tokio::test]
    async fn renamed_dist_does_not_switch_an_open_server_to_the_replacement() -> TestResult {
        let (tree, dist) = fixture().await?;
        let original = tree.path().join("dist");
        std::fs::rename(&original, tree.path().join("old-dist"))?;
        std::fs::create_dir(&original)?;
        std::fs::write(original.join("index.html"), "replacement")?;
        let response = request(&dist, Method::GET, "/", None)
            .await?
            .ok_or("pinned index not served")?;
        assert_eq!(body_text(response).await?, "<main>shell</main>");
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlink_escaping_root_is_not_served() -> TestResult {
        let (tree, dist) = fixture().await?;
        std::os::unix::fs::symlink(
            tree.path().join("outside/secret.txt"),
            tree.path().join("dist/leak.txt"),
        )?;
        assert!(
            request(&dist, Method::GET, "/leak.txt", None)
                .await?
                .is_none()
        );
        Ok(())
    }
}
