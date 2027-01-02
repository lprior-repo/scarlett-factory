use quote::ToTokens;
use scarlett_runtime::run_start::checkout::ReviewChange;
use syn::{Attribute, Item, Meta, punctuated::Punctuated, visit_mut::VisitMut};

pub(super) fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let file = lower.rsplit('/').next().unwrap_or("");
    lower
        .split('/')
        .any(|part| matches!(part, "tests" | "test" | "__tests__"))
        || file.starts_with("test_")
        || file.contains(".test.")
        || file.contains(".spec.")
        || ["_test.rs", "_tests.rs", "_test.go", "_tests.go", "_test.py"]
            .into_iter()
            .any(|suffix| file.ends_with(suffix))
}

fn side<'a>(line: &'a str, prefix: &str) -> Option<Option<&'a str>> {
    let value = line.strip_prefix(prefix)?;
    if value == "/dev/null" {
        return Some(None);
    }
    let path = value
        .strip_prefix("a/")
        .or_else(|| value.strip_prefix("b/"))?;
    (!path.is_empty()).then_some(Some(path.trim_end_matches('\t')))
}

#[derive(Default)]
pub(super) struct TestDiff {
    pub(super) changed: Vec<String>,
    pub(super) removed: Vec<String>,
    pub(super) ignored: Vec<String>,
}

pub(super) fn requires_mutation(
    change: &ReviewChange,
    mut read: impl FnMut(&str, &str) -> Result<String, String>,
    diff: &mut TestDiff,
) -> bool {
    let mut tests = false;
    let mut unknown = false;
    let mut before_names = std::collections::BTreeSet::new();
    let mut after_names = std::collections::BTreeSet::new();
    for (index, section) in change.diff.split("\ndiff --git ").enumerate() {
        if section.is_empty() {
            continue;
        }
        if index >= 64 {
            return true;
        }
        let mut lines = section
            .lines()
            .skip(1)
            .take_while(|line| !line.starts_with("@@"));
        let Some(before) = lines.find_map(|line| side(line, "--- ")) else {
            unknown = true;
            continue;
        };
        let Some(after) = lines.find_map(|line| side(line, "+++ ")) else {
            unknown = true;
            continue;
        };
        let mut paths = before.into_iter().chain(after).peekable();
        if paths.peek().is_none() {
            unknown = true;
        } else if paths.clone().all(|path| path.ends_with(".rs")) {
            let test_path = paths.all(is_test_path);
            let mut project = |path: Option<&str>, revision: &str| match path {
                Some(path) => read(revision, path)
                    .ok()
                    .and_then(|source| rust_parts(&source)),
                None => rust_parts(""),
            };
            match (project(before, &change.base), project(after, &change.head)) {
                (Some(old), Some(new)) => {
                    before_names.extend(old.named.keys().cloned());
                    for (name, body) in &new.named {
                        after_names.insert(name.clone());
                        if new_ignored(body) && !old.named.get(name).is_some_and(|old| new_ignored(old)) {
                            diff.ignored.push(name.clone());
                        }
                    }
                    if test_path || change.truncated || old.production == new.production {
                        tests |= test_path || old.tests != new.tests;
                        for (name, body) in new.named {
                            if old.named.get(&name) != Some(&body) {
                                diff.changed.push(name);
                            }
                        }
                    }
                }
                _ => unknown = true,
            }
        }
    }
    diff.removed = before_names.difference(&after_names).cloned().collect();
    tests || unknown || change.truncated
}

fn new_ignored(body: &str) -> bool {
    body.contains("[ignore")
}

pub(super) struct RustParts {
    pub(super) production: String,
    pub(super) tests: Vec<String>,
    named: std::collections::BTreeMap<String, String>,
}

pub(super) fn rust_parts(source: &str) -> Option<RustParts> {
    let mut file = syn::parse_file(source).ok()?;
    let mut visitor = StripTests::default();
    let mut named = std::collections::BTreeMap::new();
    collect_tests(&file.items, "", &mut named);
    if test_attributes(&file.attrs) {
        return Some(RustParts {
            production: String::new(),
            named,
            tests: vec![file.into_token_stream().to_string()],
        });
    }
    visitor.visit_file_mut(&mut file);
    Some(RustParts {
        production: file.into_token_stream().to_string(),
        tests: visitor.tests,
        named,
    })
}

fn collect_tests(
    items: &[Item],
    prefix: &str,
    named: &mut std::collections::BTreeMap<String, String>,
) {
    for item in items {
        match item {
            Item::Fn(function)
                if function.attrs.iter().any(|attr| {
                    attr.path()
                        .segments
                        .last()
                        .is_some_and(|segment| segment.ident == "test")
                }) =>
            {
                named.insert(
                    format!("{prefix}{}", function.sig.ident),
                    function.to_token_stream().to_string(),
                );
            }
            Item::Mod(module) if let Some((_, children)) = &module.content => {
                collect_tests(children, &format!("{prefix}{}::", module.ident), named);
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct StripTests {
    tests: Vec<String>,
}

impl VisitMut for StripTests {
    fn visit_impl_item_mut(&mut self, item: &mut syn::ImplItem) {
        if let syn::ImplItem::Fn(method) = item
            && test_attributes(&method.attrs)
        {
            let test = std::mem::replace(item, syn::ImplItem::Verbatim(Default::default()));
            self.tests.push(test.into_token_stream().to_string());
        } else {
            syn::visit_mut::visit_impl_item_mut(self, item);
        }
    }

    fn visit_item_mut(&mut self, item: &mut Item) {
        let attrs = match item {
            Item::Const(item) => &item.attrs,
            Item::Enum(item) => &item.attrs,
            Item::ExternCrate(item) => &item.attrs,
            Item::Fn(item) => &item.attrs,
            Item::ForeignMod(item) => &item.attrs,
            Item::Impl(item) => &item.attrs,
            Item::Macro(item) => &item.attrs,
            Item::Mod(item) => &item.attrs,
            Item::Static(item) => &item.attrs,
            Item::Struct(item) => &item.attrs,
            Item::Trait(item) => &item.attrs,
            Item::TraitAlias(item) => &item.attrs,
            Item::Type(item) => &item.attrs,
            Item::Union(item) => &item.attrs,
            Item::Use(item) => &item.attrs,
            _ => return,
        };
        if test_attributes(attrs) {
            let test = std::mem::replace(item, Item::Verbatim(Default::default()));
            self.tests.push(test.into_token_stream().to_string());
        } else {
            syn::visit_mut::visit_item_mut(self, item);
        }
    }
}

fn test_attributes(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("test")
            || (attr.path().is_ident("cfg")
                && attr
                    .parse_args::<Meta>()
                    .is_ok_and(|meta| needs_test(&meta)))
    })
}

fn needs_test(meta: &Meta) -> bool {
    match meta {
        Meta::Path(path) => path.is_ident("test"),
        Meta::List(list) if list.path.is_ident("all") || list.path.is_ident("any") => {
            let Ok(items) =
                list.parse_args_with(Punctuated::<Meta, syn::Token![,]>::parse_terminated)
            else {
                return false;
            };
            let mut items = items.into_iter();
            if list.path.is_ident("all") {
                items.any(|item| needs_test(&item))
            } else {
                items.len() != 0 && items.all(|item| needs_test(&item))
            }
        }
        _ => false,
    }
}
