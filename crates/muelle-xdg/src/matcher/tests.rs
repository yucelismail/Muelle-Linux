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
            "Exec=env BAMF_DESKTOP_FILE_HINT=/x /snap/bin/firefox %u\nX-SnapInstanceName=firefox",
        ),
        (
            "telegram-desktop_telegram-desktop.desktop",
            "Exec=telegram-desktop -- %u\nX-SnapInstanceName=telegram-desktop",
        ),
        (
            "chromium_chromium.desktop",
            "Exec=chromium\nX-SnapInstanceName=chromium",
        ),
        (
            "kde-office_writer.desktop",
            "Exec=/snap/bin/kde-office.writer\nX-SnapInstanceName=kde-office",
        ),
        (
            "kde-office_writer_draw.desktop",
            "Exec=x\nX-SnapInstanceName=kde-office",
        ),
        // Not Snaps: an underscore alone says nothing.
        ("kcm_mouse.desktop", "Exec=systemsettings kcm_mouse"),
        ("org.example.my_tool.desktop", "Exec=my-tool"),
    ]);
    assert_eq!(m.find(app("mouse")), None);
    assert_eq!(m.find(app("tool")), None);
    assert_eq!(
        m.find(app("writer-draw")),
        found("kde-office_writer_draw.desktop", Rule::Snap)
    );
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
    // The name that the app itself has, unless its process is another one's.
    let chromium = app("org.chromium.Chromium");
    let snap = found("chromium_chromium.desktop", Rule::Snap);
    assert_eq!(m.find(chromium), snap);
    let other = Window {
        exe: Some(Path::new("/usr/bin/my-tool")),
        ..chromium
    };
    let tool = found("org.example.my_tool.desktop", Rule::Process);
    assert_eq!(m.find(other), tool);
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
        (
            "wine-Programs-Viewer.desktop",
            r#"Exec=env WINEPREFIX=/home/u/.wine wine C:\\\\windows\\\\command\\\\start.exe /Unix /home/u/Viewer.lnk"#,
        ),
    ]);
    // Wine's own start.exe names no application.
    assert_eq!(m.find(app("start.exe")), None);
    assert_eq!(
        m.find(app("notepad++.exe")),
        found("wine-Programs-Notepad++.desktop", Rule::Wine)
    );
    assert_eq!(
        m.find(app("Game.exe")),
        found("wine-Programs-Game.desktop", Rule::Loose)
    );
    // The process of a Wine window: wine's loader, then the program.
    let args = [
        "/usr/lib/wine/wine64-preloader".to_owned(),
        "C:\\Program Files\\Notepad++\\notepad++.exe".to_owned(),
    ];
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
    // A shell command is not a program name.
    assert_eq!(m.find(app("run")), None);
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
        ("main.desktop", "Exec=python3 -u /usr/share/tool/tool.py"),
        (
            "node.desktop",
            "Exec=electron28 --no-sandbox /usr/lib/notes/notes.asar",
        ),
    ]);
    let electron = Window {
        app_id: "electron",
        exe: Some(Path::new("/usr/share/code/code")),
        args: &[],
    };
    assert_eq!(m.find(electron), found("code.desktop", Rule::Process));
    // After a package update the program's file is gone.
    let updated = Window {
        app_id: "",
        exe: Some(Path::new("/usr/share/code/code (deleted)")),
        args: &[],
    };
    assert_eq!(m.find(updated), found("code.desktop", Rule::Process));
    // An interpreter: the first argument that is not an option names it.
    let args = [
        "/usr/bin/python3.12".to_owned(),
        "-u".to_owned(),
        "/usr/share/tool/tool.py".to_owned(),
    ];
    let python = Window {
        app_id: "",
        exe: Some(Path::new("/usr/bin/python3.12")),
        args: &args,
    };
    assert_eq!(m.find(python), found("main.desktop", Rule::Process));
    assert_eq!(m.find(app("tool")), found("main.desktop", Rule::Exec));
    let args = [
        "electron28".to_owned(),
        "/usr/lib/notes/notes.asar".to_owned(),
    ];
    let electron = Window {
        app_id: "",
        exe: Some(Path::new("/usr/lib/electron28/electron")),
        args: &args,
    };
    assert_eq!(m.find(electron), found("node.desktop", Rule::Process));
    // Only the first program on the command line counts; later arguments
    // are files and options.
    let args = [
        "/usr/bin/unknown".to_owned(),
        "/usr/share/code/code".to_owned(),
    ];
    let first_only = Window {
        app_id: "",
        exe: None,
        args: &args,
    };
    assert_eq!(m.find(first_only), None);
    let unknown = Window {
        app_id: "",
        exe: Some(Path::new("/usr/bin/unknown")),
        args: &["/usr/bin/unknown".to_owned()],
    };
    assert_eq!(m.find(unknown), None);
}

