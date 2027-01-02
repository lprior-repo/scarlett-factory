use quote::ToTokens;

pub(super) fn matches(source: &str, pattern: &str) -> bool {
    let Ok(file) = syn::parse_file(source) else {
        return false;
    };
    let Ok(pattern) = syn::parse_str::<syn::Item>(pattern) else {
        return false;
    };
    let expected = pattern.into_token_stream().to_string();
    file.items.into_iter().any(|item| item.into_token_stream().to_string() == expected)
}

pub(super) fn symbol(source: &str, name: &str) -> bool {
    let Ok(file) = syn::parse_file(source) else {
        return false;
    };
    file.items.iter().any(|item| match item {
        syn::Item::Fn(value) => value.sig.ident == name,
        syn::Item::Struct(value) => value.ident == name,
        syn::Item::Enum(value) => value.ident == name,
        syn::Item::Trait(value) => value.ident == name,
        syn::Item::Type(value) => value.ident == name,
        syn::Item::Const(value) => value.ident == name,
        syn::Item::Static(value) => value.ident == name,
        syn::Item::Mod(value) => value.ident == name,
        _ => false,
    })
}
