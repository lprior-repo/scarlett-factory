use crate::memory::om::buffering::message_boundary;
use crate::memory::om::observation_groups::{ObservationGroup, wrap_observation_group};
use xxhash_rust::xxh32::xxh32;

use super::js_text::js_trim;
use super::thread_section::replace_or_append_thread_section;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservationScope {
    Resource,
    Thread,
}

fn thread_tag_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = start + 1;
    if bytes.get(i) == Some(&b'/') {
        i += 1;
    }
    if !bytes.get(i..i + 6)?.eq_ignore_ascii_case(b"thread") {
        return None;
    }
    i += 6;
    if bytes
        .get(i)
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        return None;
    }
    let mut units = 0usize;
    for (offset, ch) in text.get(i..)?.char_indices() {
        if ch == '>' {
            return Some(i + offset + 1);
        }
        units += ch.len_utf16();
        if units > 1024 {
            return None;
        }
    }
    None
}

pub fn strip_thread_tags(observations: &str) -> String {
    let mut out = String::with_capacity(observations.len());
    let mut copied = 0;
    let mut pos = 0;
    for _ in 0..=observations.len() {
        let Some(offset) = observations.get(pos..).and_then(|rest| rest.find('<')) else {
            break;
        };
        let start = pos + offset;
        match thread_tag_end(observations, start) {
            Some(end) => {
                if let Some(prefix) = observations.get(copied..start) {
                    out.push_str(prefix);
                }
                copied = end;
                pos = end;
            }
            None => pos = start + 1,
        }
    }
    if let Some(suffix) = observations.get(copied..) {
        out.push_str(suffix);
    }
    js_trim(&out).to_owned()
}

pub fn obscure_thread_id(thread_id: &str) -> String {
    format!("{:08x}", xxh32(thread_id.as_bytes(), 0))
}

pub fn wrap_with_thread_tag(
    thread_id: &str,
    observations: &str,
    group: Option<&ObservationGroup>,
    obscure_thread_ids: bool,
) -> String {
    let grouped = match group {
        Some(group) => wrap_observation_group(&group.content, &group.range, &group.id, None),
        None => strip_thread_tags(observations),
    };
    let display_id = if obscure_thread_ids {
        obscure_thread_id(thread_id)
    } else {
        thread_id.to_owned()
    };
    format!("<thread id=\"{display_id}\">\n{grouped}\n</thread>")
}

pub fn create_observation_group(
    retrieval: bool,
    scope: ObservationScope,
    observations: &str,
    range: &str,
    id: &str,
) -> Option<ObservationGroup> {
    if !retrieval {
        return None;
    }
    let content = match scope {
        ObservationScope::Resource => strip_thread_tags(observations),
        ObservationScope::Thread => observations.to_owned(),
    };
    Some(ObservationGroup {
        id: id.to_owned(),
        range: range.to_owned(),
        kind: None,
        content: js_trim(&content).to_owned(),
    })
}

pub fn wrap_observations(
    raw_observations: &str,
    existing: Option<&str>,
    thread_id: &str,
    last_observed_at_iso: Option<&str>,
    group: Option<&ObservationGroup>,
    scope: ObservationScope,
    obscure_thread_ids: bool,
) -> String {
    let separator = match last_observed_at_iso {
        Some(timestamp) => message_boundary(timestamp),
        None => "\n\n".to_owned(),
    };
    match scope {
        ObservationScope::Resource => {
            let section =
                wrap_with_thread_tag(thread_id, raw_observations, group, obscure_thread_ids);
            let existing = match existing {
                Some(existing) => existing,
                None => "",
            };
            replace_or_append_thread_section(existing, &section, &separator)
        }
        ObservationScope::Thread => {
            let grouped = match group {
                Some(group) => {
                    wrap_observation_group(&group.content, &group.range, &group.id, None)
                }
                None => raw_observations.to_owned(),
            };
            match existing.filter(|existing| !existing.is_empty()) {
                None => grouped,
                Some(existing) => format!("{existing}{separator}{grouped}"),
            }
        }
    }
}