#[test]
fn a_process_is_known_behind_the_options_of_its_launcher() {
    let m = matcher(&[
        (
            "viewer.desktop",
            "Exec=java -cp /opt/lib.jar -jar /opt/viewer.jar",
        ),
        ("notes.desktop", "Exec=python3 -W ignore /opt/notes.py"),
        ("backup.desktop", "Exec=pkexec backup"),
        ("lib.desktop", "Exec=/opt/lib"),
        ("script.desktop", "Exec=perl -W /opt/script.pl"),
        ("game.desktop", "Exec=wine /opt/Game.exe"),
    ]);
    let process = |line: &str, exe: &str| {
        let args: Vec<String> = line.split(' ').map(str::to_owned).collect();
        let window = Window {
            app_id: "",
            exe: Some(Path::new(exe)),
            args: &args,
        };
        m.find(window).map(|found| found.id.to_owned())
    };
    for (line, exe, id) in [
        (
            "java -cp /opt/lib.jar -jar /opt/viewer.jar",
            "/usr/lib/jvm/bin/java",
            Some("viewer.desktop"),
        ),
        (
            "python3 -W ignore /opt/notes.py",
            "/usr/bin/python3.12",
            Some("notes.desktop"),
        ),
        // Not a value for this one.
        (
            "perl -W /opt/script.pl",
            "/usr/bin/perl",
            Some("script.desktop"),
        ),
        (
            "pkexec -u root backup",
            "/usr/bin/pkexec",
            Some("backup.desktop"),
        ),
        // Wine has been updated since.
        (
            "/opt/Game.exe",
            "/usr/lib/wine/wine64-preloader (deleted)",
            Some("game.desktop"),
        ),
        ("wine /opt/Game.exe", "/usr/bin/bash", Some("game.desktop")),
        // Somebody looks for it.
        ("grepper wine Game.exe", "/usr/bin/grepper", None),
    ] {
        assert_eq!(process(line, exe).as_deref(), id, "{line}");
    }
}

#[test]
fn an_id_may_itself_end_with_desktop() {
    let m = matcher(&[
        ("org.telegram.desktop.desktop", "Exec=Telegram -- %u"),
        ("extra.desktop", "Exec=flatpak run org.example.desktop"),
        ("desktop.desktop", "Exec=other"),
    ]);
    let telegram = "org.telegram.desktop.desktop";
    assert_eq!(
        m.find(app("org.telegram.desktop")),
        found(telegram, Rule::DesktopId)
    );
    assert_eq!(m.find(app(telegram)), found(telegram, Rule::DesktopId));
    assert_eq!(
        m.find(app("Org.Telegram.Desktop")),
        found(telegram, Rule::Loose)
    );
    assert_eq!(
        m.find(app("org.example.desktop")),
        found("extra.desktop", Rule::Flatpak)
    );
    // The ending is not the last part of a name.
    assert_eq!(m.find(app("org.unknown.desktop")), None);
}

