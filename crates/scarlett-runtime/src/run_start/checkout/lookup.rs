use std::path::PathBuf;
use std::time::Duration;

use tokio::time::Instant;

use super::{Git, MAP_ENV, find_mapping, publication, validate_mapping_source};
use crate::flow::store::effect_receipt::Effect;

const LIMIT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    Published,
    Unproven,
    Unreachable,
}

pub async fn find(effect: &Effect) -> Seen {
    let Some(path) = std::env::var_os(MAP_ENV) else {
        return Seen::Unreachable;
    };
    let Ok(Some(mapping)) = find_mapping(
        PathBuf::from(path),
        &effect.org_id,
        &effect.project_id,
        effect.repository_id.as_deref(),
    ) else {
        return Seen::Unreachable;
    };
    if mapping.remote_url.as_deref() != Some(effect.remote.as_str())
        || validate_mapping_source(&mapping).is_err()
    {
        return Seen::Unreachable;
    }
    let Ok(home) = tempfile::tempdir() else {
        return Seen::Unreachable;
    };
    let Ok(command) = Git::new(home.path(), home.path())
        .and_then(|git| git.command(Some((&mapping, effect.remote.as_str()))))
    else {
        return Seen::Unreachable;
    };
    let started = Instant::now();
    let refs = publication::run_bounded(
        command,
        &["ls-remote", "--refs", &effect.remote, &effect.target],
        &mut || std::future::ready(started.elapsed() < LIMIT),
    )
    .await;
    match refs {
        Ok(refs) if names(&refs, effect) => Seen::Published,
        Ok(_) => Seen::Unproven,
        Err(_) => Seen::Unreachable,
    }
}

fn names(refs: &str, effect: &Effect) -> bool {
    let mut tips = refs
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(_, name)| *name == effect.target)
        .map(|(tip, _)| tip);
    tips.next() == Some(effect.revision.as_str()) && tips.next().is_none()
}
