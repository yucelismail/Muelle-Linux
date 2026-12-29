use std::{env, fs};

use super::*;

const FULL: &str = r"# A comment before the first group
[Desktop Entry]
Type=Application
Name=Viewer
Name[de]=Betrachter
Name[sr.UTF-8@latin]=Pregledac
Icon=viewer
Icon[de]=viewer-de
Exec=viewer --title %c %U
TryExec=viewer
Path=/srv/my\sfiles
Terminal=true
DBusActivatable=true
StartupWMClass=Viewer-Window
X-SnapInstanceName=viewer
NoDisplay=true
OnlyShowIn=GNOME;KDE;
NotShowIn=XFCE
Categories=Graphics;Viewer;
Actions=New;Gallery;
X-Other=kept out

[Desktop Action New]
Name=New window
Name[de]=Neues Fenster
Icon=window-new
Exec=viewer --new

[Desktop Action Gallery]
Name=Gallery
";

fn locale(value: &str) -> Locale {
    Locale::new(|name| (name == "LANG").then(|| value.to_owned()))
}

fn parse(text: &str) -> Result<DesktopEntry, EntryError> {
    DesktopEntry::parse(text.as_bytes(), Path::new("/a/viewer.desktop"), &locale(""))
}

/// An application with `lines` added to its main group.
fn with(lines: &str) -> Result<DesktopEntry, EntryError> {
    parse(&format!(
        "[Desktop Entry]\nType=Application\nName=Viewer\nExec=viewer\n{lines}\n"
    ))
}

