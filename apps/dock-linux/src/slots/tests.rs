use std::path::Path;

use muelle_xdg::Locale;

use super::*;

/// `|` is a separator, `g` a group, and only capital letters are installed.
fn slots(pinned: &str) -> Slots {
    let ids: Vec<String> = pinned
        .chars()
        .map(|id| match id {
            '|' => "muelle:separator:1".to_owned(),
            'g' => "muelle:group:1".to_owned(),
            app => app.to_string(),
        })
        .collect();
    Slots::new(&ids, OsStr::new("/nonexistent"), |id| {
        if id == "x" {
            return None;
        }
        // Found, but only capital letters are installed.
        let text = format!(
            "[Desktop Entry]\nType=Application\nName={id}\nIcon=icon-{id}\nDBusActivatable={}\n",
            id.chars().all(char::is_uppercase)
        );
        DesktopEntry::parse(text.as_bytes(), Path::new(id), &Locale::default()).ok()
    })
}

fn shown(pinned: &str) -> String {
    let slots = slots(pinned);
    let icon = |index: usize| slots.icons[index].as_deref().map(|icon| &icon[5..]);
    let slots = slots.list.iter().map(|slot| match slot {
        Slot::Separator => "|",
        Slot::Box => "g",
        Slot::App(index) => icon(*index).unwrap_or("?"),
    });
    slots.collect()
}

#[test]
fn everything_installed_has_its_place() {
    assert_eq!(shown("AB|gC"), "AB|gC");
    // Separators are left as the user has them.
    assert_eq!(shown("|A||B|"), "|A||B|");
    assert_eq!(shown("|"), "|");
}

#[test]
fn what_is_not_installed_has_none() {
    for (pinned, expected) in [
        ("AxB", "AB"),
        ("AaB", "AB"),
        ("x|A", "A"),
        ("A|x", "A"),
        ("A|x|B", "A|B"),
        ("A|xy|x|B", "A|B"),
        ("A|x|x|", "A"),
        ("Ax|B", "A|B"),
        ("A|xB", "A|B"),
        ("A|x|g", "A|g"),
        ("|xA", "|A"),
    ] {
        assert_eq!(shown(pinned), expected, "{pinned}");
    }
}

#[test]
fn a_dock_without_icons_keeps_the_room_of_one() {
    for pinned in ["", "x", "x|a", "|x|"] {
        assert_eq!(shown(pinned), "g", "{pinned}");
    }
}

#[test]
fn an_app_pinned_twice_has_one_icon() {
    let slots = slots("ABAxx");
    assert_eq!(slots.list, [Slot::App(0), Slot::App(1), Slot::App(0)]);
    assert_eq!(slots.icons.len(), 2);
    assert_eq!(slots.hidden, ["x"]);
}

#[test]
fn a_name_belongs_to_its_icon() {
    let slots = slots("A|xBAgC");
    assert_eq!(slots.names, ["A", "B", "C"]);
    assert_eq!(slots.names.len(), slots.icons.len());
}
