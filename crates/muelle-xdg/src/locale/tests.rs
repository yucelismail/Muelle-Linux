use super::*;

fn tags(vars: &[(&str, &str)]) -> Vec<String> {
    Locale::new(|name| {
        vars.iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_owned())
    })
    .tags
}

#[test]
fn tags_follow_the_order_of_the_specification() {
    for (value, expected) in [
        ("sr_YU@Latn", &["sr_YU@Latn", "sr_YU", "sr@Latn", "sr"][..]),
        (
            "sr_YU.UTF-8@Latn",
            &["sr_YU@Latn", "sr_YU", "sr@Latn", "sr"],
        ),
        ("tr_TR.UTF-8", &["tr_TR", "tr"]),
        ("sr@Latn", &["sr@Latn", "sr"]),
        ("tr", &["tr"]),
    ] {
        assert_eq!(tags(&[("LANG", value)]), expected, "{value}");
    }
}

#[test]
fn the_most_specific_variable_wins_and_empty_ones_do_not_count() {
    let all = [("LC_ALL", "tr"), ("LC_MESSAGES", "de"), ("LANG", "fr")];
    assert_eq!(tags(&all), ["tr"]);
    assert_eq!(tags(&all[1..]), ["de"]);
    assert_eq!(tags(&all[2..]), ["fr"]);
    let empty = [("LC_ALL", ""), ("LC_MESSAGES", ""), ("LANG", "fr")];
    assert_eq!(tags(&empty), ["fr"]);
}

#[test]
fn the_language_list_replaces_the_locale_without_repeating_tags() {
    let vars = [("LANGUAGE", "de_AT::de:_US:fr"), ("LANG", "tr_TR.UTF-8")];
    assert_eq!(tags(&vars), ["de_AT", "de", "fr"]);
}

#[test]
fn the_c_locale_means_no_translation() {
    assert!(tags(&[]).is_empty());
    for value in ["C", "POSIX", "C.UTF-8"] {
        let vars = [("LANGUAGE", "de"), ("LANG", value)];
        assert!(tags(&vars).is_empty(), "{value}");
    }
}

/// As GLib does, which takes only `C` for a language without translations.
#[test]
fn no_language_after_c_is_used() {
    for (list, expected) in [
        ("C:de", &[][..]),
        ("C.UTF-8:de", &[]),
        ("fr:C:de", &["fr"]),
        ("de:C", &["de"]),
        ("POSIX:de", &["de"]),
        (":de", &["de"]),
    ] {
        let vars = [("LANGUAGE", list), ("LANG", "tr_TR.UTF-8")];
        assert_eq!(tags(&vars), expected, "{list}");
    }
}

#[test]
fn the_encoding_of_a_key_is_dropped() {
    assert_eq!(without_encoding("sr.UTF-8@latin"), "sr@latin");
    assert_eq!(without_encoding("tr_TR.ISO-8859-9"), "tr_TR");
    assert_eq!(without_encoding("ca@valencia"), "ca@valencia");
}

#[test]
fn from_env_reads_the_real_environment() {
    assert_eq!(Locale::from_env(), Locale::new(|name| env::var(name).ok()));
}