#[test]
fn the_whole_name_counts_more_than_its_last_part() {
    let m = matcher(&[
        ("firefox.desktop", "Exec=firefox %u"),
        (
            "org.mozilla.firefox.desktop",
            "Exec=flatpak run org.mozilla.firefox",
        ),
        ("settings.desktop", "Exec=settings"),
        ("org.foo.settings.desktop", "Exec=foo"),
    ]);
    for (app_id, id) in [
        ("Firefox", "firefox.desktop"),
        ("org.mozilla.Firefox", "org.mozilla.firefox.desktop"),
        ("org.foo.Settings", "org.foo.settings.desktop"),
    ] {
        assert_eq!(m.find(app(app_id)), found(id, Rule::Loose), "{app_id}");
    }
}

#[test]
fn an_app_in_the_menus_counts_more_than_the_case_of_a_hidden_one() {
    let hidden = ("foo.desktop", "Exec=a\nNoDisplay=true");
    let m = matcher(&[hidden, ("org.x.Foo.desktop", "Exec=b")]);
    assert_eq!(
        m.find(app("Foo")),
        found("org.x.Foo.desktop", Rule::ReverseDns)
    );
    assert_eq!(m.find(app("foo")), found("foo.desktop", Rule::DesktopId));
    let m = matcher(&[hidden]);
    assert_eq!(m.find(app("Foo")), found("foo.desktop", Rule::Loose));
    // The whole name of a hidden one is still more than the last part.
    let m = matcher(&[
        ("org.foo.settings.desktop", "Exec=a\nNoDisplay=true"),
        ("settings.desktop", "Exec=b"),
    ]);
    assert_eq!(
        m.find(app("org.foo.Settings")),
        found("org.foo.settings.desktop", Rule::Loose)
    );
}

