//! Thread attribution and observation-group wrapping of `ObservationStrategy` (`@mastra/memory`
//! dist `src-CHDmfrJu.js`: `stripThreadTags` 30879, `wrapWithThreadTag` 33984,
//! `createObservationGroup` 33995, `wrapObservations` 34011). Vectors come from
//! `fixtures/persist-thread-tag-dist-vectors.json`, produced by `dump-persist-thread-tag-vectors.mjs`.

use mastra_memory::om::buffering::message_boundary;
use mastra_memory::om::observation_groups::{ObservationGroup, wrap_observation_group};
use xxhash_rust::xxh32::xxh32;

use super::js_text::js_trim;
use super::thread_section::replace_or_append_thread_section;

/// The memory scope. Resource scope tags each thread's section and merges it by thread id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservationScope {
    Resource,
    Thread,
}

/// `/<\/?thread\b[^>]{0,1024}>/gi`, then trim. `\b` is ASCII-only, as in JavaScript. The
/// `{0,1024}` bound counts UTF-16 code units, so an astral char costs two.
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
    for (offset, ch) in text[i..].char_indices() {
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

/// Removes `<thread ...>` and `</thread>` tags and trims the result (`stripThreadTags`).
pub fn strip_thread_tags(observations: &str) -> String {
    let mut out = String::with_capacity(observations.len());
    let mut copied = 0;
    let mut pos = 0;
    while let Some(offset) = observations[pos..].find('<') {
        let start = pos + offset;
        match thread_tag_end(observations, start) {
            Some(end) => {
                out.push_str(&observations[copied..start]);
                copied = end;
                pos = end;
            }
            None => pos = start + 1,
        }
    }
    out.push_str(&observations[copied..]);
    js_trim(&out).to_owned()
}

/// The display id of a thread in resource scope: xxHash32 (seed 0) of the UTF-8 id as eight
/// lowercase hex digits, matching `xxhash-wasm`'s `h32ToString`.
pub fn obscure_thread_id(thread_id: &str) -> String {
    format!("{:08x}", xxh32(thread_id.as_bytes(), 0))
}

/// `wrapWithThreadTag`: the cycle's section for one thread. The grouped content is the cycle's
/// observation group when retrieval is on, otherwise the observations with tags stripped.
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

/// `createObservationGroup`: the group a cycle adds, or `None` when retrieval is off. `id` is the
/// caller's anchor id (the dist draws a random one).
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

/// `wrapObservations`: merges a cycle's observations into the record's existing observations.
/// `last_observed_at_iso` is the cycle's last observed time (`None` when absent), which becomes
/// the message boundary; without it the separator is a plain blank line.
pub fn wrap_observations(
    raw_observations: &str,
    existing: Option<&str>,
    thread_id: &str,
    last_observed_at_iso: Option<&str>,
    group: Option<&ObservationGroup>,
    scope: ObservationScope,
    obscure_thread_ids: bool,
) -> String {
    let separator = last_observed_at_iso.map_or_else(|| "\n\n".to_owned(), message_boundary);
    match scope {
        ObservationScope::Resource => {
            let section =
                wrap_with_thread_tag(thread_id, raw_observations, group, obscure_thread_ids);
            replace_or_append_thread_section(existing.unwrap_or(""), &section, &separator)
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
