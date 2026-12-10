//! Instruction-file discovery: walks from a candidate path up through its ancestors and returns
//! the first AGENTS.md / CLAUDE.md / CONTEXT.md found, mirroring the dist's
//! `findInstructionFileForPath`.

use super::fs::InstructionFs;
use super::paths::{dirname, is_within_root, join, to_absolute};
use super::posix;

const INSTRUCTION_FILE_NAMES: [&str; 3] = ["AGENTS.md", "CLAUDE.md", "CONTEXT.md"];

fn is_instruction_file_name(name: &str) -> bool {
    INSTRUCTION_FILE_NAMES
        .iter()
        .any(|known| known.eq_ignore_ascii_case(name))
}

/// Returns the absolute path of the instruction file governing `candidate`, or `None` when the
/// candidate lies outside `base` or no instruction file exists on its ancestry.
pub fn find_instruction_file_for_path(
    fs: &dyn InstructionFs,
    candidate: &str,
    base: Option<&str>,
    cwd: &str,
) -> Option<String> {
    let base = base.filter(|b| !b.is_empty());
    let absolute = to_absolute(candidate, base, cwd);
    let root = base.map(|b| to_absolute(b, None, cwd));
    if let Some(root) = &root
        && !is_within_root(&absolute, root)
    {
        return None;
    }
    if is_instruction_file_name(posix::basename(&absolute)) {
        return Some(absolute);
    }

    let mut current = absolute;
    if !fs.path_exists(&current) || !fs.is_directory(&current) {
        current = dirname(&current);
    }
    let mut previous: Option<String> = None;
    while !current.is_empty() && previous.as_deref() != Some(current.as_str()) {
        for name in INSTRUCTION_FILE_NAMES {
            let path = join(&current, name);
            if fs.path_exists(&path) {
                return Some(path);
            }
        }
        if let Some(root) = &root
            && !is_within_root(&dirname(&current), root)
        {
            break;
        }
        let parent = dirname(&current);
        previous = Some(std::mem::replace(&mut current, parent));
    }
    None
}