#[test]
fn a_script_with_a_common_name_is_known_by_its_path() {
    let m = matcher(&[
        ("notes.desktop", "Exec=electron28 /usr/lib/notes/app.asar"),
        ("mail.desktop", "Exec=electron28 /usr/lib/mail/app.asar"),
        ("tool.desktop", "Exec=python3 /usr/share/tool/main.py"),
        ("native.desktop", "Exec=/opt/native/main"),
        ("named.desktop", "Exec=python3 /usr/share/named/named.py"),
        // The system runs these with the interpreter of their first line.
        ("direct.desktop", "Exec=/usr/share/direct/main.py"),
        ("shell.desktop", "Exec=/opt/shell/start"),
        ("second.desktop", "Exec=/opt/second/run"),
        ("third.desktop", "Exec=/opt/third/run"),
    ]);
    let process_of = |app_id: &str, exe: &str, script: &str| {
        let args = [exe.to_owned(), script.to_owned()];
        let window = Window {
            app_id,
            exe: Some(Path::new(exe)),
            args: &args,
        };
        m.find(window).map(|found| found.id.to_owned())
    };
    let process = |exe: &str, script: &str| process_of("", exe, script);
    let electron = "/usr/lib/electron28/electron";
    let python = "/usr/bin/python3";
    for (exe, script, id) in [
        (electron, "/usr/lib/notes/app.asar", Some("notes.desktop")),
        (electron, "/usr/lib/mail/app.asar", Some("mail.desktop")),
        (electron, "/usr/lib/other/app.asar", None),
        (python, "/usr/share/tool/main.py", Some("tool.desktop")),
        (python, "/usr/share/other/main.py", None),
        (python, "/usr/share/direct/main.py", Some("direct.desktop")),
        ("/usr/bin/bash", "/opt/shell/start", Some("shell.desktop")),
        ("/usr/bin/bash", "/opt/other/start", None),
        ("/opt/native/main", "--x", Some("native.desktop")),
        ("/opt/second/run", "--x", Some("second.desktop")),
        ("/opt/third/run", "--x", Some("third.desktop")),
        // Started another way, such as through a link.
        (python, "/usr/bin/named", Some("named.desktop")),
    ] {
        assert_eq!(process(exe, script).as_deref(), id, "{exe} {script}");
        // A window that has the name of its script says no more than that.
        if exe == python && script.ends_with("/main.py") {
            assert_eq!(process_of("main.py", exe, script).as_deref(), id);
        }
    }
    assert_eq!(m.find(app("main.py")), None);
    assert_eq!(m.find(app("main")), found("native.desktop", Rule::Exec));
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
    assert_eq!(launcher("python3.1-2"), None);
    assert_eq!(launcher("python3,2"), None);
    assert_eq!(launcher("python3."), None);
    assert_eq!(launcher("electron28"), Some("electron"));
    assert_eq!(launcher("wine64"), Some("wine"));
    assert_eq!(launcher("wine64-preloader"), Some("wine64-preloader"));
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
    assert_eq!(
        flatpak_app(&[
            "run",
            "--branch",
            "stable",
            "--command",
            "spotify",
            "com.spotify.Client"
        ]),
        Some("com.spotify.Client")
    );
    assert_eq!(flatpak_app(&["run", "org.a.B//beta"]), Some("org.a.B"));
    assert_eq!(
        flatpak_app(&["run", "org.a.B/x86_64/stable"]),
        Some("org.a.B")
    );
    assert_eq!(launcher("python3.12"), Some("python"));
    assert_eq!(launcher("bash"), Some("bash"));
    assert_eq!(launcher("python3.tool"), None);
    assert_eq!(launcher("kate"), None);
    assert_eq!(program_key("/opt/Obsidian-1.5.12.AppImage"), "obsidian");
    assert_eq!(
        program_key("balenaEtcher-1.18.11-x64.AppImage"),
        "balenaetcher"
    );
    assert_eq!(program_key("nvim.appimage"), "nvim");
    assert_eq!(program_key("App2Go-1.0.AppImage"), "app2go");
    assert_eq!(program_key("c++2-1.0.AppImage"), "c++2");
    assert_eq!(program_key("my-app-1.0.AppImage"), "my-app");
    assert!(!is_app_image(".AppImage"));
    assert!(is_app_image("a.APPIMAGE"));
    assert_eq!(
        flatpak_app(&["run", "io.github.user.App"]),
        Some("io.github.user.App")
    );
    assert_eq!(program_key("tool.py"), "tool");
    assert_eq!(program_key(".py"), ".py");
    assert_eq!(program_key("Tool_Bin"), "tool-bin");
    assert_eq!(
        app_image_entry_name("appimagekit_0a9f-Obsidian"),
        Some("Obsidian")
    );
    assert_eq!(app_image_entry_name("appimagekit_xyz-Obsidian"), None);
    assert_eq!(app_image_entry_name("appimagekit_0a9f-"), None);
    assert_eq!(
        skip_env_settings(&["-u", "X", "A=1", "--", "-app"]),
        ["-app"]
    );
    assert_eq!(
        skip_env_settings(&["-i", "A=1", "app", "B=2"]),
        ["app", "B=2"]
    );
}

#[test]
fn the_entry_shown_in_menus_wins_over_its_helpers() {
    let m = matcher(&[
        (
            "code_code.desktop",
            "Exec=/snap/bin/code --force-user-env %F\nStartupWMClass=code_code\nX-SnapInstanceName=code",
        ),
        (
            "code_code-url-handler.desktop",
            "Exec=/snap/bin/code --open-url %U\nNoDisplay=true\nX-SnapInstanceName=code",
        ),
        (
            "editor.desktop",
            "Exec=/usr/share/editor/editor %F\nStartupWMClass=Editor",
        ),
        (
            "editor-url-handler.desktop",
            "Exec=/usr/share/editor/editor --open-url %U\nStartupWMClass=Editor\nNoDisplay=true",
        ),
        ("one.desktop", "Exec=shared"),
        ("two.desktop", "Exec=shared"),
    ]);
    assert_eq!(m.find(app("code")), found("code_code.desktop", Rule::Snap));
    assert_eq!(
        m.find(app("Editor")),
        found("editor.desktop", Rule::WmClass)
    );
    // Two shown applications: still neither.
    assert_eq!(m.find(app("shared")), None);
}

