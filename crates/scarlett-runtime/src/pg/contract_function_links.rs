use std::collections::{BTreeMap, BTreeSet};
use syn::{Expr, ExprCall, ExprPath, Macro, punctuated::Punctuated, visit::Visit};
use syn::parse::Parser;

const MAX_LINKS_PER_TEST: usize = 32;

pub(super) fn functions(
    source: &[u8], package: Option<&str>,
) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let file = syn::parse_file(std::str::from_utf8(source).map_err(|_| "invalid contract source")?)
        .map_err(|_| "invalid contract source")?;
    let crate_name = package.map(|name| name.replace('-', "_"));
    let mut links = BTreeMap::new();
    collect(&file.items, "", crate_name.as_deref(), 0, &mut links)?;
    Ok(links)
}

fn collect(items: &[syn::Item], prefix: &str, package: Option<&str>, depth: usize,
    links: &mut BTreeMap<String, BTreeSet<String>>,
) -> Result<(), String> {
    if depth > super::MAX_DEPTH {
        return Err("contract test module nesting exceeds limit".into());
    }
    for item in items {
        match item {
            syn::Item::Mod(module) if let Some((_, body)) = &module.content => {
                collect(body, &format!("{prefix}{}::", module.ident), package, depth + 1, links)?;
            }
            syn::Item::Fn(function) if function.attrs.iter().any(|attr| attr.path().is_ident("test")) => {
                let name = format!("{prefix}{}", function.sig.ident);
                let mut calls = ProductionCalls { package, functions: BTreeSet::new() };
                calls.visit_block(&function.block);
                if (package.is_some() && calls.functions.is_empty()) || calls.functions.len() > MAX_LINKS_PER_TEST {
                    return Err(format!("contract test {name} needs a direct fully qualified production call"));
                }
                links.insert(name, calls.functions);
            }
            _ => {}
        }
    }
    Ok(())
}

struct ProductionCalls<'a> {
    package: Option<&'a str>,
    functions: BTreeSet<String>,
}

impl<'ast> Visit<'ast> for ProductionCalls<'_> {
    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if let Expr::Path(ExprPath { qself: None, path, .. }) = call.func.as_ref()
            && path.leading_colon.is_some()
            && path.segments.len() >= 2
            && path.segments.first().is_some_and(|name| self.package.is_none_or(|p| name.ident == p))
            && self.functions.len() <= MAX_LINKS_PER_TEST
        {
            let name = path.segments.iter().map(|part| part.ident.to_string()).collect::<Vec<_>>().join("::");
            self.functions.insert(name);
        }
        syn::visit::visit_expr_call(self, call);
    }

    fn visit_macro(&mut self, mac: &'ast Macro) {
        if !["assert", "assert_eq", "assert_ne", "debug_assert", "debug_assert_eq", "debug_assert_ne", "matches"]
            .into_iter().any(|name| mac.path.is_ident(name)) {
            return;
        }
        let parser = Punctuated::<Expr, syn::Token![,]>::parse_terminated;
        if let Ok(arguments) = parser.parse2(mac.tokens.clone()) {
            for expr in &arguments {
                self.visit_expr(expr);
            }
        }
    }

    fn visit_item(&mut self, _: &'ast syn::Item) {}
}
