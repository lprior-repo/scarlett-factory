//! `saveSettings` (settings.js:887-920): merges signals with the on-disk copy, then writes
//! the document atomically.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use crate::js::{self, Obj};
use crate::model::{Settings, SettingsError, signal_settings_equal};
use crate::parse;

/// `getSignalSettingsForSave`: when `signals` is unchanged since load but the file's signals
/// changed on disk, keep the on-disk signals. Read or parse failures keep the in-memory copy.
fn signals_for_save(settings: &Settings, path: &Path) -> Obj {
    let own = settings
        .doc
        .get("signals")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let Some(loaded) = &settings.loaded_signals else {
        return own;
    };
    if !signal_settings_equal(&own, loaded) || !path.exists() {
        return own;
    }
    let from_disk = fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .filter(|root| !root.is_null());
    if let Some(root) = from_disk {
        let disk = parse::parse_signal_settings(js::field(Some(&root), "signals"));
        if !signal_settings_equal(&disk, loaded) {
            return disk;
        }
    }
    own
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// `writeFileAtomically`: writes a uniquely named temp file beside `path`, then renames it over
/// `path`. An existing file keeps its permission bits; a new file gets mode 0600.
pub(crate) fn write_file_atomically(path: &Path, content: &str) -> Result<(), SettingsError> {
    let mode = fs::metadata(path)
        .map(|m| m.mode() & 0o777)
        .unwrap_or(0o600);
    let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = format!("{}.{}.{nonce}.tmp", path.display(), process::id());
    let result = write_then_rename(Path::new(&temp), path, mode, content);
    let _ = fs::remove_file(&temp);
    result
}

fn write_then_rename(
    temp: &Path,
    path: &Path,
    mode: u32,
    content: &str,
) -> Result<(), SettingsError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(temp)?;
    file.write_all(content.as_bytes())?;
    drop(file);
    fs::rename(temp, path)?;
    Ok(())
}

/// `saveSettings`: creates the parent directory, merges signals, snapshots them as loaded,
/// and writes the document as 2-space pretty JSON.
pub fn save_settings(settings: &mut Settings, path: &Path) -> Result<(), SettingsError> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty())
        && !dir.exists()
    {
        fs::create_dir_all(dir)?;
    }
    let signals = signals_for_save(settings, path);
    settings
        .doc
        .insert("signals".to_string(), Value::Object(signals.clone()));
    settings.loaded_signals = Some(signals);
    let text = serde_json::to_string_pretty(&settings.doc)?;
    write_file_atomically(path, &text)
}
