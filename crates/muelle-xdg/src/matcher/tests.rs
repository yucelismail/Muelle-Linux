use std::path::PathBuf;

use super::*;
use crate::Locale;

/// Entries by ID; each value is the lines after `Type`, `Name`.
fn matcher(entries: &[(&str, &str)]) -> AppMatcher {
    let parsed: BTreeMap<String, DesktopEntry> = entries
        .iter()
        .filter_map(|(id, keys)| {
            let text = format!("[Desktop Entry]\nType=Application\nName={id}\n{keys}\n");
            let path = PathBuf::from("/usr/share/applications").join(id);
            let entry = DesktopEntry::parse(text.as_bytes(), &path, &Locale::default());
            Some(((*id).to_owned(), entry.ok()?))
        })
        .collect();
    assert_eq!(parsed.len(), entries.len(), "every test entry must parse");
    AppMatcher::new(&parsed)
}

fn app(app_id: &str) -> Window<'_> {
    Window {
        app_id,
        ..Window::default()
    }
}

fn found(id: &str, rule: Rule) -> Option<Match<'_>> {
    Some(Match { id, rule })
}

#[test]
fn desktop_id_with_and_without_the_suffix() {
    let m = matcher(&[
        ("org.gnome.Nautilus.desktop", "Exec=nautilus"),
        ("firefox.desktop", "Exec=firefox %u"),
    ]);
    let nautilus = "org.gnome.Nautilus.desktop";
    assert_eq!(
        m.find(app("org.gnome.Nautilus")),
        found(nautilus, Rule::DesktopId)
    );
    assert_eq!(m.find(app(nautilus)), found(nautilus, Rule::DesktopId));
    assert_eq!(
        m.find(app("firefox")),
        found("firefox.desktop", Rule::DesktopId)
    );
    assert_eq!(
        m.find(app(" firefox ")),
        found("firefox.desktop", Rule::DesktopId)
    );
    assert_eq!(m.find(app("")), None);
}

#[test]
fn reverse_dns_both_ways() {
    let m = matcher(&[
        ("org.gnome.Nautilus.desktop", "Exec=other"),
        ("gimp.desktop", "Exec=gimp-3.0"),
    ]);
    assert_eq!(
        m.find(app("nautilus")),
        found("org.gnome.Nautilus.desktop", Rule::ReverseDns)
    );
    assert_eq!(
        m.find(app("org.gimp.GIMP")),
        found("gimp.desktop", Rule::ReverseDns)
    );
    // Two parts are not a reverse-DNS name.
    assert_eq!(m.find(app("org.gimp")), None);
}

#[test]
fn startup_wm_class_exactly_then_loosely() {
    let m = matcher(&[
        (
            "code.desktop",
            "Exec=/usr/share/code/code\nStartupWMClass=Code",
        ),
        (
            "jetbrains-idea.desktop",
            "Exec=idea\nStartupWMClass=jetbrains-idea",
        ),
        (
            "signal-desktop.desktop",
            "Exec=signal\nStartupWMClass=Signal",
        ),
    ]);
    assert_eq!(m.find(app("Code")), found("code.desktop", Rule::WmClass));
    assert_eq!(m.find(app("code")), found("code.desktop", Rule::DesktopId));
    assert_eq!(
        m.find(app("signal")),
        found("signal-desktop.desktop", Rule::Loose)
    );
    assert_eq!(
        m.find(app("JetBrains_IDEA")),
        found("jetbrains-idea.desktop", Rule::Loose)
    );
    assert_eq!(
        m.find(app("Signal Desktop")),
        found("signal-desktop.desktop", Rule::Loose)
    );
}

#[test]
fn a_name_two_applications_claim_matches_neither() {
    let m = matcher(&[
        ("a.desktop", "Exec=a\nStartupWMClass=Shared"),
        ("b.desktop", "Exec=b\nStartupWMClass=Shared"),
        ("org.one.Viewer.desktop", "Exec=one"),
        ("org.two.Viewer.desktop", "Exec=two"),
        ("c.desktop", "Exec=tool --c"),
        ("d.desktop", "Exec=tool --d"),
    ]);
    assert_eq!(m.find(app("Shared")), None);
    assert_eq!(m.find(app("viewer")), None);
    assert_eq!(m.find(app("tool")), None);
    // The exact desktop ID still decides.
    assert_eq!(m.find(app("a")), found("a.desktop", Rule::DesktopId));
}

