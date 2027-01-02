use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};

use syn::visit::{self, Visit};
use crate::error::{RequirementError, Result, io_error};

struct Markers {
    names: Vec<String>,
}

fn marked(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("cfg_attr") { return false; }
        let parsed = attr.parse_args_with(syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated);
        match parsed {
            Ok(items) => items.iter().skip(1).any(|item| matches!(item, syn::Meta::Path(path) if path.is_ident("scarlett_critical"))),
            Err(_) => false,
        }
    })
}

impl<'ast> Visit<'ast> for Markers {
    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        if marked(&node.attrs) { self.names.push(node.sig.ident.to_string()); }
        visit::visit_item_fn(self, node);
    }
    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        if marked(&node.attrs) { self.names.push(node.sig.ident.to_string()); }
        visit::visit_impl_item_fn(self, node);
    }
    fn visit_trait_item_fn(&mut self, node: &'ast syn::TraitItemFn) {
        if marked(&node.attrs) { self.names.push(node.sig.ident.to_string()); }
        visit::visit_trait_item_fn(self, node);
    }
}

pub fn discover(repo: &Path) -> Result<BTreeSet<(String, String)>> {
    let mut pending = vec![repo.to_path_buf()];
    let mut found = BTreeSet::new();
    let mut count = 0usize;
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).map_err(|e| io_error(&dir, e))? {
            let entry = entry.map_err(|e| io_error(&dir, e))?;
            count += 1;
            if count > 200_000 { return Err(RequirementError::Command("critical inventory exceeds entry limit".into())); }
            let path = entry.path();
            let kind = entry.file_type().map_err(|e| io_error(&path, e))?;
            if kind.is_dir() {
                if !matches!(entry.file_name().to_str(), Some("target" | ".git" | "node_modules" | ".venv")) { pending.push(path); }
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
                scan(repo, &path, &mut found)?;
            }
        }
    }
    Ok(found)
}

fn scan(repo: &Path, path: &Path, found: &mut BTreeSet<(String, String)>) -> Result<()> {
    let mut source = String::new();
    std::fs::File::open(path).map_err(|e| io_error(path, e))?.take(4_194_305).read_to_string(&mut source).map_err(|e| io_error(path, e))?;
    if source.len() > 4_194_304 { return Err(RequirementError::Command(format!("source too large: {}", path.display()))); }
    if !source.contains("scarlett_critical") { return Ok(()); }
    let syntax = syn::parse_file(&source).map_err(|e| RequirementError::Command(format!("invalid Rust in {}: {e}", path.display())))?;
    let mut markers = Markers { names: Vec::new() };
    markers.visit_file(&syntax);
    let relative: PathBuf = path.strip_prefix(repo).map_err(|e| RequirementError::Command(e.to_string()))?.into();
    let relative = relative.to_str().ok_or_else(|| RequirementError::Command("non-UTF-8 source path".into()))?;
    for name in markers.names {
        if !found.insert((relative.to_owned(), name.clone())) {
            return Err(RequirementError::Command(format!("ambiguous critical function {relative}: {name}")));
        }
    }
    Ok(())
}