#[test]
fn games_and_web_apps_leave_the_program_names_alone() {
    let ext = "agimnkijcaahngcdmfeangaknmldooml";
    let other = "fmgjjmmmlfnkbppncabfkddbjimcfncm";
    let third = "kjgfgldnnfoeklkmfkjfagphfepbbdan";
    let m = matcher(&[
        ("steam-runtime.desktop", "Exec=/usr/bin/steam-runtime %U"),
        ("Portal 2.desktop", "Exec=steam steam://rungameid/620"),
        (
            "brave-browser.desktop",
            "Exec=/opt/brave.com/brave/brave %U",
        ),
        (
            &format!("brave-{ext}-Default.desktop"),
            &format!("Exec=/opt/brave.com/brave/brave --app-id={ext}"),
        ),
        // Web apps found by `--app-id` and by `crx_` alone.
        (
            "youtube.desktop",
            &format!("Exec=chromium --app-id={other}"),
        ),
        (
            "music.desktop",
            &format!("Exec=x\nStartupWMClass=crx_{third}"),
        ),
    ]);
    assert_eq!(m.find(app("steam")), None);
    let brave = Window {
        app_id: "",
        exe: Some(Path::new("/opt/brave.com/brave/brave")),
        args: &[],
    };
    assert_eq!(m.find(brave), found("brave-browser.desktop", Rule::Process));
    assert_eq!(
        m.find(app(&format!("crx_{other}"))),
        found("youtube.desktop", Rule::WebApp)
    );
    assert_eq!(
        m.find(app(&format!("chrome-{third}-Default"))),
        found("music.desktop", Rule::WebApp)
    );
}

#[test]
fn app_images() {
    let m = matcher(&[
        (
            "obsidian.desktop",
            "Exec=/home/u/Apps/Obsidian-1.5.12.AppImage %u",
        ),
        (
            "appimagekit_5d41402abc4b2a76b9719d911017c592-Joplin.desktop",
            "Exec=/home/u/Apps/joplin.AppImage",
        ),
        (
            "appimagekit_7d793037a0760186574b0282f2f435e7-Etcher.desktop",
            "Exec=/home/u/x/a.AppImage",
        ),
        (
            "notes.desktop",
            "Exec=/home/u/Apps/My-Notes-2.0.1-x86_64.AppImage",
        ),
    ]);
    assert_eq!(
        m.find(app("Obsidian")),
        found("obsidian.desktop", Rule::Loose)
    );
    assert_eq!(
        m.find(app("etcher")),
        found(
            "appimagekit_7d793037a0760186574b0282f2f435e7-Etcher.desktop",
            Rule::AppImage
        )
    );
    // An AppImage runs from a temporary mount; its program keeps the name.
    let mounted = Window {
        app_id: "",
        exe: Some(Path::new("/tmp/.mount_ObsidiAbC123/obsidian")),
        args: &[],
    };
    assert_eq!(m.find(mounted), found("obsidian.desktop", Rule::Process));
    assert_eq!(
        m.find(app("my-notes")),
        found("notes.desktop", Rule::AppImage)
    );
    let joplin = Window {
        app_id: "@joplinapp-desktop",
        exe: Some(Path::new("/tmp/.mount_JoplinXyZ/@joplinapp-desktop")),
        args: &[],
    };
    assert_eq!(m.find(joplin), None);
    assert_eq!(
        m.find(app("joplin")),
        found(
            "appimagekit_5d41402abc4b2a76b9719d911017c592-Joplin.desktop",
            Rule::AppImage
        )
    );
}

