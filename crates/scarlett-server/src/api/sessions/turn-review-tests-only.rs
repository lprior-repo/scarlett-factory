use std::collections::{BTreeMap, BTreeSet};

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
    pub(super) conditional_ignore: Vec<String>,
}

pub(super) fn requires_mutation(
    change: &ReviewChange,
    mut read: impl FnMut(&str, &str) -> Result<String, String>,
    diff: &mut TestDiff,
) -> bool {
    let mut required = change.truncated;
    let mut manifests = BTreeMap::new();
    for (index, section) in change.diff.split("\ndiff --git ").enumerate() {
        if section.is_empty() {
            continue;
        }
        if index >= 64 {
            return true;
        }
        let mut lines = section.lines().skip(1).take_while(|line| !line.starts_with("@@"));
        let Some(before) = lines.find_map(|line| side(line, "--- ")) else {
            required = true;
            continue;
        };
        let Some(after) = lines.find_map(|line| side(line, "+++ ")) else {
            required = true;
            continue;
        };
        let Some(path) = after.or(before) else {
            required = true;
            continue;
        };
        if !before.into_iter().chain(after).all(|path| path.ends_with(".rs")) {
            continue;
        }
        let mut project = |path: Option<&str>, revision: &str| match path {
            Some(path) => read(revision, path).ok().and_then(|source| rust_parts(&source)),
            None => Some(RustParts::default()),
        };
        let (Some(old), Some(new)) = (project(before, &change.base), project(after, &change.head))
        else {
            required = true;
            continue;
        };
        let old_path = before.unwrap_or(path);
        let before = source_identity(before, &change.base, &old.named, &mut manifests, &mut read);
        let after = source_identity(after, &change.head, &new.named, &mut manifests, &mut read);
        let test_path = [before.as_ref(), after.as_ref()].into_iter().flatten().any(|source| {
            source.targets.iter().any(|target| target.kind == "test")
        }) || is_test_path(old_path) || is_test_path(path);
        let compare_changes = test_path || change.truncated || old.production == new.production;
        required |= compare_changes && (test_path || old.tests != new.tests);
        match (before, after) {
            (Some(old_key), Some(new_key)) if old_key != new_key => {
                diff.compare(old_key, old.named, BTreeMap::new(), compare_changes);
                diff.compare(new_key, BTreeMap::new(), new.named, compare_changes);
            }
            (old_key, new_key) => if let Some(key) = new_key.or(old_key) {
                diff.compare(key, old.named, new.named, compare_changes);
            },
        }
    }
    required
}

type Manifests = BTreeMap<(String, String), Option<toml::Value>>;

#[derive(PartialEq, Eq)]
struct TestSource<'a> {
    path: &'a str,
    targets: Vec<CargoTarget>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct CargoTarget {
    package: String,
    kind: &'static str,
    name: String,
}

fn source_identity<'a>(
    path: Option<&'a str>,
    revision: &str,
    tests: &BTreeMap<String, NamedTest>,
    manifests: &mut Manifests,
    read: &mut impl FnMut(&str, &str) -> Result<String, String>,
) -> Option<TestSource<'a>> {
    let path = path.filter(|_| !tests.is_empty())?;
    let mut directory = std::path::Path::new(path).parent();
    for _ in 0..16 {
        let Some(dir) = directory else { break };
        let manifest_path = dir.join("Cargo.toml").to_str()?.to_owned();
        let manifest = manifests.entry((revision.to_owned(), manifest_path.clone())).or_insert_with(|| {
            read(revision, &manifest_path).ok()?.parse::<toml::Value>().ok()
        });
        if let Some(manifest) = manifest
            && let Some(package) = manifest.get("package").and_then(|package| package.get("name")).and_then(toml::Value::as_str)
        {
            let relative = std::path::Path::new(path).strip_prefix(dir).ok()?.to_str()?;
            return Some(TestSource { path, targets: cargo_targets(manifest, package, relative) });
        }
        directory = dir.parent();
    }
    Some(TestSource { path, targets: Vec::new() })
}

