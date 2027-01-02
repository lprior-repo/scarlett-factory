use std::{collections::BTreeMap, path::Path, time::Duration};

use quote::ToTokens;
use scarlett_core::contract_clauses::{ApprovedTestChange, TestAction};
use syn::{Item, Meta};
use thiserror::Error;

use crate::artifacts::access::AuthorizedAccess;
use crate::run_start::checkout::exchange::{Holdout, VerificationRequest};

const MAX_FILES: usize = 256;
pub(super) const MAX_SOURCE: usize = 2 * 1024 * 1024;
const MAX_ITEMS: usize = 32768;
const MAX_DEPTH: usize = 32;
const MAX_NAMES: usize = 16;

#[derive(Debug, Error)]
pub(super) enum IntegrityError {
    #[error("{0}")]
    Input(&'static str),
    #[error("trusted tests changed: {0}; approve these changes in a new contract version")]
    Changed(String),
}

pub(super) fn open_contract_pool() -> super::Result<Option<sqlx::PgPool>> {
    let Some(url) = std::env::var_os("SCARLETT_VERIFIER_DATABASE_URL") else {
        return Ok(None);
    };
    let options = url.to_str().ok_or("invalid verifier database configuration")?
        .parse::<sqlx::postgres::PgConnectOptions>()
        .map_err(|_| "invalid verifier database configuration")?;
    Ok(Some(sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(5))
        .connect_lazy_with(options)))
}

pub(super) async fn load_approvals(
    pool: &sqlx::PgPool,
    access: &AuthorizedAccess,
    request: &VerificationRequest,
) -> Result<(Vec<ApprovedTestChange>, Option<Holdout>), &'static str> {
    let (approvals, acceptance) = tokio::time::timeout(Duration::from_secs(5),
        crate::pg::clause_contracts::approved_test_changes(pool, access, &request.task_id,
            request.generation, &request.worker_id, &request.repository, &request.base))
        .await.map_err(|_| "verification lease lookup timed out")?
        .map_err(|_| "verification request does not match an active scoped lease and accepted contract")?;
    let holdout = match (acceptance, request.contract_test.as_deref()) {
        (None, None) => None,
        (Some(source), Some(digest)) if blake3::hash(source.as_bytes()).to_hex().as_str() == digest => {
            Some(Holdout { clause: format!("contract:{digest}"), source: source.into_bytes() })
        }
        _ => return Err("verification request does not match the locked contract test"),
    };
    Ok((approvals, holdout))
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Identity {
    module: String,
    name: String,
}

struct ProtectedItem {
    tokens: String,
    is_test: bool,
}

type Items = BTreeMap<Identity, ProtectedItem>;

fn test_marker(meta: &Meta) -> bool {
    use syn::parse::Parser;
    if meta.path().segments.last().is_some_and(|segment| {
        matches!(segment.ident.to_string().as_str(), "test" | "rstest" | "proptest" | "test_case")
    }) {
        return true;
    }
    if let Meta::List(list) = meta {
        let parser = syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated;
        return parser.parse2(list.tokens.clone()).is_ok_and(|nested| nested.iter().any(test_marker));
    }
    false
}

pub(super) fn test_attr(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().segments.last().is_some_and(|part| matches!(part.ident.to_string().as_str(), "test" | "rstest" | "proptest" | "test_case"))
            || matches!(&attr.meta, Meta::List(list) if (list.path.is_ident("cfg") || list.path.is_ident("cfg_attr")) && test_marker(&attr.meta))
    })
}

fn module_join(prefix: &str, suffix: &str) -> String {
    if prefix.is_empty() { suffix.to_owned() } else { format!("{prefix}::{suffix}") }
}

fn insert(output: &mut Items, module: &str, name: String, tokens: String, is_test: bool) -> Result<(), IntegrityError> {
    let name = Identity { module: module.to_owned(), name };
    if output.insert(name, ProtectedItem { tokens, is_test }).is_some() {
        return Err(IntegrityError::Input("ambiguous test identity"));
    }
    Ok(())
}

