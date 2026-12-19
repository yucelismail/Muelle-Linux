//! Which translation of a desktop entry key to use.

use std::env;

/// Locale tags to look for, best first, such as `pt_BR` and then `pt`. Empty
/// means the value without a translation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Locale {
    tags: Vec<String>,
}

impl Locale {
    /// Follows the same order as gettext and GLib, so names match the rest of
    /// the desktop: `LC_ALL`, `LC_MESSAGES` or `LANG` picks the language, and
    /// the list in `LANGUAGE` goes before it.
    #[must_use]
    pub fn from_env() -> Self {
        Self::new(|name| env::var(name).ok())
    }

    #[must_use]
    pub fn new(var: impl Fn(&str) -> Option<String>) -> Self {
        let set = |name| var(name).filter(|value| !value.is_empty());
        let messages = set("LC_ALL")
            .or_else(|| set("LC_MESSAGES"))
            .or_else(|| set("LANG"))
            .unwrap_or_default();
        let mut tags = Vec::new();
        // The C locale asks for untranslated text; LANGUAGE does not change it.
        if !is_untranslated(&messages) {
            let languages = set("LANGUAGE").unwrap_or_default();
            for name in languages.split(':').chain([messages.as_str()]) {
                if is_untranslated(name) {
                    continue;
                }
                for tag in matching_order(name) {
                    if !tags.contains(&tag) {
                        tags.push(tag);
                    }
                }
            }
        }
        Self { tags }
    }

    #[must_use]
    pub fn tags(&self) -> &[String] {
        &self.tags
    }
}

fn is_untranslated(name: &str) -> bool {
    matches!(split(name).0, "" | "C" | "POSIX")
}

/// `lang_COUNTRY.ENCODING@MODIFIER` as `lang_COUNTRY` and `MODIFIER`.
fn split(name: &str) -> (&str, Option<&str>) {
    let (rest, modifier) = match name.split_once('@') {
        Some((rest, modifier)) => (rest, Some(modifier)),
        None => (name, None),
    };
    let base = rest.split_once('.').map_or(rest, |(base, _)| base);
    (base, modifier)
}

/// The order in table 1 of the Desktop Entry specification.
fn matching_order(name: &str) -> Vec<String> {
    let (base, modifier) = split(name);
    let language = base.split_once('_').map(|(language, _)| language);
    let mut tags = Vec::new();
    for base in [Some(base), language].into_iter().flatten() {
        if let Some(modifier) = modifier {
            tags.push(format!("{base}@{modifier}"));
        }
        tags.push(base.to_owned());
    }
    tags
}

/// A key's tag without its encoding, which is ignored when matching.
pub(crate) fn without_encoding(tag: &str) -> String {
    match split(tag) {
        (base, Some(modifier)) => format!("{base}@{modifier}"),
        (base, None) => base.to_owned(),
    }
}

#[cfg(test)]
mod tests;
