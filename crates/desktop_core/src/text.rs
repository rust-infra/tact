//! One locale switch for the small inline strings that are not in the catalog.
//!
//! The desktop catalog covers user-facing chrome; the actor and its projections
//! also build a few strings that only exist in the desktop core. Keeping the
//! match in one place means those call sites cannot drift on `En`/`Zh`.

use crate::CatalogLocale;

pub(crate) fn localized<'a>(locale: CatalogLocale, en: &'a str, zh: &'a str) -> &'a str {
    match locale {
        CatalogLocale::En => en,
        CatalogLocale::Zh => zh,
    }
}
