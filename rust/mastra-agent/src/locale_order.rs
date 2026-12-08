//! JS `localeCompare` (default ICU collation, en-US) as the original's catalog sort uses it.
//! Byte order differs: ICU compares case-insensitively first, then breaks ties by case.

use std::cmp::Ordering;
use std::sync::LazyLock;

use icu_collator::{Collator, CollatorBorrowed};
use icu_locale::locale;

use crate::model_catalog::CatalogError;

static COLLATION: LazyLock<Result<CollatorBorrowed<'static>, String>> = LazyLock::new(|| {
    Collator::try_new(locale!("en-US").into(), Default::default())
        .map_err(|error| error.to_string())
});

/// The en-US collator; `Err` only when the baked collation data is missing.
pub fn collator() -> Result<&'static CollatorBorrowed<'static>, CatalogError> {
    COLLATION
        .as_ref()
        .map_err(|error| CatalogError(format!("collation data unavailable: {error}")))
}

/// The model-catalog sort key: provider first (`localeCompare`), then id when providers are
/// strictly equal, as in the original's `a.provider === b.provider ? ... : ...` comparator.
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

/// `a.localeCompare(b)` for two strings.
pub fn js_locale_compare(a: &str, b: &str) -> Result<Ordering, CatalogError> {
    Ok(collator()?.compare(a, b))
}

/// The catalog comparator over `(provider, id)` pairs.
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