#[test]
fn env_options_before_the_program() {
    let m = matcher(&[
        (
            "app.desktop",
            "Exec=env -u WAYLAND_DISPLAY GDK_BACKEND=x11 /usr/bin/real-app",
        ),
        (
            "player-launcher.desktop",
            "Exec=env -i flatpak run --branch stable org.example.Flat//stable",
        ),
    ]);
    assert_eq!(m.find(app("real-app")), found("app.desktop", Rule::Exec));
    assert_eq!(
        m.find(app("org.example.Flat")),
        found("player-launcher.desktop", Rule::Flatpak)
    );
}

#[test]
fn second_review_cases() {
    let ext = "agimnkijcaahngcdmfeangaknmldooml";
    let m = matcher(&[
        (
            "steam-flatpak.desktop",
            "Exec=/usr/bin/flatpak run com.valvesoftware.Steam %U",
        ),
        (
            "Game.desktop",
            "Exec=flatpak run com.valvesoftware.Steam steam://rungameid/620",
        ),
        (
            "admin-tool.desktop",
            "Exec=pkexec env DISPLAY=:0 /usr/sbin/synaptic",
        ),
        ("gparted.desktop", "Exec=sudo -u root /usr/bin/gparted-bin"),
        ("tool.desktop", "Exec=python3 -W ignore /usr/bin/pytool.py"),
        ("inline.desktop", "Exec=python3 -c \"import x\""),
        ("jar.desktop", "Exec=java -cp /x/lib.jar -jar /x/japp.jar"),
        (
            "rt.desktop",
            "Exec=flatpak run --runtime org.gnome.Platform --talk-name org.a.B org.example.Real",
        ),
        ("kee.desktop", "Exec=/apps/KeePassXC-x86_64.AppImage"),
        ("ls.desktop", "Exec=/apps/Logseq-linux-x64-0.10.9.AppImage"),
        ("obs.desktop", "Exec=/apps/Notes-v1.5.12.AppImage"),
        ("viewer.desktop", "Exec=env -iu FOO /usr/bin/real-viewer"),
        ("named.desktop", "Exec=env -a shown /usr/bin/argv-app"),
        // A shell's argument is a script for the shell, not the application.
        ("shelled.desktop", "Exec=bash /usr/bin/start-script"),
        ("brave-browser.desktop", "Exec=brave"),
        (
            "custom-pwa.desktop",
            &format!("Exec=brave --profile-directory=Default\nStartupWMClass=chrome-{ext}-Default"),
        ),
        (
            "wine-Programs-Pad.desktop",
            "Exec=wine C:\\\\\\\\x\\\\\\\\pad.exe",
        ),
    ]);
    // A game run through Flatpak Steam leaves Steam's ID to Steam.
    assert_eq!(
        m.find(app("com.valvesoftware.Steam")),
        found("steam-flatpak.desktop", Rule::Flatpak)
    );
    assert_eq!(
        m.find(app("synaptic")),
        found("admin-tool.desktop", Rule::Exec)
    );
    assert_eq!(
        m.find(app("gparted-bin")),
        found("gparted.desktop", Rule::Exec)
    );
    assert_eq!(m.find(app("root")), None);
    assert_eq!(m.find(app("pytool")), found("tool.desktop", Rule::Exec));
    assert_eq!(m.find(app("ignore")), None);
    assert_eq!(m.find(app("env")), None);
    assert_eq!(m.find(app("japp")), found("jar.desktop", Rule::Exec));
    assert_eq!(m.find(app("lib")), None);
    assert_eq!(
        m.find(app("org.example.Real")),
        found("rt.desktop", Rule::Flatpak)
    );
    assert_eq!(m.find(app("org.gnome.Platform")), None);
    assert_eq!(
        m.find(app("keepassxc")),
        found("kee.desktop", Rule::AppImage)
    );
    assert_eq!(m.find(app("logseq")), found("ls.desktop", Rule::AppImage));
    assert_eq!(m.find(app("notes")), found("obs.desktop", Rule::AppImage));
    assert_eq!(
        m.find(app("real-viewer")),
        found("viewer.desktop", Rule::Exec)
    );
    assert_eq!(m.find(app("foo")), None);
    assert_eq!(m.find(app("start-script")), None);
    assert_eq!(m.find(app("argv-app")), found("named.desktop", Rule::Exec));
    assert_eq!(
        m.find(app("brave")),
        found("brave-browser.desktop", Rule::Exec)
    );
    assert_eq!(
        m.find(app(&format!("crx_{ext}"))),
        found("custom-pwa.desktop", Rule::WebApp)
    );
    // A `.exe` handed to a program that is not Wine is only a file.
    let args = ["/usr/bin/unknown".to_owned(), "/home/u/pad.exe".to_owned()];
    let not_wine = Window {
        app_id: "",
        exe: Some(Path::new("/usr/bin/unknown")),
        args: &args,
    };
    assert_eq!(m.find(not_wine), None);
    let args = ["C:\\x\\pad.exe".to_owned()];
    let wine = Window {
        app_id: "",
        exe: Some(Path::new("/usr/bin/wine64-preloader")),
        args: &args,
    };
    assert_eq!(
        m.find(wine),
        found("wine-Programs-Pad.desktop", Rule::Process)
    );
    assert_eq!(interpreted_program("python", &["-m", "pkg"]), None);
    let words = [
        "sudo", "-u", "root", "A=1", "pkexec", "env", "B=2", "app", "-x",
    ];
    assert_eq!(program_and_rest(&words), Some(("app", &["-x"][..])));
    assert_eq!(
        program_and_rest(&["sudo", "--", "a=b"]),
        Some(("a=b", &[][..]))
    );
    assert_eq!(program_and_rest(&["sudo", "-u"]), None);
    for words in [
        ["sudo", "-Eu", "root", "app"],
        ["sudo", "-E", "-uroot", "app"],
    ] {
        assert_eq!(
            program_and_rest(&words),
            Some(("app", &[][..])),
            "{words:?}"
        );
    }
    let odd = "/opt/a=b/app";
    for base in ["sudo", "pkexec"] {
        assert_eq!(program_and_rest(&[base, odd]), Some((odd, &[][..])));
    }
    assert_eq!(
        flatpak_app(&["run", "--env", "A=1.2.3", "org.a.B"]),
        Some("org.a.B")
    );
    assert_eq!(flatpak_app(&["run", "A=x.y.z"]), None);
    assert_eq!(flatpak_app(&["run", "--x.y.z", "org.a.B"]), Some("org.a.B"));
    assert_eq!(
        flatpak_app(&["run", "org.my_app.Tool-1"]),
        Some("org.my_app.Tool-1")
    );
    for bad in ["org.a+b.C", "org.a!b.C", "org.a~b.C", "org.a`b.C"] {
        assert_eq!(flatpak_app(&["run", bad]), None, "{bad}");
    }
    assert_eq!(program_key("-1.0.AppImage"), "");
}