fn texts(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn every_key_is_read() -> Result<(), EntryError> {
    assert_eq!(
        parse(FULL)?,
        DesktopEntry {
            path: "/a/viewer.desktop".into(),
            name: "Viewer".into(),
            icon: Some("viewer".into()),
            exec: Some("viewer --title %c %U".into()),
            try_exec: Some("viewer".into()),
            working_dir: Some("/srv/my files".into()),
            terminal: true,
            dbus_activatable: true,
            startup_wm_class: Some("Viewer-Window".into()),
            snap_instance: Some("viewer".into()),
            no_display: true,
            hidden: false,
            only_show_in: Some(texts(&["GNOME", "KDE"])),
            not_show_in: texts(&["XFCE"]),
            categories: texts(&["Graphics", "Viewer"]),
            actions: vec![
                DesktopAction {
                    id: "New".into(),
                    name: "New window".into(),
                    icon: Some("window-new".into()),
                    exec: Some("viewer --new".into()),
                },
                DesktopAction {
                    id: "Gallery".into(),
                    name: "Gallery".into(),
                    icon: None,
                    exec: None,
                },
            ],
        }
    );
    Ok(())
}

#[test]
fn missing_keys_have_plain_defaults() -> Result<(), EntryError> {
    assert_eq!(
        with("")?,
        DesktopEntry {
            path: "/a/viewer.desktop".into(),
            name: "Viewer".into(),
            icon: None,
            exec: Some("viewer".into()),
            try_exec: None,
            working_dir: None,
            terminal: false,
            dbus_activatable: false,
            startup_wm_class: None,
            snap_instance: None,
            no_display: false,
            hidden: false,
            only_show_in: None,
            not_show_in: Vec::new(),
            categories: Vec::new(),
            actions: Vec::new(),
        }
    );
    Ok(())
}

#[test]
fn texts_use_the_best_translation() -> Result<(), EntryError> {
    let read = |value| DesktopEntry::parse(FULL.as_bytes(), Path::new("/a"), &locale(value));
    let german = read("de_AT.UTF-8")?;
    assert_eq!(german.name, "Betrachter");
    assert_eq!(german.icon.as_deref(), Some("viewer-de"));
    assert_eq!(german.actions[0].name, "Neues Fenster");
    assert_eq!(german.actions[1].name, "Gallery");
    assert_eq!(read("sr_RS.UTF-8@latin")?.name, "Pregledac");
    assert_eq!(read("sr_RS.UTF-8")?.name, "Viewer");

    let empty = b"[Desktop Entry]\nType=Application\nName=Viewer\nName[de_AT]=\nName[de]=Gut\n";
    let entry = DesktopEntry::parse(empty, Path::new("/a"), &locale("de_AT"))?;
    assert_eq!(entry.name, "Gut");
    Ok(())
}

#[test]
fn files_that_are_not_applications_are_rejected() {
    let error = |text: &str| parse(text).err();
    for text in [
        "",
        "Type=Application\nName=A\n",
        "[Other]\nType=Application\nName=A\n",
        "[Desktop Entry\nType=Application\nName=A\n",
    ] {
        assert!(
            matches!(error(text), Some(EntryError::NoMainGroup)),
            "{text:?}"
        );
    }
    for text in [
        "[Desktop Entry]\nName=A\n",
        "[Desktop Entry]\nType=Link\nName=A\n",
    ] {
        assert!(
            matches!(error(text), Some(EntryError::NotAnApplication)),
            "{text:?}"
        );
    }
    for name in ["", "Name=\n", "Name[de]=A\n", "NAME=A\n"] {
        let text = format!("[Desktop Entry]\nType=Application\n{name}");
        assert!(matches!(error(&text), Some(EntryError::NoName)), "{name:?}");
    }
}

#[test]
fn spaces_windows_line_ends_and_comments_do_not_matter() -> Result<(), EntryError> {
    let text = "\r\n[Desktop Entry]\r\n#Name=No\r\n  # Name=No\r\n Type = Application \r\nName  =  My\tviewer\r\nExec=viewer a=b\r\n";
    let entry = parse(text)?;
    assert_eq!(entry.name, "My\tviewer");
    assert_eq!(entry.exec.as_deref(), Some("viewer a=b"));
    Ok(())
}

#[test]
fn what_follows_an_unreadable_header_belongs_to_no_group() -> Result<(), EntryError> {
    let text = b"[Desktop Entry]\nType=Application\nName=Viewer\nExec=viewer\n[Desktop Action \xd6ffnen]\nName=Open\nExec=open\n";
    let entry = DesktopEntry::parse(text, Path::new("/a/viewer.desktop"), &locale("C"))?;
    assert_eq!(entry.name, "Viewer");
    assert_eq!(entry.exec.as_deref(), Some("viewer"));
    Ok(())
}

#[test]
fn unreadable_lines_are_skipped_one_by_one() -> Result<(), EntryError> {
    let text = b"[Desktop Entry]\nType=Application\nName[tr]=G\xf6r\nno equals sign\nIcon[tr=broken\nIcon[]=empty\nIcon[.UTF-8]=empty\nName=Viewer\nIcon=viewer\nIcon[]=late\n";
    let entry = DesktopEntry::parse(text, Path::new("/a"), &locale("tr"))?;
    assert_eq!(entry.name, "Viewer");
    assert_eq!(entry.icon.as_deref(), Some("viewer"));
    Ok(())
}

#[test]
fn keys_of_other_groups_stay_out() -> Result<(), EntryError> {
    let entry = with("[Other]\nName=Wrong\n[Desktop Entry]\nIcon=late\nExec=second")?;
    assert_eq!(entry.name, "Viewer");
    assert_eq!(entry.icon.as_deref(), Some("late"));
    assert_eq!(entry.exec.as_deref(), Some("second"));
    Ok(())
}

#[test]
fn escapes_are_undone_and_unknown_ones_kept() -> Result<(), EntryError> {
    let exec = |value: &str| with(&format!("Exec={value}")).map(|entry| entry.exec);
    assert_eq!(
        exec(r"a\sb\nc\td\re\\f")?.as_deref(),
        Some("a b\nc\td\re\\f")
    );
    assert_eq!(exec(r"a\$b\;c\")?.as_deref(), Some(r"a\$b\;c\"));
    Ok(())
}

#[test]
fn lists_split_at_plain_semicolons_only() -> Result<(), EntryError> {
    let list = |value: &str| with(&format!("NotShowIn={value}")).map(|entry| entry.not_show_in);
    assert_eq!(list("A;B")?, ["A", "B"]);
    assert_eq!(list("X-3.0 (a);B")?, ["X-3.0 (a)", "B"]);
    assert_eq!(list(";A;;B;")?, ["A", "B"]);
    assert_eq!(
        list(r"A\;B;C\sD;E\\;F\x;G\")?,
        ["A;B", "C D", r"E\", r"F\x", r"G\"]
    );
    assert!(list("")?.is_empty());
    Ok(())
}

#[test]
fn only_true_and_the_old_1_turn_a_key_on() -> Result<(), EntryError> {
    for (value, expected) in [
        ("true", true),
        ("1", true),
        ("false", false),
        ("0", false),
        ("True", false),
        ("", false),
    ] {
        let entry = with(&format!("Hidden={value}"))?;
        assert_eq!(entry.hidden, expected, "{value:?}");
    }
    Ok(())
}

#[test]
fn incomplete_unlisted_and_repeated_actions_are_left_out() -> Result<(), EntryError> {
    let groups = "\
[Desktop Action NoName]\nExec=a
[Desktop Action NoExec]\nName=A
[Desktop Action Unlisted]\nName=B\nExec=b
[Desktop Action Good]\nName=C\nExec=c
[Desktop Action Last]\nName=D\nExec=d
";
    let ids = |extra: &str| {
        with(&format!(
            "{extra}Actions=Missing;NoName;NoExec;Good;Good;Last\n{groups}"
        ))
        .map(|entry| {
            let ids = entry.actions.into_iter().map(|action| action.id);
            ids.collect::<Vec<_>>()
        })
    };
    assert_eq!(ids("")?, ["Good", "Last"]);
    assert_eq!(ids("DBusActivatable=true\n")?, ["NoExec", "Good", "Last"]);
    Ok(())
}

/// Each has its name looked up in the catalogs.
#[test]
fn of_thousands_of_actions_only_the_first_count() -> Result<(), EntryError> {
    let ids: Vec<_> = (0..5000).map(|id| id.to_string()).collect();
    let mut text = format!("Actions={}\n", ids.join(";"));
    for id in &ids {
        text += &format!("[Desktop Action {id}]\nName=A\nExec=a\n");
    }
    let actions = with(&text)?.actions;
    let found: Vec<_> = actions.iter().map(|action| &action.id).collect();
    assert_eq!(found, ids.iter().take(MAX_ACTIONS).collect::<Vec<_>>());
    Ok(())
}

#[test]
fn the_first_named_desktop_decides() -> Result<(), EntryError> {
    for (lines, desktop, expected) in [
        ("", "GNOME", true),
        ("", "", true),
        ("OnlyShowIn=GNOME;", "ubuntu:GNOME", true),
        ("OnlyShowIn=GNOME;", "KDE", false),
        ("OnlyShowIn=GNOME;", "gnome", false),
        ("OnlyShowIn=GNOME;", "", false),
        ("OnlyShowIn=", "GNOME", false),
        ("NotShowIn=KDE;", "KDE", false),
        ("NotShowIn=KDE;", "GNOME", true),
        (
            "OnlyShowIn=GNOME;\nNotShowIn=ubuntu;",
            "ubuntu:GNOME",
            false,
        ),
        ("OnlyShowIn=GNOME;\nNotShowIn=ubuntu;", "GNOME:ubuntu", true),
        ("NoDisplay=true", "GNOME", false),
        ("Hidden=true", "GNOME", false),
        ("NoDisplay=true\nOnlyShowIn=GNOME", "GNOME", false),
    ] {
        assert_eq!(
            with(lines)?.is_shown(desktop),
            expected,
            "{lines:?} {desktop:?}"
        );
    }
    Ok(())
}

#[test]
fn commands_use_the_texts_of_the_entry() -> Result<(), Box<dyn std::error::Error>> {
    let entry = with(
        "Icon=eye\nExec=viewer %i %c %k %f\nActions=New\n[Desktop Action New]\nName=New window\nExec=viewer --new %c",
    )?;
    let run = |args: &[&str]| CommandLine {
        program: "viewer".into(),
        args: args.iter().map(OsString::from).collect(),
    };
    let path = "/a/viewer.desktop";
    assert_eq!(
        entry.command_lines(&[Target::File("/b".into())])?,
        [run(&["--icon", "eye", "Viewer", path, "/b"])]
    );
    assert_eq!(
        entry.action_command_lines(&entry.actions[0])?,
        [run(&["--new", "Viewer"])]
    );
    let started_by_dbus = parse("[Desktop Entry]\nType=Application\nName=A\n")?;
    assert_eq!(started_by_dbus.command_lines(&[]), Err(ExecError::Empty));
    Ok(())
}

#[test]
fn files_up_to_the_size_limit_are_read() -> Result<(), Box<dyn std::error::Error>> {
    let path = env::temp_dir().join(format!("muelle-xdg-{}-size.desktop", std::process::id()));
    let mut text = b"[Desktop Entry]\nType=Application\nName=Viewer\n#".to_vec();
    text.resize(1024 * 1024, b'x');
    fs::write(&path, &text)?;
    let fits = DesktopEntry::read(&path, &locale(""));
    text.push(b'x');
    fs::write(&path, &text)?;
    let too_large = DesktopEntry::read(&path, &locale(""));
    fs::remove_file(&path)?;
    let missing = DesktopEntry::read(&path, &locale(""));

    assert_eq!(fits?.path, path);
    assert!(matches!(too_large, Err(EntryError::TooLarge)));
    assert!(matches!(missing, Err(EntryError::Io(_))));
    Ok(())
}

// File modes, links and `PATH` as Linux has them.
#[cfg(unix)]
mod installed;