#[test]
fn steam_games() {
    let m = matcher(&[
        (
            "steam.desktop",
            "Exec=/usr/bin/steam %U\nStartupWMClass=Steam",
        ),
        (
            "Portal 2.desktop",
            "Exec=steam steam://rungameid/620\nIcon=steam_icon_620",
        ),
        ("Half-Life.desktop", "Exec=steam steam://rungameid/70"),
    ]);
    assert_eq!(
        m.find(app("steam_app_620")),
        found("Portal 2.desktop", Rule::Steam)
    );
    assert_eq!(
        m.find(app("steam_app_70")),
        found("Half-Life.desktop", Rule::Steam)
    );
    // 6200 is another game, without an entry.
    assert_eq!(m.find(app("steam_app_6200")), None);
    assert_eq!(
        m.find(app("steam")),
        found("steam.desktop", Rule::DesktopId)
    );
}

#[test]
fn chromium_web_apps() {
    let ext = "agimnkijcaahngcdmfeangaknmldooml";
    let other = "fmgjjmmmlfnkbppncabfkddbjimcfncm";
    let m = matcher(&[
        (
            &format!("chrome-{ext}-Default.desktop"),
            &format!(
                "Exec=/opt/google/chrome/google-chrome --profile-directory=Default --app-id={ext}\nStartupWMClass=crx_{ext}"
            ),
        ),
        (
            &format!("brave-{other}-Profile_1.desktop"),
            &format!("Exec=brave --app-id={other}"),
        ),
        (
            "google-chrome.desktop",
            "Exec=/usr/bin/google-chrome-stable %U",
        ),
    ]);
    let youtube = format!("chrome-{ext}-Default.desktop");
    assert_eq!(
        m.find(app(&format!("crx_{ext}"))),
        found(&youtube, Rule::WmClass)
    );
    assert_eq!(
        m.find(app(&format!("chrome-{ext}-Default"))),
        found(&youtube, Rule::DesktopId)
    );
    // Another profile's window, and an entry without StartupWMClass.
    assert_eq!(
        m.find(app(&format!("chrome-{ext}-Profile_2"))),
        found(&youtube, Rule::WebApp)
    );
    let brave = format!("brave-{other}-Profile_1.desktop");
    assert_eq!(
        m.find(app(&format!("crx_{other}"))),
        found(&brave, Rule::WebApp)
    );
    // Not an extension ID: `q` is outside `a`–`p`.
    assert_eq!(m.find(app(&format!("crx_{}", "q".repeat(32)))), None);
    assert_eq!(
        m.find(app("google-chrome-stable")),
        found("google-chrome.desktop", Rule::Exec)
    );
}

#[test]
fn flatpak_and_snap() {
    let m = matcher(&[
        (
            "com.spotify.Client.desktop",
            "Exec=/usr/bin/flatpak run --branch=stable --arch=x86_64 --command=spotify --file-forwarding com.spotify.Client @@u %U @@",
        ),
        (
            "spotify-extra.desktop",
            "Exec=flatpak run org.example.Extra",
        ),
        (
            "firefox_firefox.desktop",
            "Exec=env BAMF_DESKTOP_FILE_HINT=/x /snap/bin/firefox %u",
        ),
        (
            "telegram-desktop_telegram-desktop.desktop",
            "Exec=telegram-desktop -- %u",
        ),
        ("chromium_chromium.desktop", "Exec=chromium"),
        (
            "kde-office_writer.desktop",
            "Exec=/snap/bin/kde-office.writer",
        ),
    ]);
    assert_eq!(
        m.find(app("writer")),
        found("kde-office_writer.desktop", Rule::Snap)
    );
    assert_eq!(
        m.find(app("org.example.Extra")),
        found("spotify-extra.desktop", Rule::Flatpak)
    );
    assert_eq!(
        m.find(app("firefox")),
        found("firefox_firefox.desktop", Rule::Snap)
    );
    assert_eq!(
        m.find(app("telegram-desktop")),
        found("telegram-desktop_telegram-desktop.desktop", Rule::Snap)
    );
}

