use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use sha1::{Digest, Sha1};

pub const FILE_PREFIX: &str = "file://";

pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::Normal(part) => out.push(part),
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
        }
    }
    out
}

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

pub fn file_href(path: &Path) -> String {
    format!(
        "{FILE_PREFIX}{}",
        utf8_percent_encode(&path.to_string_lossy(), PATH_ENCODE)
    )
}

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
