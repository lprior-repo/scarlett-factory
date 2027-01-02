use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use crate::settings::js::{self, Obj};
use crate::settings::model::{Settings, SettingsError, signal_settings_equal};
use crate::settings::parse;

fn signals_for_save(settings: &Settings, path: &Path) -> Obj {
    let own = settings
        .doc
        .get("signals")
        .and_then(Value::as_object)
        .cloned();
    let own = match own {
        Some(own) => own,
        None => Obj::new(),
    };
    let Some(loaded) = &settings.loaded_signals else {
        return own;
    };
    if !signal_settings_equal(&own, loaded) || !path.exists() {
        return own;
    }
    let from_disk = match fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(root) if !root.is_null() => Some(root),
            _ => None,
        },
        Err(_) => None,
    };
    if let Some(root) = from_disk {
        let disk = parse::parse_signal_settings(js::field(Some(&root), "signals"));
        if !signal_settings_equal(&disk, loaded) {
            return disk;
        }
    }
    own
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn write_file_atomically(path: &Path, content: &str) -> Result<(), SettingsError> {
    let mode = match fs::metadata(path) {
        Ok(metadata) => metadata.mode() & 0o777,
        Err(_) => 0o600,
    };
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
