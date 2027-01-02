use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::AsyncReadExt;

mod engine;
mod git;
pub mod helper;
mod refs;

const METADATA_LIMIT: usize = 8 * 1024 * 1024;
const SMALL_OUTPUT_LIMIT: usize = 4096;
const HELPER_NAME: &str = "scarlett-safe-git";
const HELPER_TIMEOUT: Duration = Duration::from_secs(600);
const FRAME_MAGIC: &[u8; 8] = b"SCGTCAP1";
const FRAME_HEADER: usize = 22;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureLimits {
    pub patch_bytes: usize,
    pub file_bytes: u64,
    pub files: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceCapture {
    pub head: Option<String>,
    pub patch: Vec<u8>,
    pub truncated: bool,
    pub patch_cut: bool,
    pub content_unavailable: bool,
    pub ignored_content_present: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("Workspace directory is missing")]
    Gone,
    #[error("Workspace is not the toplevel of its git repository")]
    NotRepository,
    #[error("Git capture failed: {0}")]
    Git(String),
}

pub fn run_api_limits() -> CaptureLimits {
    CaptureLimits {
        patch_bytes: 8 * 1024 * 1024,
        file_bytes: 3 * 1024 * 1024,
        files: 10_000,
    }
}

pub async fn head(root: &Path) -> Result<Option<String>, CaptureError> {
    let response = request(root, vec![OsString::from("head")]).await?;
    Ok(response.head)
}

pub async fn capture(
    root: &Path,
    base: &str,
    limits: &CaptureLimits,
) -> Result<WorkspaceCapture, CaptureError> {
    let args = vec![
        OsString::from("capture"),
        OsString::from(base),
        OsString::from(limits.patch_bytes.to_string()),
        OsString::from(limits.file_bytes.to_string()),
        OsString::from(limits.files.to_string()),
    ];
    let response = request(root, args).await?;
    let patch = response
        .patch
        .ok_or_else(|| git_failure("confined helper returned no patch for a capture request"))?;
    let truncated = response.flags & (FLAG_TRUNCATED | FLAG_CONTENT_UNAVAILABLE) != 0;
    let patch_cut = response.flags & FLAG_PATCH_CUT != 0;
    let content_unavailable = response.flags & FLAG_CONTENT_UNAVAILABLE != 0;
    let ignored_content_present = response.flags & FLAG_IGNORED_PRESENT != 0;
    Ok(WorkspaceCapture {
        head: response.head,
        patch,
        truncated,
        patch_cut,
        content_unavailable,
        ignored_content_present,
    })
}

const FLAG_HEAD_PRESENT: u8 = 1;
const FLAG_TRUNCATED: u8 = 2;
const FLAG_PATCH_CUT: u8 = 4;
const FLAG_CONTENT_UNAVAILABLE: u8 = 8;
const FLAG_IGNORED_PRESENT: u8 = 16;

pub(crate) fn io_failure(error: io::Error) -> CaptureError {
    CaptureError::Git(error.to_string())
}

pub(crate) fn git_failure(message: impl Into<String>) -> CaptureError {
    CaptureError::Git(message.into())
}

struct Response {
    head: Option<String>,
    patch: Option<Vec<u8>>,
    flags: u8,
}

async fn request(root: &Path, arguments: Vec<OsString>) -> Result<Response, CaptureError> {
    let workspace = open_workspace(root)?;
    let helper = find_helper()?;
    let mut command = crate::sandbox::bwrap::helper_command(&helper, workspace, &arguments)
        .map_err(|error| git_failure(format!("could not confine the capture: {error}")))?;
    let mut child = command.spawn().map_err(io_failure)?;
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(git_failure("helper stdout is unavailable"));
        }
    };
    let frame = match tokio::time::timeout(HELPER_TIMEOUT, read_frame(stdout)).await {
        Ok(Ok(frame)) => frame,
        Ok(Err(error)) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(error);
        }
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(git_failure("confined capture timed out"));
        }
    };
    let exit = child.wait().await.map_err(io_failure)?;
    if !exit.success() {
        return Err(git_failure(format!(
            "confined capture helper exited with {exit}"
        )));
    }
    match frame.status {
        STATUS_OK => Ok(Response {
            head: frame.head,
            patch: if frame.flags & FLAG_CAPTURE != 0 {
                Some(frame.payload)
            } else {
                None
            },
            flags: frame.flags,
        }),
        STATUS_GONE => Err(CaptureError::Gone),
        STATUS_NOT_REPOSITORY => Err(CaptureError::NotRepository),
        STATUS_GIT_ERROR => Err(git_failure(
            String::from_utf8(frame.payload)
                .map_err(|_| git_failure("helper error is not UTF-8"))?,
        )),
        _ => Err(git_failure("helper returned an unknown status")),
    }
}

const STATUS_OK: u8 = 0;
pub(crate) const STATUS_GONE: u8 = 1;
pub(crate) const STATUS_NOT_REPOSITORY: u8 = 2;
pub(crate) const STATUS_GIT_ERROR: u8 = 3;
const FLAG_CAPTURE: u8 = 32;
const MAX_FRAME_BODY: usize = 64 * 1024 * 1024;

pub(crate) struct Frame {
    pub(crate) status: u8,
    pub(crate) flags: u8,
    pub(crate) head: Option<String>,
    pub(crate) payload: Vec<u8>,
}