#[test]
fn the_id_of_a_flatpak_counts_more_than_its_last_part() {
    let native = ("steam.desktop", "Exec=/usr/bin/steam");
    let flatpak = "Exec=/usr/bin/flatpak run com.valvesoftware.Steam %U";
    let m = matcher(&[native, ("steam-flatpak.desktop", flatpak)]);
    // Also with other letters, as some programs name their windows.
    for app_id in ["com.valvesoftware.Steam", "com.valvesoftware.steam"] {
        let expected = found("steam-flatpak.desktop", Rule::Flatpak);
        assert_eq!(m.find(app(app_id)), expected, "{app_id}");
    }
    assert_eq!(
        m.find(app("steam")),
        found("steam.desktop", Rule::DesktopId)
    );
    let m = matcher(&[native]);
    assert_eq!(
        m.find(app("com.valvesoftware.Steam")),
        found("steam.desktop", Rule::ReverseDns)
    );
}

#[test]
fn a_helper_leaves_the_name_to_the_app_in_the_menus() {
    let helper = (
        "editor-url-handler.desktop",
        "Exec=a\nStartupWMClass=Editor\nNoDisplay=true",
    );
    for (id, keys, rule) in [
        ("editor.desktop", "Exec=b", Rule::Loose),
        ("org.x.Editor.desktop", "Exec=b", Rule::ReverseDns),
        (
            "editor_editor.desktop",
            "Exec=b\nX-SnapInstanceName=editor",
            Rule::Snap,
        ),
    ] {
        let m = matcher(&[helper, (id, keys)]);
        assert_eq!(m.find(app("Editor")), found(id, rule), "{id}");
    }
    // Alone, or with another helper, it has the name.
    let alone = found(helper.0, Rule::WmClass);
    assert_eq!(matcher(&[helper]).find(app("Editor")), alone);
    let m = matcher(&[helper, ("editor.desktop", "Exec=b\nNoDisplay=true")]);
    assert_eq!(m.find(app("Editor")), alone);
    // One that only differs in its letters, and a Snap.
    let m = matcher(&[
        ("code.desktop", "Exec=a\nNoDisplay=true"),
        ("code_code.desktop", "Exec=b\nX-SnapInstanceName=code"),
    ]);
    assert_eq!(m.find(app("Code")), found("code_code.desktop", Rule::Snap));
}

