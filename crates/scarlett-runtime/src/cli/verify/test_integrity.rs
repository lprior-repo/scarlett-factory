use std::collections::BTreeMap;

use quote::ToTokens;
use syn::{Item, Meta};

const MAX_FILES: usize = 256;
const MAX_SOURCE: usize = 2 * 1024 * 1024;
const MAX_ITEMS: usize = 32768;

fn test_attr(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().segments.last().is_some_and(|part| part.ident == "test")
            || matches!(&attr.meta, Meta::List(list) if list.path.is_ident("cfg") && list.tokens.to_string() == "test")
    })
}

fn collect(items: &[Item], prefix: &str, protected: bool, output: &mut BTreeMap<String, String>, budget: &mut usize) -> Result<(), String> {
    for item in items {
        *budget = budget.checked_add(1).ok_or("test integrity item limit")?;
        if *budget > MAX_ITEMS { return Err("test integrity item limit".into()); }
        match item {
            Item::Mod(module) if module.content.is_none() && (protected || test_attr(&module.attrs)) => {
                let key = format!("{prefix}{}::@module", module.ident);
                if output.insert(key, item.to_token_stream().to_string()).is_some() { return Err("duplicate test module".into()); }
            }
            Item::Mod(module) if module.content.is_some() => {
                let module_path = format!("{prefix}{}::", module.ident);
                let protected = protected || test_attr(&module.attrs);
                if protected {
                    let attrs = module.attrs.iter().map(ToTokens::to_token_stream).map(|tokens| tokens.to_string()).collect::<Vec<_>>().join(" ");
                    if output.insert(format!("{module_path}@module"), attrs).is_some() { return Err("duplicate test module".into()); }
                }
                if let Some((_, children)) = &module.content { collect(children, &module_path, protected, output, budget)?; }
            }
            Item::Fn(function) if protected || test_attr(&function.attrs) => {
                let key = format!("{prefix}{}", function.sig.ident);
                if output.insert(key, item.to_token_stream().to_string()).is_some() { return Err("duplicate test item".into()); }
            }
            _ if protected => {
                let tokens = item.to_token_stream().to_string();
                let key = format!("{prefix}@item:{tokens}");
                if output.insert(key, tokens).is_some() { return Err("duplicate test item".into()); }
            }
            _ => {}
        }
    }
    Ok(())
}

fn tests(source: &str) -> Result<BTreeMap<String, String>, String> {
    if source.len() > MAX_SOURCE { return Err("Rust source exceeds integrity limit".into()); }
    let file = syn::parse_file(source).map_err(|_| "Rust source cannot be parsed")?;
    let mut output = BTreeMap::new();
    collect(&file.items, "", test_attr(&file.attrs), &mut output, &mut 0)?;
    Ok(output)
}

pub(super) fn check(changes: &str, mut read: impl FnMut(&str, &str) -> Result<String, String>) -> Result<(), String> {
    let mut fields = changes.split('\0');
    let mut old = BTreeMap::new();
    let mut new = BTreeMap::new();
    let mut count = 0usize;
    while let Some(record) = fields.next().filter(|value| !value.is_empty()) {
        let path = fields.next().ok_or("invalid change list")?;
        count += 1;
        if count > MAX_FILES { return Err("test integrity file limit".into()); }
        if !path.ends_with(".rs") { continue; }
        let status = record.split_whitespace().last().ok_or("invalid change status")?;
        if status == "M" && read("base", path)? == read("candidate", path)? { continue; }
        for (revision, exists, aggregate) in [("base", status != "A", &mut old), ("candidate", status != "D", &mut new)] {
            if !exists { continue; }
            for (key, value) in tests(&read(revision, path)?)? {
                if aggregate.insert(key, value).is_some() { return Err("ambiguous test identity".into()); }
            }
        }
    }
    let changed: Vec<_> = old.into_iter().filter_map(|(name, before)| (new.get(&name) != Some(&before)).then_some(name)).take(32).collect();
    if !changed.is_empty() {
        return Err(format!("trusted tests changed: {}; approve these changes in a new contract version", changed.join(", ")));
    }
    Ok(())
}
