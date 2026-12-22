use std::cmp::Ordering;
use std::sync::LazyLock;

use icu_collator::{Collator, CollatorBorrowed};
use icu_locale::locale;

use crate::agents::model_catalog::CatalogError;

static COLLATION: LazyLock<Result<CollatorBorrowed<'static>, String>> = LazyLock::new(|| {
    Collator::try_new(locale!("en-US").into(), Default::default())
        .map_err(|error| error.to_string())
});

pub fn collator() -> Result<&'static CollatorBorrowed<'static>, CatalogError> {
    COLLATION
        .as_ref()
        .map_err(|error| CatalogError(format!("collation data unavailable: {error}")))
}

pub fn catalog_order(
    collation: &CollatorBorrowed<'_>,
    a_provider: &str,
    a_id: &str,
    b_provider: &str,
    b_id: &str,
) -> Ordering {
    if a_provider == b_provider {
        collation.compare(a_id, b_id)
    } else {
        collation.compare(a_provider, b_provider)
    }
}

pub fn js_locale_compare(a: &str, b: &str) -> Result<Ordering, CatalogError> {
    Ok(collator()?.compare(a, b))
}

pub fn js_catalog_order(
    a_provider: &str,
    a_id: &str,
    b_provider: &str,
    b_id: &str,
) -> Result<Ordering, CatalogError> {
    Ok(catalog_order(
        collator()?,
        a_provider,
        a_id,
        b_provider,
        b_id,
    ))
}
