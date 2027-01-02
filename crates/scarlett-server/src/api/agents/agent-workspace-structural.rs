use quote::ToTokens;

enum Declaration<'a> {
    Item(&'a syn::Item),
    Member(&'a syn::ImplItem),
}

fn search(source: &str, accepts: impl FnMut(Declaration<'_>) -> bool) -> bool {
    let Ok(file) = syn::parse_file(source) else {
        return false;
    };
    visit(&file, accepts)
}

fn visit(file: &syn::File, mut accepts: impl FnMut(Declaration<'_>) -> bool) -> bool {
    let mut scopes = vec![file.items.iter()];
    while let Some(scope) = scopes.last_mut() {
        let Some(item) = scope.next() else {
            scopes.pop();
            continue;
        };
        if accepts(Declaration::Item(item)) {
            return true;
        }
        match item {
            syn::Item::Mod(module) => {
                if let Some((_, items)) = &module.content {
                    scopes.push(items.iter());
                }
            }
            syn::Item::Impl(block) => {
                if block.items.iter().any(|member| accepts(Declaration::Member(member))) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

pub(super) fn matches(source: &str, pattern: &str) -> bool {
    let expected = match syn::parse_str::<syn::Item>(pattern) {
        Ok(item) => item.into_token_stream(),
        Err(_) => match syn::parse_str::<syn::ImplItem>(pattern) {
            Ok(member) => member.into_token_stream(),
            Err(_) => return false,
        },
    }.to_string();
    search(source, |declaration| match declaration {
        Declaration::Item(item) => item.to_token_stream().to_string() == expected,
        Declaration::Member(member) => member.to_token_stream().to_string() == expected,
    })
}

pub(super) fn symbol(source: &str, name: &str) -> bool {
    search(source, |declaration| named(&declaration, name))
}

fn named(declaration: &Declaration<'_>, name: &str) -> bool {
    match declaration {
        Declaration::Item(item) => match item {
            syn::Item::Fn(value) => value.sig.ident == name,
            syn::Item::Struct(value) => value.ident == name,
            syn::Item::Enum(value) => value.ident == name,
            syn::Item::Trait(value) => value.ident == name,
            syn::Item::Type(value) => value.ident == name,
            syn::Item::Const(value) => value.ident == name,
            syn::Item::Static(value) => value.ident == name,
            syn::Item::Mod(value) => value.ident == name,
            _ => false,
        },
        Declaration::Member(member) => match member {
            syn::ImplItem::Fn(value) => value.sig.ident == name,
            syn::ImplItem::Const(value) => value.ident == name,
            syn::ImplItem::Type(value) => value.ident == name,
            _ => false,
        },
    }
}

pub(super) fn locations(file: &syn::File, name: Option<&str>, pattern: Option<&str>) -> (Option<usize>, Option<usize>) {
    use syn::spanned::Spanned;
    let expected = pattern.and_then(|p| syn::parse_str::<syn::Item>(p).ok())
        .map(|item| item.into_token_stream().to_string());
    let mut symbol = None;
    let mut shape = None;
    visit(file, |declaration| {
        let line = || match &declaration {
            Declaration::Item(item) => item.span().start().line,
            Declaration::Member(member) => member.span().start().line,
        };
        if symbol.is_none() && name.is_some_and(|n| named(&declaration, n)) {
            symbol = Some(line());
        }
        if shape.is_none() && let Some(tokens) = &expected {
            let actual = match &declaration {
                Declaration::Item(item) => item.to_token_stream(),
                Declaration::Member(member) => member.to_token_stream(),
            };
            if actual.to_string() == *tokens { shape = Some(line()); }
        }
        (name.is_none() || symbol.is_some()) && (pattern.is_none() || shape.is_some())
    });
    (symbol, shape)
}

#[cfg(test)]
#[test]
fn workspace_search_finds_nested_declarations_and_methods_but_not_local_functions() {
    let source = r#"
        mod outer {
            mod inner {
                pub struct Record;
                impl Record {
                    pub fn id(&self) -> usize { 42 }
                    fn work() { fn hidden() {} }
                }
            }
        }
    "#;
    assert!(symbol(source, "Record"));
    assert!(symbol(source, "id"));
    assert!(matches(source, "pub struct Record;"));
    assert!(matches(source, "pub fn id(&self)->usize {42}"));
    assert!(!matches(source, "pub fn id(&self)->usize {43}"));
    assert!(!symbol(source, "hidden"));
    assert!(!matches(source, "fn hidden() {}"));
}
