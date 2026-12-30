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
    let windows = windows.iter().zip(1..);
    apps.follow(windows.map(|(app_id, number)| window(number, app_id, None)))
}

/// On the desktop that is shown, and on no known output.
fn window(number: u64, app_id: &str, pid: Option<u32>) -> Open<'_> {
    Open {
        number,
        parent: None,
        app_id,
        pid,
        here: true,
        outputs: &[],
        attention: false,
        minimized: false,
    }
}

/// A letter for each app, with a `.` after what is open.
fn shown(apps: &Apps) -> String {
    shown_on(apps, None)
}

fn shown_on(apps: &Apps, output: Option<&str>) -> String {
    let mut shown = String::new();
    for slot in apps.list(output) {
        let (text, running) = match slot {
            Slot::Separator(_) => ("|", false),
            Slot::Box { running, .. } => ("g", *running),
            Slot::App { id, icon, dots, .. } => {
                // A click finds what the dots are for.
                let running = *dots > 0;
                assert_eq!(apps.windows_of(id, output).next().is_some(), running);
                let icon = icon.as_deref().unwrap_or("?");
                let letter = icon.strip_prefix("icon-");
                (letter.unwrap_or("?"), running)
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
    assert!(open(&mut apps, &["C", "A", "D"]), "one dot less");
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
fn an_app_that_is_gone_for_a_moment_comes_back() {
    let mut apps = apps("AB", "CDE");
    let before = apps.lists();
    apps.set_catalog(Catalog::all(&BTreeMap::new(), path()));
    assert!(open(&mut apps, &[]));
    assert_eq!(shown(&apps), "g");
    assert_eq!(apps.lists(), before);
    apps.set_catalog(all());
    assert!(open(&mut apps, &[]));
    assert_eq!(shown(&apps), "AB|CDE");
}

#[test]
fn apps_that_are_gone_go_first_and_only_as_many_as_needed() {
    let mut apps = apps("A", "xCy");
    open(&mut apps, &["D"]);
    assert_eq!(apps.lists().recent, ["x", "C", "y"]);
    open(&mut apps, &[]);
    assert_eq!(apps.lists().recent, ["D", "x", "C"]);
    open(&mut apps, &["C", "E"]);
    open(&mut apps, &[]);
    assert_eq!(apps.lists().recent, ["E", "C", "D"]);
}

#[test]
fn the_lists_for_the_settings_are_those_of_the_dock() {
    let config = config("A|gB", "CD");
    let mut apps = start(&config);
    assert_eq!(apps.lists(), Lists::of(&config));
    apps.set_catalog(all());
    open(&mut apps, &["C", "A", "odd"]);
    assert_eq!(apps.lists().recent, ["D"]);
    open(&mut apps, &[]);
    let mut saved = Config {
        icon_size: 64,
        ..Config::default()
    };
    apps.lists().put_into(&mut saved);
    assert_eq!((saved.icon_size, &saved.pinned), (64, &config.pinned));
    assert_eq!((&saved.groups, saved.recent.len()), (&config.groups, 2));
    // What the first start finds replaces an empty dock.
    let mut first = start(&Config::default());
    first.set_catalog(all());
    first.set_lists(Lists::of(&config));
    assert!(open(&mut first, &["B"]));
    assert_eq!(shown(&first), "A|gB.|CD");
}

#[test]
fn a_process_tells_whose_window_it_is() {
    let mut entries = BTreeMap::new();
    let text = "[Desktop Entry]\nType=Application\nName=P\nIcon=icon-P\nExec=/bin/program\n";
    if let Ok(entry) = DesktopEntry::parse(text.as_bytes(), Path::new("P"), &Locale::default()) {
        entries.insert("P.desktop".to_owned(), entry);
    }
    let catalog = || Catalog::all(&entries, path());
    let process = |exe: &str| Process {
        exe: exe.into(),
        args: Vec::new(),
    };
    let mut apps = start(&Config::default());
    apps.set_catalog(catalog());
    let one = [window(1, "odd", Some(7))];
    assert!(apps.follow(one.into_iter()));
    assert_eq!(shown(&apps), "?.");
    assert_eq!(apps.take_asks(), [(1, 7)]);
    // Asked only once.
    assert!(!apps.follow(one.into_iter()));
    assert!(apps.take_asks().is_empty());
    // Of another process, or of a window that is not there.
    assert!(!apps.set_process(1, 8, Some(process("/bin/program"))));
    assert!(!apps.set_process(2, 7, Some(process("/bin/program"))));
    assert!(apps.set_process(1, 7, Some(process("/bin/program"))));
    assert!(apps.follow(one.into_iter()));
    assert_eq!(shown(&apps), "P.");
    // It is still known when the installed apps are read again.
    apps.set_catalog(catalog());
    assert!(!apps.follow(one.into_iter()));
    assert!(apps.take_asks().is_empty());
    // Another process, then none that is any app's.
    assert!(apps.follow([window(1, "odd", Some(9))].into_iter()));
    assert_eq!(apps.take_asks(), [(1, 9)]);
    assert!(apps.set_process(1, 9, Some(process("/bin/other"))));
    assert!(!apps.follow([window(1, "odd", Some(9))].into_iter()));
    assert_eq!(shown(&apps), "?.");
    // What closes is forgotten.
    apps.follow([].into_iter());
    assert!(!apps.set_process(1, 9, Some(process("/bin/program"))));
}

#[test]
fn a_process_is_not_asked_for_when_the_app_id_is_enough() {
    let mut apps = apps("A", "");
    apps.follow([window(1, "A", Some(7)), window(2, "odd", None)].into_iter());
    assert!(apps.take_asks().is_empty());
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
fn a_group_has_its_installed_apps_and_can_be_taken_apart() {
    let mut config = config("AgB", "");
    config.groups[0].apps.insert(1, "x".into());
    let mut apps = start(&config);
    // The lists may still be read anew.
    assert_eq!(apps.members("muelle:group:1", None), None);
    apps.set_catalog(all());
    let members = apps.members("muelle:group:1", None).unwrap_or_default();
    let ids: Vec<&str> = members.iter().map(|member| &*member.app).collect();
    assert_eq!(ids, ["Y", "Z"]);
    assert_eq!(
        (
            apps.members("A", None),
            apps.members("muelle:group:2", None)
        ),
        (None, None)
    );
    open(&mut apps, &[]);
    apps.dissolve("muelle:group:1");
    assert!(open(&mut apps, &[]));
    assert_eq!(shown(&apps), "AYZB");
    // What is not installed is not lost.
    let lists = apps.lists();
    assert_eq!(lists.pinned, ["A", "Y", "x", "Z", "B"]);
    assert!(lists.groups.is_empty());
}

#[test]
fn a_group_has_the_dot_of_its_apps() {
    let mut apps = apps("Ag", "");
    assert!(open(&mut apps, &["Z"]));
    assert_eq!(shown(&apps), "Ag.");
    assert!(!open(&mut apps, &["Z", "Y"]));
    // And their windows its place.
    let items = apps.windows_in(None).map(|(app, _)| apps.item_of(app));
    assert_eq!(items.collect::<Vec<_>>(), ["muelle:group:1"; 2]);
    assert_eq!(apps.item_of("A"), "A");
}

/// The icons in the picture of the first group.
fn tile(apps: &Apps, output: Option<&str>) -> Option<String> {
    apps.list(output).iter().find_map(|slot| match slot {
        Slot::Box {
            id: Some(_), icons, ..
        } => {
            let letters = icons.iter().flatten();
            Some(
                letters
                    .filter_map(|icon| icon.strip_prefix("icon-"))
                    .collect(),
            )
        }
        _ => None,
    })
}

/// The apps that a group unfolds, with a `.` after what is open.
fn unfolded(apps: &Apps, output: Option<&str>) -> String {
    let members = apps.members("muelle:group:1", output).unwrap_or_default();
    let texts = members.iter().map(|member| {
        let dot = if member.running { "." } else { "" };
        // A click finds what the dot is for.
        let own = apps.windows_of(&member.app, output).next();
        assert_eq!(own.is_some(), member.running);
        format!("{}{dot}", member.app)
    });
    texts.collect()
}

#[test]
fn a_group_shows_an_app_without_its_program_only_while_that_is_open() {
    let mut config = config("Ag", "");
    config.groups[0].apps = vec!["a".into(), "Y".into()];
    let mut apps = with(config);
    open(&mut apps, &[]);
    assert_eq!(tile(&apps, None).as_deref(), Some("Y"));
    assert_eq!(unfolded(&apps, None), "Y");
    assert!(open(&mut apps, &["a"]));
    assert_eq!(tile(&apps, None).as_deref(), Some("aY"));
    assert_eq!(unfolded(&apps, None), "a.Y");
    // It is not lost.
    assert!(open(&mut apps, &[]));
    assert_eq!(apps.lists().groups[0].apps, ["a", "Y"]);
}

#[test]
fn a_group_of_which_nothing_is_installed_has_no_place() {
    let mut config = config("Ag|B", "");
    config.groups[0].apps = vec!["a".into(), "x".into()];
    let mut apps = with(config);
    open(&mut apps, &[]);
    assert_eq!(shown(&apps), "A|B");
    assert_eq!(apps.lists().pinned.len(), 4);
    assert!(open(&mut apps, &["a"]));
    assert_eq!(shown(&apps), "Ag.|B");
}

#[test]
fn the_first_drawing_has_the_pictures_of_a_group() {
    let apps = start(&config("Ag", ""));
    assert_eq!(tile(&apps, None).as_deref(), Some("YZ"));
    assert_eq!(apps.icons().join(","), "icon-A,icon-Y,icon-Z");
}

#[test]
fn a_group_unfolds_with_the_dots_of_its_own_dock() {
    let mut config = config("g", "");
    config.dock_apps = DockApps::Display;
    let mut apps = with(config);
    open_at(&mut apps, &[("Y", true, &["one"]), ("Z", false, &["one"])]);
    assert_eq!(unfolded(&apps, Some("one")), "Y.Z");
    assert_eq!(unfolded(&apps, Some("two")), "YZ");
}

#[test]
fn an_installed_app_cannot_pass_for_something_of_the_dock() {
    let names = [
        "A",
        "muelle:group:1",
        "muelle:separator:1",
        "muelle:unmatched:A",
        "muelle:window:1",
    ];
    let entries = names
        .iter()
        .filter_map(|&id| Some((id.to_owned(), entry("A")?)));
    let left = without_own(entries.collect());
    assert_eq!(left.into_keys().collect::<Vec<_>>(), ["A"]);
    // Nor before all are known.
    let mut config = config("A", "");
    config.pinned.push("muelle:unmatched:A".into());
    let apps = Apps::new(&config, path(), |_| entry("A"));
    assert!(!apps.catalog.apps.contains_key("muelle:unmatched:A"));
}

#[test]
fn a_window_without_an_app_has_no_place_in_the_settings() {
    let mut config = config("A", "");
    let made_up = ["muelle:unmatched:odd", "muelle:window:7"];
    config.pinned.extend(made_up.map(str::to_owned));
    config.recent.extend(made_up.map(str::to_owned));
    let mut apps = with(config);
    let ids = |apps: &Apps| -> Vec<String> {
        let ids = apps.list(None).iter().filter_map(Slot::id);
        ids.map(str::to_owned).collect()
    };
    assert_eq!(ids(&apps), ["A"]);
    // While there is such a window it is shown, once.
    apps.follow([window(1, "odd", None)].into_iter());
    assert_eq!(ids(&apps), ["A", made_up[0]]);
    apps.follow([].into_iter());
    assert_eq!(ids(&apps), ["A"]);
}

/// Each with its app ID, whether it is on the desktop that is shown, and its
/// outputs.
fn open_at(apps: &mut Apps, windows: &[(&str, bool, &[&str])]) -> bool {
    let named = |outputs: &[&str]| -> Vec<String> {
        outputs.iter().map(|&output| output.to_owned()).collect()
    };
    let outputs: Vec<_> = windows.iter().map(|window| named(window.2)).collect();
    let windows = windows.iter().zip(&outputs).zip(1..);
    apps.follow(windows.map(|((&(app_id, here, _), outputs), number)| Open {
        here,
        outputs,
        ..window(number, app_id, None)
    }))
}

fn with(config: Config) -> Apps {
    let mut apps = start(&config);
    apps.set_catalog(all());
    apps
}

#[test]
fn windows_on_other_desktops_are_left_out_but_not_closed() {
    let mut apps = apps("Ag", "E");
    let at = |here| [("A", here, &[][..]), ("C", here, &[]), ("Y", here, &[])];
    assert!(open_at(&mut apps, &at(true)));
    assert_eq!(shown(&apps), "A.g.|C.|E");
    let (lists, icons, names) = (apps.lists(), apps.icons(), apps.names());
    assert!(open_at(&mut apps, &at(false)));
    assert_eq!(shown(&apps), "Ag|E");
    // Nothing to save, and nothing to draw when the user comes back.
    assert_eq!(apps.lists(), lists);
    assert_eq!((apps.icons(), apps.names()), (icons, names));
    assert!(!open_at(&mut apps, &at(false)));
    // What closes there is closed.
    assert!(open_at(&mut apps, &at(false)[..1]));
    assert_eq!(shown(&apps), "Ag|CE");
    assert_eq!(apps.lists().recent, ["C", "E"]);
}

#[test]
fn one_window_here_is_enough() {
    let mut apps = apps("Ag", "");
    let windows: [(&str, bool, &[&str]); 5] = [
        ("C", false, &[]),
        ("Z", false, &[]),
        ("C", true, &[]),
        ("Y", true, &[]),
        ("D", false, &[]),
    ];
    open_at(&mut apps, &windows);
    assert_eq!(shown(&apps), "Ag.|C.");
}

#[test]
fn the_settings_bring_in_the_windows_on_other_desktops() {
    let mut apps = with(Config {
        show_other_workspaces: true,
        ..config("A", "")
    });
    open_at(&mut apps, &[("A", false, &[]), ("C", false, &[])]);
    assert_eq!(shown(&apps), "A.|C.");
}

#[test]
fn a_pinned_app_without_its_program_is_only_there_for_a_window_that_is_shown() {
    let mut apps = apps("Aa", "");
    open_at(&mut apps, &[("a", false, &[])]);
    assert_eq!(shown(&apps), "A");
    open_at(&mut apps, &[("a", true, &[])]);
    assert_eq!(shown(&apps), "Aa.");
}

#[test]
fn every_output_has_its_own_windows_if_the_settings_say_so() {
    let windows: [(&str, bool, &[&str]); 6] = [
        ("A", true, &["one"]),
        ("C", true, &["two"]),
        ("Z", true, &["two"]),
        ("D", true, &["one", "two"]),
        ("E", true, &[]),
        ("B", false, &["one"]),
    ];
    let mut apps = with(config("Ag", "B"));
    open_at(&mut apps, &windows);
    for output in [None, Some("one"), Some("two"), Some("three")] {
        assert_eq!(shown_on(&apps, output), "A.g.|C.D.E.");
    }
    let mut apps = with(Config {
        dock_apps: DockApps::Display,
        ..config("Ag", "B")
    });
    assert_eq!(shown_on(&apps, Some("one")), "Ag|B");
    assert!(open_at(&mut apps, &windows));
    // Nobody knows where the dock is.
    assert_eq!(shown_on(&apps, None), "A.g.|C.D.E.");
    assert_eq!(shown_on(&apps, Some("one")), "A.g|D.E.");
    assert_eq!(shown_on(&apps, Some("two")), "Ag.|C.D.E.");
    assert_eq!(shown_on(&apps, Some("three")), "Ag|E.");
    assert!(!open_at(&mut apps, &windows));
    // A window on another output is news, and closes nothing.
    let lists = apps.lists();
    let mut moved = windows;
    moved[1].2 = &["one"];
    assert!(open_at(&mut apps, &moved));
    assert_eq!(shown_on(&apps, Some("one")), "A.g|C.D.E.");
    assert_eq!(shown_on(&apps, Some("two")), "Ag.|D.E.");
    assert_eq!(apps.lists(), lists);
}

#[test]
fn a_window_that_no_dock_shows_changes_nothing_when_it_moves() {
    let mut apps = with(Config {
        dock_apps: DockApps::Display,
        ..config("A", "")
    });
    // On another desktop, and one of an app that has all its dots anyway.
    let at = |output| {
        [
            ("C", false, output),
            ("D", true, &[][..]),
            ("D", true, &[][..]),
            ("D", true, &[][..]),
            ("D", true, output),
        ]
    };
    assert!(open_at(&mut apps, &at(&["one"])));
    assert!(!open_at(&mut apps, &at(&["two"])));
    assert_eq!(shown_on(&apps, Some("two")), "A|D.");
}

#[test]
fn a_dock_with_nothing_but_windows_elsewhere_has_the_room_of_one_icon() {
    let mut apps = with(Config {
        dock_apps: DockApps::Display,
        ..Config::default()
    });
    open_at(&mut apps, &[("A", true, &["one"])]);
    assert_eq!(shown_on(&apps, Some("one")), "A.");
    assert_eq!(shown_on(&apps, Some("two")), "g");
}

#[test]
fn an_app_can_be_started_and_a_window_of_no_app_cannot() {
    let mut apps = start(&config("A", ""));
    let name = |apps: &Apps, id: &str| {
        let (name, command) = apps.to_start(id)?;
        Some((name.to_string(), command.is_some()))
    };
    assert_eq!(name(&apps, "A"), Some(("The A".into(), true)));
    assert_eq!(name(&apps, "B"), None, "not read yet");
    assert!(!apps.knows_windows(Instant::now()));
    apps.set_catalog(all());
    assert!(apps.knows_windows(Instant::now()));
    assert_eq!(name(&apps, "B"), Some(("The B".into(), true)));
    // Its entry says neither a program nor D-Bus.
    assert_eq!(name(&apps, "a"), Some(("The a".into(), false)));
    open(&mut apps, &["nobody"]);
    assert_eq!(name(&apps, "muelle:unmatched:nobody"), None);
}

#[test]
fn new_windows_are_told_wherever_they_are() {
    let mut apps = apps("A", "");
    assert_eq!(apps.window_after("A", 0), None);
    open_at(
        &mut apps,
        &[("A", true, &[]), ("B", true, &[]), ("A", false, &["DP-9"])],
    );
    assert_eq!(apps.window_after("A", 0), Some(1));
    assert_eq!(apps.window_after("A", 1), Some(3));
    assert_eq!(apps.window_after("A", 3), None);
    assert_eq!(apps.window_after("B", 0), Some(2));
}

#[test]
fn while_a_process_is_looked_up_any_app_may_be_open() {
    let mut apps = apps("A", "");
    let start = Instant::now();
    apps.follow([window(1, "nobody", Some(7))].into_iter());
    assert!(!apps.knows_windows(Instant::now()));
    // The answer may take long.
    assert!(apps.knows_windows(start + ANSWERED_WITHIN * 2));
    // One that cannot be read is an answer too, once, and is not asked for
    // again.
    assert!(apps.set_process(1, 7, None));
    assert!(!apps.set_process(1, 7, None));
    assert!(apps.knows_windows(Instant::now()));
    apps.take_asks();
    apps.follow([window(1, "nobody", Some(7))].into_iter());
    assert!(apps.knows_windows(Instant::now()) && apps.take_asks().is_empty());
}

/// `*` stands for a window that asks for attention, `-` for one on another
/// desktop. The rest is the app, `!` for one whose process is looked up.
fn calls(apps: &mut Apps, windows: &[(u64, &str)]) -> (String, String) {
    let windows = windows.iter().map(|&(number, text)| {
        let app_id = text.trim_end_matches(['*', '-', '!']);
        Open {
            here: !text.contains('-'),
            attention: text.contains('*'),
            ..window(number, app_id, text.contains('!').then_some(7))
        }
    });
    apps.follow(windows);
    let Calls { opened, asking, .. } = apps.take_calls();
    let names = |calls: Vec<Call>| calls.into_iter().map(|(app, _)| app).collect();
    (names(opened), names(asking))
}

fn call(opened: &str, asking: &str) -> (String, String) {
    (opened.into(), asking.into())
}

/// Whether each item has the red dot.
fn dots(apps: &Apps) -> Vec<bool> {
    let dot = |slot: &Slot| match slot {
        Slot::Separator(_) => None,
        Slot::Box { attention, .. } | Slot::App { attention, .. } => Some(*attention),
    };
    apps.list(None).iter().filter_map(dot).collect()
}

fn listed(pinned: &str) -> Apps {
    let mut apps = apps(pinned, "");
    apps.windows_are_listed();
    apps
}

#[test]
fn the_windows_of_the_start_are_no_news() {
    // The apps may be known before the windows, or after them.
    let mut early = apps("AB", "");
    assert_eq!(calls(&mut early, &[]), call("", ""));
    early.windows_are_listed();
    let mut late = start(&config("AB", ""));
    late.windows_are_listed();
    assert_eq!(calls(&mut late, &[(1, "A"), (2, "B*")]), call("", ""));
    late.set_catalog(all());
    for mut apps in [early, late] {
        assert_eq!(calls(&mut apps, &[(1, "A"), (2, "B*")]), call("", ""));
        assert_eq!(dots(&apps), [false, true]);
        assert_eq!(calls(&mut apps, &[(1, "A"), (2, "B")]), call("", ""));
        // But when it asks again, it is.
        assert_eq!(calls(&mut apps, &[(1, "A"), (2, "B*")]), call("", "B"));
    }
}

#[test]
fn only_the_first_window_opens_an_app() {
    let mut apps = listed("AB");
    calls(&mut apps, &[(1, "A")]);
    assert_eq!(calls(&mut apps, &[(1, "A"), (2, "A")]), call("", ""));
    let both = [(1, "A"), (2, "A"), (3, "B"), (4, "B"), (5, "C")];
    assert_eq!(calls(&mut apps, &both), call("BC", ""));
    assert_eq!(calls(&mut apps, &both), call("", ""));
    calls(&mut apps, &[(1, "A")]);
    assert_eq!(calls(&mut apps, &[(1, "A"), (6, "B")]), call("B", ""));
}

#[test]
fn a_window_that_was_open_is_minimized_once() {
    let mut apps = listed("AB");
    let outputs = ["left".to_owned()];
    let mut minimized = |windows: &[(u64, bool, bool)]| {
        let windows = windows.iter().map(|&(number, minimized, here)| Open {
            minimized,
            here,
            outputs: &outputs,
            ..window(number, "A", None)
        });
        apps.follow(windows);
        apps.take_calls().minimized
    };
    let call = [("A".to_owned(), outputs.to_vec())];
    // Those of the start, and one that opens so.
    assert_eq!(minimized(&[(1, true, true), (2, false, true)]), []);
    let three = [(1, true, true), (2, false, true), (3, true, true)];
    assert_eq!(minimized(&three), []);
    assert_eq!(minimized(&[(1, true, true), (2, true, true)]), call);
    assert_eq!(minimized(&[(1, true, true), (2, true, true)]), []);
    assert_eq!(minimized(&[(1, false, true), (2, true, true)]), []);
    assert_eq!(minimized(&[(1, true, true), (2, true, true)]), call);
    // On another desktop, and then on this one.
    assert_eq!(minimized(&[(1, false, false)]), []);
    assert_eq!(minimized(&[(1, true, false)]), []);
    assert_eq!(minimized(&[(1, true, true)]), []);
}

#[test]
fn a_window_calls_once_until_it_has_been_seen() {
    let mut apps = listed("AB");
    calls(&mut apps, &[(1, "A"), (2, "A")]);
    assert_eq!(calls(&mut apps, &[(1, "A*"), (2, "A")]), call("", "A"));
    assert_eq!(dots(&apps), [true, false]);
    assert_eq!(calls(&mut apps, &[(1, "A*"), (2, "A")]), call("", ""));
    // Another window of the app calls for itself.
    assert_eq!(calls(&mut apps, &[(1, "A*"), (2, "A*")]), call("", "A"));
    calls(&mut apps, &[(1, "A"), (2, "A*")]);
    assert_eq!(dots(&apps), [true, false]);
    calls(&mut apps, &[(1, "A")]);
    assert_eq!(dots(&apps), [false, false]);
    // KWin keeps the window of a new app back: it opens and calls.
    assert_eq!(calls(&mut apps, &[(1, "A"), (3, "B*")]), call("B", "B"));
}

#[test]
fn going_to_another_desktop_calls_nobody() {
    let mut apps = listed("A");
    calls(&mut apps, &[]);
    assert_eq!(calls(&mut apps, &[(1, "A-*"), (2, "C-")]), call("", ""));
    assert_eq!(dots(&apps), [false]);
    assert_eq!(calls(&mut apps, &[(1, "A*"), (2, "C")]), call("", ""));
    assert_eq!(dots(&apps), [true, false]);
    // What opens here while the app is open there is not its first window.
    let windows = [(1, "A-"), (2, "C-"), (3, "C")];
    assert_eq!(calls(&mut apps, &windows), call("", ""));
}

#[test]
fn a_window_calls_when_its_app_is_known() {
    let odd = "muelle:unmatched:odd";
    // With an answer that helps nobody.
    let mut apps = listed("A");
    calls(&mut apps, &[]);
    assert_eq!(calls(&mut apps, &[(1, "odd!*")]), call("", ""));
    assert!(apps.set_process(1, 7, None));
    assert_eq!(calls(&mut apps, &[(1, "odd!*")]), call(odd, odd));
    assert_eq!(calls(&mut apps, &[(1, "odd!*")]), call("", ""));
    // Of the start, though its app is found only now.
    let mut apps = listed("A");
    assert_eq!(calls(&mut apps, &[(1, "odd!*")]), call("", ""));
    assert!(apps.set_process(1, 7, None));
    assert_eq!(calls(&mut apps, &[(1, "odd!*")]), call("", ""));
    assert_eq!(dots(&apps), [false, true]);
}

#[test]
fn a_window_that_moves_to_another_output_is_not_new() {
    let mut config = config("A", "");
    config.dock_apps = DockApps::Display;
    let mut apps = with(config);
    apps.windows_are_listed();
    open_at(&mut apps, &[]);
    open_at(&mut apps, &[("A", true, &["DP-1"])]);
    let opened = vec![("A".to_owned(), vec!["DP-1".to_owned()])];
    let expected = Calls {
        opened,
        ..Calls::default()
    };
    assert_eq!(apps.take_calls(), expected);
    open_at(&mut apps, &[("A", true, &["DP-2"])]);
    assert_eq!(apps.take_calls(), Calls::default());
}

#[test]
fn a_group_calls_and_bounces_for_its_apps() {
    let mut apps = listed("A|g");
    calls(&mut apps, &[]);
    calls(&mut apps, &[(1, "Y"), (2, "Z*")]);
    assert_eq!(dots(&apps), [false, true]);
    let lifts = |of: &dyn Fn(&str) -> Option<f32>| apps.lifts(None, of);
    let group = |app: &str| match app {
        "Y" => Some(0.2),
        "Z" => Some(0.7),
        _ => None,
    };
    assert_eq!(lifts(&group), Some(vec![0.0, 0.0, 0.7]));
    // On the bar in the middle of its bounces.
    let down = |app: &str| (app == "A").then_some(0.0);
    assert_eq!(lifts(&down), Some(vec![0.0, 0.0, 0.0]));
    let elsewhere = |app: &str| (app == "B").then_some(0.5);
    assert_eq!(lifts(&elsewhere), None);
}

fn pinned(apps: &Apps) -> String {
    let pinned = apps.lists().pinned;
    let letter = |id: &String| match id.as_str() {
        separator if separator.starts_with("muelle:separator:") => "|".to_owned(),
        "muelle:group:1" => "g".to_owned(),
        app => app.to_owned(),
    };
    pinned.iter().map(letter).collect()
}

fn drop_at(apps: &mut Apps, output: Option<&str>, key: &str, aim: Aim) {
    apps.drop_at(&Dropped {
        output,
        key,
        out_of: None,
        aim,
    });
}

/// Out of the first group.
fn take_out(apps: &mut Apps, key: &str, aim: Aim) {
    apps.drop_at(&Dropped {
        output: None,
        key,
        out_of: Some("muelle:group:1"),
        aim,
    });
}

#[test]
fn a_moved_item_goes_past_those_that_are_not_there() {
    for (list, item, to, expected) in [
        ("AaBC", "C", 1, "ACaB"),
        ("AaBC", "C", 0, "CAaB"),
        ("aABC", "C", 0, "aCAB"),
        ("aABC", "A", 2, "aBCA"),
        // Two separators that show as one, on whichever side.
        ("A|x|BC", "C", 1, "AC|x|B"),
        ("A|x|BC", "C", 2, "A|x|CB"),
        ("A|x|BC", "A", 1, "|x|ABC"),
        ("AgB", "muelle:group:1", 0, "gAB"),
        ("AgB", "A", 1, "gAB"),
        // What it leaves behind is one separator.
        ("A|B|C", "B", 0, "BA|C"),
        ("A|B|C", "B", 4, "A|CB"),
    ] {
        let mut apps = apps(list, "");
        drop_at(&mut apps, None, item, Aim::home(to));
        assert_eq!(pinned(&apps), expected, "{item} of {list} to {to}");
    }
}

#[test]
fn an_open_app_moves_among_the_open_ones() {
    let mut apps = apps("A", "");
    open(&mut apps, &["B", "C", "D"]);
    assert_eq!(shown(&apps), "A|B.C.D.");
    let before = apps.lists();
    drop_at(&mut apps, None, "B", Aim::home(4));
    assert!(open(&mut apps, &["B", "C", "D"]));
    assert_eq!(shown(&apps), "A|C.D.B.");
    drop_at(&mut apps, None, "B", Aim::home(2));
    assert!(open(&mut apps, &["B", "C", "D"]));
    assert_eq!(shown(&apps), "A|B.C.D.");
    // The settings have nothing of it.
    assert_eq!(apps.lists(), before);
}

#[test]
fn an_item_moves_past_windows_on_another_output() {
    let mut apps = with(Config {
        dock_apps: DockApps::Display,
        ..config("A", "")
    });
    let windows: [(&str, bool, &[&str]); 4] = [
        ("B", true, &["one"]),
        ("C", true, &["two"]),
        ("D", true, &["one"]),
        ("E", true, &["one"]),
    ];
    open_at(&mut apps, &windows);
    assert_eq!(shown_on(&apps, Some("one")), "A|B.D.E.");
    drop_at(&mut apps, Some("one"), "E", Aim::home(3));
    open_at(&mut apps, &windows);
    assert_eq!(shown_on(&apps, Some("one")), "A|B.E.D.");
    assert_eq!(shown_on(&apps, None), "A|B.E.C.D.");
}

#[test]
fn only_what_the_dock_orders_can_be_dragged() {
    let mut apps = start(&config("A|gB", "C"));
    // The lists may still be read anew.
    assert!(!apps.drags("A"));
    apps.set_catalog(all());
    open(&mut apps, &["D"]);
    assert_eq!(shown(&apps), "A|gB|D.|C");
    for (item, expected) in [
        ("A", true),
        ("muelle:group:1", true),
        ("D", true),
        ("C", false),
        ("muelle:separator:1", false),
        ("E", false),
    ] {
        assert_eq!(apps.drags(item), expected, "{item}");
    }
    use Kind::{Fixed, Open, Pinned, Separator};
    let kinds = [Pinned, Separator, Pinned, Pinned, Fixed, Open, Fixed, Fixed];
    let shown = apps.to_drag(None);
    assert_eq!(
        shown.iter().map(|item| item.kind).collect::<Vec<_>>(),
        kinds
    );
}

const fn stays(to: usize) -> Aim {
    Aim {
        crosses: true,
        ..Aim::home(to)
    }
}

const fn onto(item: usize) -> Aim {
    Aim {
        onto: Some(item),
        ..Aim::home(0)
    }
}

/// The apps of each group in the settings.
fn groups(apps: &Apps) -> Vec<String> {
    let groups = apps.lists().groups.into_iter();
    groups.map(|group| group.apps.concat()).collect()
}

#[test]
fn an_open_app_is_pinned_where_it_is_let_go() {
    for (list, to, expected) in [
        ("AB", 0, "DAB"),
        ("AB", 1, "ADB"),
        ("AB", 2, "ABD"),
        // Those that are not there keep their neighbors.
        ("AaB", 1, "ADaB"),
        ("aAB", 0, "aDAB"),
        ("A|B", 1, "AD|B"),
        ("A|B", 2, "A|DB"),
        ("Ag", 1, "ADg"),
    ] {
        let mut apps = apps(list, "");
        open(&mut apps, &["C", "D"]);
        drop_at(&mut apps, None, "D", stays(to));
        open(&mut apps, &["C", "D"]);
        assert_eq!(pinned(&apps), expected, "{list} at {to}");
        assert!(shown(&apps).ends_with("|C."), "{}", shown(&apps));
    }
}

#[test]
fn an_app_is_pinned_past_windows_on_another_output() {
    let mut apps = with(Config {
        dock_apps: DockApps::Display,
        ..config("AB", "")
    });
    let windows: [(&str, bool, &[&str]); 2] = [("C", true, &["two"]), ("D", true, &["one"])];
    open_at(&mut apps, &windows);
    assert_eq!(shown_on(&apps, Some("one")), "AB|D.");
    drop_at(&mut apps, Some("one"), "D", stays(1));
    open_at(&mut apps, &windows);
    assert_eq!(shown_on(&apps, Some("one")), "AD.B");
    assert_eq!(shown_on(&apps, Some("two")), "ADB|C.");
}

#[test]
fn an_app_is_pinned_even_if_nothing_else_is_seen() {
    let mut apps = with(Config {
        separate_pinned: false,
        ..config("A", "")
    });
    open(&mut apps, &["B", "C"]);
    assert_eq!(shown(&apps), "AB.C.");
    drop_at(&mut apps, None, "B", stays(1));
    assert!(!open(&mut apps, &["B", "C"]));
    assert_eq!(pinned(&apps), "AB");
}

#[test]
fn two_apps_make_a_group_and_others_come_into_it() {
    let mut apps = apps("ABC", "");
    open(&mut apps, &["D", "E"]);
    // The first one is the one that was there.
    drop_at(&mut apps, None, "A", onto(1));
    open(&mut apps, &["D", "E"]);
    assert_eq!(
        (pinned(&apps).as_str(), shown(&apps).as_str()),
        ("gC", "gC|D.E.")
    );
    assert_eq!(groups(&apps), ["BA"]);
    // One that is only open, too.
    drop_at(&mut apps, None, "D", onto(0));
    open(&mut apps, &["D", "E"]);
    assert_eq!(
        (groups(&apps), shown(&apps).as_str()),
        (vec!["BAD".into()], "g.C|E.")
    );
    drop_at(&mut apps, None, "E", onto(1));
    open(&mut apps, &["D", "E"]);
    assert_eq!(groups(&apps), ["BAD", "CE"]);
    assert_eq!(shown(&apps), "g.g.");
}

#[test]
fn a_group_leaves_one_separator_where_there_were_two() {
    let mut apps = apps("A|B|C", "");
    drop_at(&mut apps, None, "B", onto(0));
    assert_eq!(pinned(&apps), "g|C");
}

#[test]
fn what_cannot_join_or_stay_changes_nothing() {
    let mut apps = apps("gA|B", "");
    open(&mut apps, &["no-app", "D"]);
    assert_eq!(shown(&apps), "gA|B|?.D.");
    let before = apps.lists();
    let window = "muelle:unmatched:no-app";
    for (item, aim) in [
        (window, stays(1)),
        (window, onto(1)),
        ("muelle:group:1", onto(1)),
        // A separator, the dock's own line, an open app, itself, and nothing.
        ("A", onto(2)),
        ("A", onto(4)),
        ("A", onto(6)),
        ("A", onto(1)),
        ("A", onto(99)),
        ("muelle:separator:2", stays(0)),
        ("C", stays(0)),
    ] {
        drop_at(&mut apps, None, item, aim);
        assert_eq!(apps.lists(), before, "{item} at {aim:?}");
    }
}

/// The dock `CgD`, whose group has these apps.
fn with_group(members: &str) -> Apps {
    let mut apps = apps("CAD", "");
    for member in members.chars().skip(1) {
        apps.roster.pin(&member.to_string());
        apps.roster.group_with(
            &member.to_string(),
            if member == 'B' { "A" } else { "muelle:group:1" },
        );
    }
    open(&mut apps, &[]);
    apps
}

#[test]
fn an_app_leaves_its_group_to_where_the_line_is() {
    for (members, aim, expected, left) in [
        ("ABE", Aim::behind(1), "CgBD", vec!["AE"]),
        ("ABE", Aim::home(0), "BCgD", vec!["AE"]),
        ("ABE", Aim::home(1), "CBgD", vec!["AE"]),
        ("ABE", Aim::home(3), "CgDB", vec!["AE"]),
        ("ABE", onto(2), "Cgg", vec!["AE", "DB"]),
        // The one that is left alone has the place of the group.
        ("AB", Aim::behind(1), "CABD", vec![]),
        ("AB", Aim::home(1), "CBAD", vec![]),
        ("AB", Aim::home(0), "BCAD", vec![]),
        ("AB", Aim::home(3), "CADB", vec![]),
        // Its own group.
        ("ABE", onto(1), "CgD", vec!["ABE"]),
    ] {
        let mut apps = with_group(members);
        assert_eq!(
            (pinned(&apps).as_str(), groups(&apps)),
            ("CgD", vec![members.to_owned()])
        );
        take_out(&mut apps, "B", aim);
        let seen: String = pinned(&apps).replace("muelle:group:2", "g");
        assert_eq!(
            (seen.as_str(), groups(&apps)),
            (expected, left.iter().map(|&left| left.to_owned()).collect()),
            "{members} {aim:?}"
        );
    }
}

#[test]
fn an_app_that_has_left_its_group_meanwhile_stays() {
    let mut apps = with_group("ABE");
    let before = apps.lists();
    take_out(&mut apps, "C", Aim::home(3));
    take_out(&mut apps, "nothing", Aim::home(0));
    assert_eq!(apps.lists(), before);
}

#[test]
fn an_app_has_a_dot_for_each_window_but_no_more_than_three() {
    let mut apps = apps("AB", "");
    let app_id = |apps: &Apps, id: &str| {
        let slot = apps.list(None).iter().find(|slot| slot.id() == Some(id));
        match slot {
            Some(Slot::App { dots, .. }) => *dots,
            _ => panic!("{id} is not there"),
        }
    };
    let ids: Vec<String> = apps
        .list(None)
        .iter()
        .filter_map(|slot| slot.id().map(str::to_owned))
        .collect();
    // The app IDs of the first one.
    let first = ids[0]
        .strip_suffix(".desktop")
        .unwrap_or(&ids[0])
        .to_owned();
    let dots = |apps: &mut Apps, parents: &[Option<u64>]| {
        let windows = parents.iter().zip(1..).map(|(&parent, number)| Open {
            parent,
            ..window(number, &first, None)
        });
        let changed = apps.follow(windows);
        (app_id(apps, &ids[0]), changed)
    };
    assert_eq!(dots(&mut apps, &[]), (0, false));
    assert_eq!(dots(&mut apps, &[None]), (1, true));
    // A dialog is part of its window.
    assert_eq!(dots(&mut apps, &[None, Some(1)]), (1, false));
    assert_eq!(dots(&mut apps, &[None, Some(1), None]), (2, true));
    assert_eq!(dots(&mut apps, &[None; 3]), (3, true));
    // No dock is drawn again for what it does not show.
    assert_eq!(dots(&mut apps, &[None; 4]), (3, false));
    // The window of a dialog may be nowhere, or the two each other's.
    assert_eq!(dots(&mut apps, &[Some(9)]), (1, true));
    assert_eq!(dots(&mut apps, &[Some(2), Some(1)]), (1, false));
    assert_eq!(dots(&mut apps, &[None, Some(3), Some(2)]), (2, true));
    // A dialog of a dialog.
    assert_eq!(dots(&mut apps, &[None, Some(1), Some(2)]), (1, true));
}

#[test]
fn more_windows_than_a_dock_shows_are_no_news() {
    let two = |here| [("A", true), ("A", here)];
    let follow = |apps: &mut Apps, windows: &[(&str, bool)]| {
        let windows = windows
            .iter()
            .zip(1..)
            .map(|(&(app_id, here), number)| Open {
                here,
                ..window(number, app_id, None)
            });
        apps.follow(windows)
    };
    let mut apps = with(config("A", ""));
    assert!(follow(&mut apps, &two(true)[..1]));
    assert!(!follow(&mut apps, &two(false)), "on another desktop");
    assert!(follow(&mut apps, &two(true)));
    let mut apps = with(Config {
        show_indicators: false,
        ..config("A", "")
    });
    assert!(follow(&mut apps, &two(true)[..1]));
    assert!(!follow(&mut apps, &two(true)), "without dots");
}