fn cargo_targets(manifest: &toml::Value, package: &str, path: &str) -> Vec<CargoTarget> {
    let mut targets = BTreeSet::new();
    let mut add = |kind: &'static str, name: &str| {
        targets.insert(CargoTarget { package: package.to_owned(), kind, name: name.to_owned() });
    };
    for kind in ["test", "bin", "example", "bench"] {
        for target in manifest.get(kind).and_then(toml::Value::as_array).into_iter().flatten() {
            if target.get("path").and_then(toml::Value::as_str) == Some(path)
                && let Some(name) = target.get("name").and_then(toml::Value::as_str)
            {
                add(kind, name);
            }
        }
    }
    let lib = manifest.get("lib");
    if lib.and_then(|lib| lib.get("path")).and_then(toml::Value::as_str).map_or(path == "src/lib.rs", |root| root == path) {
        let name = lib.and_then(|lib| lib.get("name")).and_then(toml::Value::as_str);
        let default = package.replace('-', "_");
        add("lib", name.unwrap_or(&default));
    }
    if path == "src/main.rs" && auto_target(manifest, "autobins") {
        add("bin", package);
    }
    for (prefix, kind, setting) in [("tests/", "test", "autotests"), ("src/bin/", "bin", "autobins"), ("examples/", "example", "autoexamples"), ("benches/", "bench", "autobenches")] {
        if auto_target(manifest, setting)
            && let Some(file) = path.strip_prefix(prefix)
            && let Some(name) = file.strip_suffix("/main.rs").or_else(|| file.strip_suffix(".rs"))
            && !name.contains('/')
        {
            add(kind, name);
        }
    }
    if targets.is_empty() {
        return vec![CargoTarget {
            package: package.to_owned(),
            kind: "source",
            name: package.to_owned(),
        }];
    }
    targets.into_iter().collect()
}

fn auto_target(manifest: &toml::Value, setting: &str) -> bool {
    manifest.get("package").and_then(|package| package.get(setting)).and_then(toml::Value::as_bool) != Some(false)
}

impl TestSource<'_> {
    fn test_name(&self, name: &str) -> String {
        if self.targets.is_empty() {
            return format!("{}::{name}", self.path);
        }
        let targets = self.targets.iter().map(|target| format!("{}/{}:{}", target.package, target.kind, target.name)).collect::<Vec<_>>().join(", ");
        format!("{targets} ({})::{name}", self.path)
    }
}

impl TestDiff {
    fn compare(
        &mut self,
        source: TestSource<'_>,
        before: BTreeMap<String, NamedTest>,
        after: BTreeMap<String, NamedTest>,
        compare_changes: bool,
    ) {
        for name in before.keys().filter(|name| !after.contains_key(*name)) {
            self.removed.push(source.test_name(name));
        }
        for (name, test) in after {
            let previous = before.get(&name);
            if !previous.is_some_and(|test| test.ignore.always) {
                if test.ignore.always {
                    self.ignored.push(source.test_name(&name));
                } else if test.ignore.conditions.iter().any(|conditions| {
                    !previous.is_some_and(|test| test.ignore.conditions.contains(conditions))
                }) {
                    self.conditional_ignore.push(source.test_name(&name));
                }
            }
            if compare_changes && !previous.is_some_and(|old| old.tokens == test.tokens) {
                self.changed.push(name);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct RustParts {
    pub(super) production: String,
    pub(super) tests: Vec<String>,
    named: BTreeMap<String, NamedTest>,
}

struct NamedTest {
    tokens: String,
    ignore: Ignore,
}

#[derive(Default)]
struct Ignore {
    always: bool,
    conditions: BTreeSet<Vec<String>>,
}

fn ignore_attributes(attrs: &[Attribute]) -> Ignore {
    let mut ignore = Ignore::default();
    let mut pending = Vec::new();
    for attr in attrs {
        if attr.path().is_ident("ignore") {
            ignore.always = true;
            return ignore;
        }
        if attr.path().is_ident("cfg_attr")
            && let Meta::List(list) = &attr.meta
        {
            pending.push((list.clone(), Vec::new()));
        }
    }
    while let Some((list, mut conditions)) = pending.pop() {
        let Ok(items) = list.parse_args_with(Punctuated::<Meta, syn::Token![,]>::parse_terminated)
        else {
            continue;
        };
        let mut items = items.into_iter();
        let Some(condition) = items.next() else {
            continue;
        };
        conditions.push(condition.into_token_stream().to_string());
        for attr in items {
            if attr.path().is_ident("ignore") {
                ignore.conditions.insert(conditions.clone());
            } else if let Meta::List(list) = attr
                && list.path.is_ident("cfg_attr")
            {
                pending.push((list, conditions.clone()));
            }
        }
    }
    ignore
}

pub(super) fn rust_parts(source: &str) -> Option<RustParts> {
    let mut file = syn::parse_file(source).ok()?;
    let mut visitor = StripTests::default();
    let mut named = BTreeMap::new();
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
    named: &mut BTreeMap<String, NamedTest>,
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
                    NamedTest {
                        tokens: function.to_token_stream().to_string(),
                        ignore: ignore_attributes(&function.attrs),
                    },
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
