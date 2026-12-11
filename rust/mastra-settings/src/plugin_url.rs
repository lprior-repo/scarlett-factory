//! `file:` module URLs for plugin modules: the href `url.pathToFileURL` produces, the
//! `?contentHash`/`mtimeNs` query `importPluginModule` adds to the entry, and the reverse mapping
//! from a module URL to the file it names.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use sha1::{Digest, Sha1};

pub const FILE_PREFIX: &str = "file://";

/// Bytes `pathToFileURL` percent-encodes in a path; Node 24 encodes every other ASCII byte as-is.
const PATH_ENCODE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}')
    .add(b'~');

/// `pathToFileURL(path).href`.
pub fn file_href(path: &Path) -> String {
    format!(
        "{FILE_PREFIX}{}",
        utf8_percent_encode(&path.to_string_lossy(), PATH_ENCODE)
    )
}

/// The URL `importPluginModule` imports: the entry's href with its SHA-1 content hash and its
/// modification time in nanoseconds (`stat.mtimeNs`).
pub fn plugin_entry_href(entry: &Path) -> Result<String, String> {
    let bytes = fs::read(entry).map_err(|err| err.to_string())?;
    let hash: String = Sha1::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let meta = fs::metadata(entry).map_err(|err| err.to_string())?;
    let mtime_ns = i128::from(meta.mtime()) * 1_000_000_000 + i128::from(meta.mtime_nsec());
    Ok(format!(
        "{}?contentHash={hash}&mtimeNs={mtime_ns}",
        file_href(entry)
    ))
}

/// The file a module name refers to: a `file:` href loses its query and is percent-decoded
/// (`fileURLToPath`); any other name is already a path.
pub fn module_path(name: &str) -> PathBuf {
    match name.strip_prefix(FILE_PREFIX) {
        Some(rest) => {
            let location = rest.split_once('?').map_or(rest, |(path, _)| path);
            PathBuf::from(
                percent_decode_str(location)
                    .decode_utf8_lossy()
                    .into_owned(),
            )
        }
        None => PathBuf::from(name),
    }
}