#[test]
fn wine_programs() {
    let m = matcher(&[
        (
            "wine-Programs-Notepad++.desktop",
            r#"Exec=env WINEPREFIX=/home/u/.wine wine "C:\\\\Program Files\\\\Notepad++\\\\notepad++.exe""#,
        ),
        (
            "wine-Programs-Game.desktop",
            "Exec=wine64 /home/u/Game/GAME.EXE\nStartupWMClass=game.exe",
        ),
    ]);
    assert_eq!(
        m.find(app("notepad++.exe")),
        found("wine-Programs-Notepad++.desktop", Rule::Wine)
    );
    assert_eq!(
        m.find(app("Game.exe")),
        found("wine-Programs-Game.desktop", Rule::Loose)
    );
    // The process of a Wine window: wine's loader, then the program.
    let args = ["C:\\Program Files\\Notepad++\\notepad++.exe".to_owned()];
    let window = Window {
        app_id: "",
        exe: Some(Path::new("/usr/lib/wine/wine64-preloader")),
        args: &args,
    };
    assert_eq!(
        m.find(window),
        found("wine-Programs-Notepad++.desktop", Rule::Process)
    );
}

#[test]
fn exec_program_skips_launchers() {
    let m = matcher(&[
        ("org.kde.kate.desktop", "Exec=kate -b %U"),
        (
            "tool.desktop",
            "Exec=env A=1 B=2 /opt/tool/bin/Tool-Bin --x",
        ),
        ("script.desktop", "Exec=python3 /usr/share/script/main.py"),
        ("shell.desktop", "Exec=sh -c \"cd /x && ./run\""),
    ]);
    assert_eq!(m.find(app("tool-bin")), found("tool.desktop", Rule::Exec));
    assert_eq!(m.find(app("python3")), None);
    assert_eq!(m.find(app("sh")), None);
    assert_eq!(
        m.find(app("kate")),
        found("org.kde.kate.desktop", Rule::ReverseDns)
    );
}

#[test]
fn process_when_the_app_id_says_nothing() {
    let m = matcher(&[
        (
            "code.desktop",
            "Exec=/usr/share/code/code --unity-launch %F",
        ),
        ("main.desktop", "Exec=python3 /usr/share/tool/tool.py"),
    ]);
    let electron = Window {
        app_id: "electron",
        exe: Some(Path::new("/usr/share/code/code")),
        args: &[],
    };
    assert_eq!(m.find(electron), found("code.desktop", Rule::Process));
    // An interpreter: the first argument that is not an option names it.
    let args = [
        "/usr/bin/python3.12".to_owned(),
        "-u".to_owned(),
        "/usr/share/tool/code".to_owned(),
    ];
    let python = Window {
        app_id: "",
        exe: Some(Path::new("/usr/bin/python3.12")),
        args: &args,
    };
    assert_eq!(m.find(python), found("code.desktop", Rule::Process));
    let unknown = Window {
        app_id: "",
        exe: Some(Path::new("/usr/bin/unknown")),
        args: &["/usr/bin/unknown".to_owned()],
    };
    assert_eq!(m.find(unknown), None);
}

#[test]
fn helpers() {
    assert_eq!(loose(" Foo_Bar baz"), "foo-bar-baz");
    assert_eq!(reverse_dns_tail("org.gnome.Nautilus"), Some("Nautilus"));
    assert_eq!(reverse_dns_tail("org..x"), None);
    assert_eq!(reverse_dns_tail("io.github.user.App"), Some("App"));
    assert!(is_extension_id(&"a".repeat(32)));
    assert!(!is_extension_id(&"a".repeat(33)));
    assert!(!is_extension_id(&"a".repeat(31)));
    assert_eq!(flatpak_app(&["update", "org.a.B"]), None);
    assert!(!is_launcher("python3.1-2"));
    assert!(!is_launcher("python3,2"));
    assert_eq!(reverse_dns_tail("a.b"), None);
    assert_eq!(
        windows_exe(r"C:\x\NOTEPAD.EXE"),
        Some("notepad.exe".to_owned())
    );
    assert_eq!(windows_exe(".exe"), None);
    assert_eq!(windows_exe("notepad"), None);
    assert_eq!(
        flatpak_app(&["run", "--branch=stable", "org.a.B", "@@"]),
        Some("org.a.B")
    );
    assert_eq!(flatpak_app(&["info", "org.a.B"]), None);
    assert!(is_launcher("python3.12"));
    assert!(is_launcher("bash"));
    assert!(!is_launcher("python3.tool"));
    assert!(!is_launcher("kate"));
}
