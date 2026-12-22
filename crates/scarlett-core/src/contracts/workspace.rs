use sha2::{Digest, Sha256};

use crate::contracts::js_whitespace;

pub fn repo_setup_marker_path(repo_dir: &str) -> String {
    format!(".scarlett-sandbox/repos/{repo_dir}")
}

pub fn normalize_setup_commands<'a>(
    commands: impl IntoIterator<Item = &'a str>,
) -> impl Iterator<Item = &'a str> {
    commands
        .into_iter()
        .filter(|command| !command.trim_matches(js_whitespace).is_empty())
}

pub fn setup_marker_content<'a>(commands: impl IntoIterator<Item = &'a str>) -> String {
    let mut commands = normalize_setup_commands(commands);
    let mut digest = Sha256::new();
    if let Some(first) = commands.next() {
        digest.update(first);
        commands.for_each(|command| {
            digest.update(b"\n");
            digest.update(command);
        });
    }
    format!("sha256:{:x}", digest.finalize())
}