#[test]
fn a_page_in_its_own_window_leaves_the_program_to_the_browser() {
    let browser = ("chromium.desktop", "Exec=/usr/lib/chromium/chrome-bin %U");
    let page = (
        "page.desktop",
        "Exec=/usr/lib/chromium/chrome-bin --app=https://example.org/",
    );
    let window = Window {
        exe: Some(Path::new("/usr/lib/chromium/chrome-bin")),
        ..Window::default()
    };
    let m = matcher(&[browser, page]);
    assert_eq!(m.find(window), found("chromium.desktop", Rule::Process));
    // A program that is only there for one page.
    let m = matcher(&[page]);
    assert_eq!(m.find(window), found("page.desktop", Rule::Process));
    // Not a page: two apps of one program, and it is neither's.
    let m = matcher(&[browser, ("other.desktop", "Exec=chrome-bin --app=settings")]);
    assert_eq!(m.find(window), None);
}

#[test]
fn what_an_administrator_runs_is_found_as_without() {
    let m = matcher(&[
        ("shell.desktop", "Exec=pkexec sh -c \"cd /x && ./foo\""),
        ("script.desktop", "Exec=pkexec bash /usr/bin/start-script"),
        ("tool.desktop", "Exec=sudo python3 -W ignore /x/pytool.py"),
        ("argv.desktop", "Exec=pkexec env -a shown /usr/sbin/real"),
        ("flat.desktop", "Exec=sudo -u me flatpak run org.a.Flat"),
        ("one.desktop", "Exec=pkexec /opt/one/same"),
        ("two.desktop", "Exec=pkexec /opt/two/same"),
    ]);
    for nobody in ["foo", "start-script", "ignore", "shown", "me", "same"] {
        assert_eq!(m.find(app(nobody)), None, "{nobody}");
    }
    assert_eq!(m.find(app("pytool")), found("tool.desktop", Rule::Exec));
    assert_eq!(m.find(app("real")), found("argv.desktop", Rule::Exec));
    assert_eq!(
        m.find(app("org.a.Flat")),
        found("flat.desktop", Rule::Flatpak)
    );
    // Of two with one name the path tells which: `pkexec` becomes the program,
    // and `sudo` stays before it.
    let args = ["pkexec".to_owned(), "/opt/two/same".to_owned()];
    for (exe, args) in [
        ("/usr/bin/pkexec", &args[..]),
        ("/opt/two/same", &args[1..]),
    ] {
        let window = Window {
            exe: Some(Path::new(exe)),
            args,
            ..Window::default()
        };
        assert_eq!(m.find(window), found("two.desktop", Rule::Process), "{exe}");
    }
}
