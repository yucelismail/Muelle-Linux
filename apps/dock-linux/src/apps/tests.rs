use std::path::Path;

use muelle_config::DockGroup;
use muelle_xdg::Locale;

use super::*;

/// Apps are single letters; only the programs of capital letters are there.
fn entry(id: &str) -> Option<DesktopEntry> {
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=The {id}\nIcon=icon-{id}\nDBusActivatable={}\n",
        id.chars().all(char::is_uppercase)
    );
    DesktopEntry::parse(text.as_bytes(), Path::new(id), &Locale::default()).ok()
}

fn path() -> &'static OsStr {
    OsStr::new("/nonexistent")
}

/// `|` is a separator, `g` a group of Y and Z, and `x` not known at all.
fn config(pinned: &str, recent: &str) -> Config {
    let ids = |text: &str| -> Vec<String> {
        text.chars()
            .enumerate()
            .map(|(index, id)| match id {
                '|' => format!("muelle:separator:{index}"),
                'g' => "muelle:group:1".to_owned(),
                app => app.to_string(),
            })
            .collect()
    };
    let group = DockGroup {
        id: "muelle:group:1".into(),
        apps: vec!["Y".into(), "Z".into()],
    };
    Config {
        pinned: ids(pinned),
        recent: ids(recent),
        groups: if pinned.contains('g') {
            vec![group]
        } else {
            Vec::new()
        },
        ..Config::default()
    }
}

fn all() -> Catalog {
    let ids = ["A", "B", "C", "D", "E", "Y", "Z", "a", "b"];
    let entries = ids
        .iter()
        .filter_map(|&id| Some((id.to_owned(), entry(id)?)));
    Catalog::all(&entries.collect(), path())
}

fn start(config: &Config) -> Apps {
    let find = |id: &str| entry(id).filter(|_| id != "x");
    Apps::new(config, path(), find)
}

/// With all apps known.
fn apps(pinned: &str, recent: &str) -> Apps {
    let mut apps = start(&config(pinned, recent));
    apps.set_catalog(all());
    apps
}

fn open(apps: &mut Apps, windows: &[&str]) -> bool {
    apps.follow((1..).zip(windows.iter().copied()))
}

/// A letter for each app, with a `.` after what is open.
fn shown(apps: &Apps) -> String {
    let mut shown = String::new();
    for slot in apps.list() {
        let (text, running) = match slot {
            Slot::Separator => ("|", false),
            Slot::Box { running } => ("g", *running),
            Slot::App { icon, running, .. } => {
                let icon = icon.as_deref().unwrap_or("?");
                let letter = icon.strip_prefix("icon-");
                (letter.unwrap_or("?"), *running)
            }
        };
        shown.push_str(text);
        if running {
            shown.push('.');
        }
    }
    shown
}

#[test]
fn everything_installed_has_its_place() {
    for (pinned, expected) in [
        ("AB|gC", "AB|gC"),
        ("AxB", "AB"),
        ("AaB", "AB"),
        // As on Windows, a separator is only shown between two things.
        ("|A||B|", "A|B"),
        ("x|A", "A"),
        ("A|x", "A"),
        ("A|x|B", "A|B"),
        ("A|xB", "A|B"),
        ("A|x|g", "A|g"),
        // The room of one icon.
        ("", "g"),
        ("|", "g"),
        ("x|a", "g"),
    ] {
        assert_eq!(shown(&start(&config(pinned, ""))), expected, "{pinned}");
    }
}

#[test]
fn an_app_pinned_twice_has_one_icon_and_one_name() {
    let apps = start(&config("ABAxxb", ""));
    assert_eq!(shown(&apps), "ABA");
    let texts = |texts: Vec<Arc<str>>| texts.join(",");
    assert_eq!(texts(apps.icons()), "icon-A,icon-B");
    assert_eq!(texts(apps.names()), "The A,The B");
    assert_eq!(apps.hidden(), ["x", "b"]);
}

#[test]
fn open_apps_follow_the_pinned_ones_and_closed_ones_come_last() {
    let mut apps = apps("AB", "");
    assert!(open(&mut apps, &["C", "A", "C", "D"]));
    assert_eq!(shown(&apps), "A.B|C.D.");
    assert!(!open(&mut apps, &["C", "A", "D"]), "one window less");
    assert!(open(&mut apps, &["A", "D"]));
    assert_eq!(shown(&apps), "A.B|D.|C");
    assert!(open(&mut apps, &["D", "C"]));
    assert_eq!(shown(&apps), "AB|D.C.");
}

