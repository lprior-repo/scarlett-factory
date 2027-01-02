use std::{collections::BTreeSet, fs, io::Read, path::Path};
use syn::spanned::Spanned;
use super::super::test_integrity::{MAX_SOURCE, test_attr};

pub(super) fn count(src: &Path) -> Option<u32> {
    if !src.symlink_metadata().ok()?.is_dir() { return None; }
    let mut remaining = 16 * 1024 * 1024;
    let mut entries = 4096_usize;
    let mut dirs = vec![src.to_owned()];
    let mut total = 0_u32;
    let mut text = String::new();
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).ok()? {
            entries = entries.checked_sub(1)?;
            let entry = entry.ok()?;
            let ty = entry.file_type().ok()?;
            if ty.is_symlink() { return None; }
            let path = entry.path();
            if ty.is_dir() {
                if entry.file_name() != "tests" { dirs.push(path); }
                continue;
            }
            if !ty.is_file() || !path.extension().is_some_and(|s| s == "rs") { continue; }
            let stem = path.file_stem()?.to_str()?;
            if stem == "tests" || stem.ends_with("_tests") || stem.ends_with("-tests") { continue; }
            text.clear();
            let limit = usize::min(remaining, MAX_SOURCE);
            fs::File::open(&path).ok()?.take((limit + 1) as u64).read_to_string(&mut text).ok()?;
            if text.len() > limit { return None; }
            remaining = remaining.checked_sub(text.len())?;
            total = total.checked_add(lines(&text)?)?;
        }
    }
    Some(total)
}

fn lines(text: &str) -> Option<u32> {
    let file = syn::parse_file(text).ok()?;
    if test_attr(&file.attrs) { return Some(0); }
    let mut excluded = BTreeSet::new();
    let mut pending = vec![file.items.as_slice()];
    while let Some(items) = pending.pop() {
        for item in items {
            match item {
                syn::Item::Mod(m) if !test_attr(&m.attrs) => {
                    if let Some((_, inner)) = &m.content { pending.push(inner); }
                }
                syn::Item::Mod(_) => exclude(item, &mut excluded),
                syn::Item::Fn(f) if test_attr(&f.attrs) => exclude(item, &mut excluded),
                _ => {}
            }
        }
    }
    u32::try_from(text.lines().enumerate().filter(|(index, line)| {
        !line.trim().is_empty() && !excluded.contains(&(index + 1))
    }).count()).ok()
}

fn exclude(item: &syn::Item, excluded: &mut BTreeSet<usize>) {
    let span = item.span();
    excluded.extend(span.start().line..=span.end().line);
}

#[test]
fn counts_production_without_inline_sensors() {
    let text = "pub fn convert(x: u32) -> u32 { x }\n\n#[cfg(test)]\nmod checks {\n #[test] fn example() {}\n}\n#[test]\nfn another() {}\n";
    assert_eq!(lines(text), Some(1));
    assert_eq!(lines("pub fn incomplete("), None);
}