fn collect(items: &[Item], prefix: &str, protected: bool, output: &mut Items, budget: &mut usize, depth: usize) -> Result<(), IntegrityError> {
    if depth > MAX_DEPTH || items.len() > *budget {
        return Err(IntegrityError::Input("test integrity item limit"));
    }
    *budget -= items.len();
    let mut opaque = 0;
    for item in items {
        match item {
            Item::Mod(module) => {
                let child = module_join(prefix, &module.ident.to_string());
                let protected = protected || test_attr(&module.attrs);
                if let Some((_, children)) = &module.content {
                    let mut nested = Items::new();
                    collect(children, &child, protected, &mut nested, budget, depth + 1)?;
                    if !nested.is_empty() || protected {
                        let (attrs, vis, unsafety, ident) = (&module.attrs, &module.vis, &module.unsafety, &module.ident);
                        let header = quote::quote!(#(#attrs)* #vis #unsafety mod #ident).to_string();
                        insert(output, &child, "@module".into(), header, false)?;
                    }
                    for (id, item) in nested {
                        if output.insert(id, item).is_some() {
                            return Err(IntegrityError::Input("ambiguous test identity"));
                        }
                    }
                } else if protected {
                    insert(output, &child, "@module".into(), item.to_token_stream().to_string(), false)?;
                }
            }
            Item::Fn(function) if protected || test_attr(&function.attrs) => {
                insert(output, prefix, function.sig.ident.to_string(), item.to_token_stream().to_string(), test_attr(&function.attrs))?;
            }
            Item::Macro(mac) if protected || mac.mac.path.segments.last().is_some_and(|part| {
                matches!(part.ident.to_string().as_str(), "proptest" | "quickcheck" | "test_suite" | "include")
            }) => {
                opaque += 1;
                insert(output, prefix, format!("@macro{opaque}"), item.to_token_stream().to_string(), false)?;
            }
            _ if protected => {
                opaque += 1;
                insert(output, prefix, format!("@fixture{opaque}"), item.to_token_stream().to_string(), false)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn tests(source: &str, budget: &mut usize) -> Result<Items, IntegrityError> {
    if source.len() > MAX_SOURCE {
        return Err(IntegrityError::Input("Rust source exceeds test integrity limit"));
    }
    let file = syn::parse_file(source).map_err(|_| IntegrityError::Input("Rust source cannot be parsed for test integrity"))?;
    let mut output = Items::new();
    let protected = test_attr(&file.attrs);
    collect(&file.items, "", protected, &mut output, budget, 0)?;
    if !output.is_empty() || protected {
        let attrs = &file.attrs;
        insert(&mut output, "", "@file".into(), quote::quote!(#(#attrs)*).to_string(), false)?;
    }
    Ok(output)
}

fn target_module<'a>(path: &str, targets: &'a [(String, String)]) -> Option<(&'a str, String)> {
    let mut direct = targets.iter().filter(|(source, _)| source == path);
    if let Some((_, target)) = direct.next() {
        return direct.next().is_none().then(|| (target.as_str(), String::new()));
    }
    let path = Path::new(path);
    let mut containing = targets.iter().filter_map(|(source, name)| {
        let root = Path::new(source);
        let parent = root.parent()?;
        let relative = path.strip_prefix(parent).ok()?;
        Some((name, relative))
    });
    let (target, module) = containing.next()?;
    if containing.next().is_some() { return None; }
    let module = if module.file_name()?.to_str()? == "mod.rs" {
        module.parent()?.to_owned()
    } else {
        module.with_extension("")
    };
    let components = module.iter().map(|part| part.to_str()).collect::<Option<Vec<_>>>()?;
    if components.is_empty() { return None; }
    Some((target, components.join("::")))
}

fn allowed(approvals: &[ApprovedTestChange], package: &str, target: Option<&(&str, String)>,
    id: &Identity, previous: &ProtectedItem, current: &Items) -> bool {
    let Some((target, prefix)) = target.filter(|_| previous.is_test) else { return false; };
    let module = if id.module.is_empty() { prefix.clone() } else { module_join(prefix, &id.module) };
    let Some(approval) = approvals.iter().find(|approval| approval.crate_name == package
        && approval.target == *target && approval.module_path == module && approval.name == id.name) else { return false; };
    match approval.action {
        TestAction::Change => current.get(id).is_some_and(|test| test.is_test),
        TestAction::Remove => !current.contains_key(id),
        TestAction::Rename => !current.contains_key(id) && renamed_once(id, previous, current),
    }
}

fn renamed_once(id: &Identity, previous: &ProtectedItem, current: &Items) -> bool {
    let Ok(mut before) = syn::parse_str::<syn::ItemFn>(&previous.tokens) else { return false; };
    let mut matches = current.iter().filter(|(other, item)| {
        if other.module != id.module || !item.is_test { return false; }
        let Ok(after) = syn::parse_str::<syn::ItemFn>(&item.tokens) else { return false; };
        before.sig.ident = after.sig.ident.clone();
        before.to_token_stream().to_string() == item.tokens
    });
    matches.next().is_some() && matches.next().is_none()
}

pub(super) fn check(changes: &str, approvals: &[ApprovedTestChange], package: &str,
    targets: &[(String, String)], mut read: impl FnMut(bool, &str) -> Result<String, IntegrityError>) -> Result<(), IntegrityError> {
    let mut fields = changes.split_terminator('\0');
    let mut budget = MAX_ITEMS;
    let mut denied = Vec::new();
    let mut omitted = false;
    for index in 0..=MAX_FILES {
        let Some(record) = fields.next() else { break; };
        if index == MAX_FILES { return Err(IntegrityError::Input("test integrity file limit")); }
        let path = fields.next().ok_or(IntegrityError::Input("invalid change list"))?;
        if !path.ends_with(".rs") { continue; }
        let status = record.split_whitespace().last().ok_or(IntegrityError::Input("invalid change status"))?;
        if status == "A" { continue; }
        let old = tests(&read(true, path)?, &mut budget)?;
        if old.is_empty() { continue; }
        let new = if status == "D" { Items::new() } else { tests(&read(false, path)?, &mut budget)? };
        let target = target_module(path, targets);
        for (id, previous) in &old {
            if new.get(id).is_some_and(|after| after.tokens == previous.tokens)
                || allowed(approvals, package, target.as_ref(), id, previous, &new) { continue; }
            if denied.len() == MAX_NAMES { omitted = true; continue; }
            let qualified = module_join(&id.module, &id.name);
            let path: String = path.chars().take(160).collect();
            let name: String = qualified.chars().take(160).collect();
            denied.push(format!("{path:?}::{name}"));
        }
    }
    if denied.is_empty() { return Ok(()); }
    if omitted { denied.push("more changed tests".into()); }
    Err(IntegrityError::Changed(denied.join(", ")))
}