impl Frame {
    pub(crate) fn encode(&self) -> Result<Vec<u8>, CaptureError> {
        let head = match self.head.as_deref() {
            Some(head) => head.as_bytes(),
            None => &[],
        };
        let head_len =
            u32::try_from(head.len()).map_err(|_| git_failure("helper head is too large"))?;
        let patch_len = u64::try_from(self.payload.len())
            .map_err(|_| git_failure("helper patch is too large"))?;
        let capacity = FRAME_HEADER
            .saturating_add(head.len())
            .saturating_add(self.payload.len());
        let mut frame = Vec::with_capacity(capacity);
        frame.extend_from_slice(FRAME_MAGIC);
        frame.push(self.status);
        frame.push(self.flags);
        frame.extend_from_slice(&head_len.to_be_bytes());
        frame.extend_from_slice(&patch_len.to_be_bytes());
        frame.extend_from_slice(head);
        frame.extend_from_slice(&self.payload);
        Ok(frame)
    }
}

pub(crate) fn head_frame(head: Option<String>) -> Frame {
    let flags = if head.is_some() { FLAG_HEAD_PRESENT } else { 0 };
    Frame {
        status: STATUS_OK,
        flags,
        head,
        payload: Vec::new(),
    }
}

pub(crate) fn capture_frame(capture: WorkspaceCapture) -> Frame {
    let mut flags = FLAG_CAPTURE;
    if capture.head.is_some() {
        flags |= FLAG_HEAD_PRESENT;
    }
    if capture.truncated {
        flags |= FLAG_TRUNCATED;
    }
    if capture.patch_cut {
        flags |= FLAG_PATCH_CUT;
    }
    if capture.content_unavailable {
        flags |= FLAG_CONTENT_UNAVAILABLE;
    }
    if capture.ignored_content_present {
        flags |= FLAG_IGNORED_PRESENT;
    }
    Frame {
        status: STATUS_OK,
        flags,
        head: capture.head,
        payload: capture.patch,
    }
}

fn open_workspace(root: &Path) -> Result<fs::File, CaptureError> {
    match fs::metadata(root) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(CaptureError::NotRepository),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(CaptureError::Gone),
        Err(error) => return Err(io_failure(error)),
    }
    fs::File::open(root).map_err(io_failure)
}

fn find_helper() -> Result<PathBuf, CaptureError> {
    let current = std::env::current_exe().map_err(io_failure)?;
    let directory = current
        .parent()
        .ok_or_else(|| git_failure("running server has no executable directory"))?;
    let mut candidates = vec![directory.join(HELPER_NAME)];
    if let Some(parent) = directory.parent() {
        candidates.push(parent.join(HELPER_NAME));
    }
    let mut helper = None;
    for candidate in candidates {
        if let Ok(path) = candidate.canonicalize() {
            helper = Some(path);
            break;
        }
    }
    let helper = helper.ok_or_else(|| {
        git_failure(format!(
            "confined capture helper {HELPER_NAME} is missing beside the running server"
        ))
    })?;
    let metadata = fs::metadata(&helper).map_err(io_failure)?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
        return Err(git_failure(format!(
            "confined capture helper {HELPER_NAME} is not an executable file"
        )));
    }
    Ok(helper)
}

async fn read_frame<R>(mut reader: R) -> Result<Frame, CaptureError>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut header = [0u8; FRAME_HEADER];
    reader.read_exact(&mut header).await.map_err(io_failure)?;
    let magic = header
        .get(..FRAME_MAGIC.len())
        .ok_or_else(|| git_failure("helper frame is truncated"))?;
    if magic != FRAME_MAGIC.as_slice() {
        return Err(git_failure("helper returned an invalid frame"));
    }
    let status = *header
        .get(8)
        .ok_or_else(|| git_failure("helper frame is truncated"))?;
    let flags = *header
        .get(9)
        .ok_or_else(|| git_failure("helper frame is truncated"))?;
    let head_len = usize::try_from(read_u32(&header, 10)?)
        .map_err(|_| git_failure("helper head is too large"))?;
    if head_len > SMALL_OUTPUT_LIMIT {
        return Err(git_failure("helper head exceeds its limit"));
    }
    let patch_len = usize::try_from(read_u64(&header, 14)?)
        .map_err(|_| git_failure("helper patch is too large"))?;
    if patch_len > MAX_FRAME_BODY {
        return Err(git_failure("helper patch exceeds its limit"));
    }
    let mut head = vec![0u8; head_len];
    reader.read_exact(&mut head).await.map_err(io_failure)?;
    let mut payload = vec![0u8; patch_len];
    reader.read_exact(&mut payload).await.map_err(io_failure)?;
    let head = if head.is_empty() {
        None
    } else {
        Some(String::from_utf8(head).map_err(|_| git_failure("helper head is not UTF-8"))?)
    };
    Ok(Frame {
        status,
        flags,
        head,
        payload,
    })
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, CaptureError> {
    let raw: [u8; 4] = bytes
        .get(offset..offset.saturating_add(4))
        .ok_or_else(|| git_failure("helper frame is truncated"))?
        .try_into()
        .map_err(|_| git_failure("helper frame is truncated"))?;
    Ok(u32::from_be_bytes(raw))
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, CaptureError> {
    let raw: [u8; 8] = bytes
        .get(offset..offset.saturating_add(8))
        .ok_or_else(|| git_failure("helper frame is truncated"))?
        .try_into()
        .map_err(|_| git_failure("helper frame is truncated"))?;
    Ok(u64::from_be_bytes(raw))
}
