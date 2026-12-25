use std::path::{Component, Path, PathBuf};

use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};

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
