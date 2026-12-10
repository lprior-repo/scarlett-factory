#![allow(dead_code)]
//! Stable task IDs for `task_write`: `@mastra/core/dist/state-processor-B9kxpM53.js:146`
//! (`taskIdSchema`), `:176-235` (`slugifyTaskContent`, `createDeterministicTaskId`,
//! `makeUniqueTaskId`, `assignTaskIds`). Ported as a pure function over the stored list.

use super::factory_mastra_task_list::{Task, TaskInput};
use std::collections::{HashMap, HashSet};

const TASK_ID_SLUG_MAX_LENGTH: usize = 48;

/// Lowercase ASCII letters and digits joined by single `_`, cut at 48 bytes. Other characters
/// only separate words; the original's code-unit checks never accept a non-ASCII character.
fn slugify(content: &str) -> String {
    let mut slug = String::new();
    let mut pending_separator = false;
    for ch in content.to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            if pending_separator && !slug.is_empty() && slug.len() < TASK_ID_SLUG_MAX_LENGTH {
                slug.push('_');
            }
            if slug.len() >= TASK_ID_SLUG_MAX_LENGTH {
                break;
            }
            slug.push(ch);
            pending_separator = false;
            continue;
        }
        pending_separator = !slug.is_empty();
    }
    slug
}

/// `task_<slug>`, with `_<n>` for the nth task sharing this content (n > 1).
fn deterministic_id(content: &str, occurrence: usize) -> String {
    let slug = slugify(content);
    let slug = if slug.is_empty() {
        "item"
    } else {
        slug.as_str()
    };
    if occurrence > 1 {
        format!("task_{slug}_{occurrence}")
    } else {
        format!("task_{slug}")
    }
}

/// `id` if free, otherwise `id_2`, `id_3`, … skipping every used or reserved ID.
fn make_unique(id: &str, used: &HashSet<String>, reserved: &HashSet<String>) -> String {
    if !used.contains(id) && !reserved.contains(id) {
        return id.to_owned();
    }
    let mut suffix = 2;
    loop {
        let next = format!("{id}_{suffix}");
        if !used.contains(&next) && !reserved.contains(&next) {
            return next;
        }
        suffix += 1;
    }
}

/// Assigns every task an ID, following `assignTaskIds`: an explicit ID wins when unused; an
/// ID-less task whose content appears once and matches exactly one previous task that no explicit
/// ID claims reuses that previous ID; otherwise a deterministic ID is made unique.
pub(super) fn assign_task_ids(tasks: &[TaskInput], previous: &[Task]) -> Vec<Task> {
    let explicit: HashSet<&str> = tasks.iter().filter_map(|t| t.id.as_deref()).collect();
    let mut omitted: HashMap<&str, usize> = HashMap::new();
    for task in tasks.iter().filter(|t| t.id.is_none()) {
        *omitted.entry(task.content.as_str()).or_insert(0) += 1;
    }
    let mut reusable: HashMap<usize, &str> = HashMap::new();
    for (index, task) in tasks.iter().enumerate() {
        if task.id.is_some() || omitted.get(task.content.as_str()) != Some(&1) {
            continue;
        }
        let matches: Vec<&Task> = previous
            .iter()
            .filter(|p| p.content == task.content && !explicit.contains(p.id.as_str()))
            .collect();
        if let [only] = matches.as_slice() {
            reusable.insert(index, only.id.as_str());
        }
    }
    let reserved: HashSet<String> = explicit
        .iter()
        .map(|id| (*id).to_owned())
        .chain(reusable.values().map(|id| (*id).to_owned()))
        .collect();
    let mut used: HashSet<String> = HashSet::new();
    let mut occurrences: HashMap<&str, usize> = HashMap::new();
    let mut out = Vec::with_capacity(tasks.len());
    for (index, task) in tasks.iter().enumerate() {
        let occurrence = occurrences.entry(task.content.as_str()).or_insert(0);
        *occurrence += 1;
        let fallback = deterministic_id(&task.content, *occurrence);
        let explicit_id = task.id.as_deref().filter(|id| !used.contains(*id));
        let reused = reusable
            .get(&index)
            .copied()
            .filter(|id| !used.contains(*id));
        let id = match explicit_id.or(reused) {
            Some(id) => id.to_owned(),
            None => make_unique(&fallback, &used, &reserved),
        };
        used.insert(id.clone());
        out.push(Task {
            id,
            content: task.content.clone(),
            status: task.status,
            active_form: task.active_form.clone(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::factory_mastra_task_list::{Status, Task, TaskInput};
    use super::assign_task_ids;

    fn input(id: Option<&str>, content: &str) -> TaskInput {
        TaskInput {
            id: id.map(str::to_owned),
            content: content.to_owned(),
            status: Status::Pending,
            active_form: format!("Doing {content}"),
        }
    }

    fn stored(id: &str, content: &str) -> Task {
        Task {
            id: id.to_owned(),
            content: content.to_owned(),
            status: Status::Pending,
            active_form: format!("Doing {content}"),
        }
    }

    #[test]
    fn omitted_ids_slugify_and_number_repeated_content() {
        let ids: Vec<String> = assign_task_ids(
            &[
                input(None, "Fix  the Bug!"),
                input(None, "fix the bug"),
                input(None, "  "),
            ],
            &[],
        )
        .into_iter()
        .map(|t| t.id)
        .collect();
        assert_eq!(ids, ["task_fix_the_bug", "task_fix_the_bug_2", "task_item"]);
    }

    #[test]
    fn a_single_matching_previous_task_keeps_its_id() {
        let out = assign_task_ids(&[input(None, "Ship")], &[stored("task_ship_old", "Ship")]);
        assert_eq!(out[0].id, "task_ship_old");
    }

    #[test]
    fn explicit_ids_are_kept_and_never_reused_for_others() {
        let out = assign_task_ids(
            &[input(Some("task_ship"), "Ship"), input(None, "Ship")],
            &[],
        );
        assert_eq!(out[0].id, "task_ship");
        assert_eq!(out[1].id, "task_ship_2");
    }
}