#[test]
fn the_settings_decide_what_is_shown() {
    let mut config = config("A", "E");
    config.show_recents = false;
    config.separate_pinned = false;
    let mut apps = start(&config);
    apps.set_catalog(all());
    open(&mut apps, &["B"]);
    assert_eq!(shown(&apps), "AB.");
    open(&mut apps, &[]);
    assert_eq!(shown(&apps), "A");
}

#[test]
fn windows_wait_until_all_apps_are_known() {
    let mut apps = start(&config("A", "E"));
    assert!(!open(&mut apps, &["A", "B"]));
    assert_eq!(shown(&apps), "A|E");
    apps.set_catalog(all());
    assert!(open(&mut apps, &["A", "B"]));
    assert_eq!(shown(&apps), "A.|B.|E");
}

#[test]
fn without_a_list_of_all_apps_windows_are_shown_all_the_same() {
    let mut apps = start(&config("A", ""));
    apps.give_up();
    assert!(open(&mut apps, &["B"]));
    assert_eq!(shown(&apps), "A|?.");
    apps.set_catalog(all());
    apps.give_up();
    open(&mut apps, &["B"]);
    assert_eq!(shown(&apps), "A|B.");
}

#[test]
fn an_app_without_its_program_does_not_push_out_a_recent_one() {
    let mut apps = apps("A", "BCD");
    open(&mut apps, &["b"]);
    assert_eq!(shown(&apps), "A|b.|BCD");
    open(&mut apps, &[]);
    assert_eq!(shown(&apps), "A|BCD");
}

#[test]
fn a_helper_is_shown_but_not_remembered() {
    let mut apps = apps("A", "B");
    if let Some(app) = apps.catalog.apps.get_mut("C") {
        app.lasting = false;
    }
    open(&mut apps, &["C"]);
    assert_eq!(shown(&apps), "A|C.|B");
    open(&mut apps, &[]);
    assert_eq!(shown(&apps), "A|B");
}

#[test]
fn recent_apps_that_are_gone_take_no_place() {
    let mut apps = apps("A", "xBC");
    open(&mut apps, &["D"]);
    open(&mut apps, &[]);
    assert_eq!(shown(&apps), "A|DBC");
}

#[test]
fn the_first_drawing_has_what_comes_from_a_broken_group_and_the_recent_ones() {
    let mut config = config("Ag", "B");
    config.pinned.pop();
    let apps = start(&config);
    assert_eq!(shown(&apps), "AYZ|B");
    assert!(apps.hidden().is_empty());
}

#[test]
fn a_window_of_no_app_has_a_place_but_is_not_remembered() {
    let mut apps = apps("A", "");
    assert!(open(
        &mut apps,
        &["odd\u{202E}one", "odd\u{202E}one", "", " "]
    ));
    assert_eq!(shown(&apps), "A|?.?.?.");
    // Those without an app ID have no name either.
    assert_eq!(apps.names().join(","), "The A,oddone");
    assert_eq!(apps.icons().join(","), "icon-A,application-x-executable");
    // The app ID comes late.
    assert!(open(&mut apps, &["odd\u{202E}one", "B"]));
    assert_eq!(shown(&apps), "A|?.B.");
    assert!(open(&mut apps, &[]));
    assert_eq!(shown(&apps), "A|B");
}

#[test]
fn an_open_app_is_shown_even_if_its_program_is_gone() {
    let mut apps = apps("aA", "");
    assert_eq!(shown(&apps), "A");
    assert!(open(&mut apps, &["a", "b"]));
    assert_eq!(shown(&apps), "a.A|b.");
    assert!(open(&mut apps, &[]));
    assert_eq!(shown(&apps), "A");
}

#[test]
fn a_group_has_the_dot_of_its_apps() {
    let mut apps = apps("Ag", "");
    assert!(open(&mut apps, &["Z"]));
    assert_eq!(shown(&apps), "Ag.");
    assert!(!open(&mut apps, &["Z", "Y"]));
}
