use std::{env, io};

use super::*;
use crate::gettext::tests::catalog;

/// A scratch folder with a user (`home`) and two system data folders.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let folder = env::temp_dir().join(format!("muelle-xdg-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        Self(folder)
    }

    fn write(&self, file: &str, text: &str) -> io::Result<()> {
        let path = self.0.join(file);
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        fs::write(path, text)
    }

    fn app(&self, file: &str, name: &str, extra: &str) -> io::Result<()> {
        let text = format!("[Desktop Entry]\nType=Application\nName={name}\nExec=a\n{extra}\n");
        self.write(file, &text)
    }

    fn dirs(&self) -> BaseDirs {
        BaseDirs {
            data_home: self.0.join("home"),
            data_dirs: vec![self.0.join("first"), self.0.join("second")],
            ..BaseDirs::new(|_| None, None)
        }
    }

    /// The name of the application with this ID.
    fn find(&self, id: &str) -> Option<String> {
        Finder::new(&self.dirs(), &Locale::default())
            .find(id)
            .map(|entry| entry.name)
    }

    /// The ID and name of everything installed.
    fn installed(&self) -> Vec<(String, String)> {
        installed(&self.dirs(), &Locale::default())
            .into_iter()
            .map(|(id, entry)| (id, entry.name))
            .collect()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(id, name)| ((*id).to_owned(), (*name).to_owned()))
        .collect()
}

#[test]
fn the_most_important_folder_wins() -> io::Result<()> {
    let scratch = Scratch::new("order");
    scratch.app("home/applications/a.desktop", "Home", "")?;
    scratch.app("first/applications/a.desktop", "First", "")?;
    scratch.app("first/applications/b.desktop", "First", "")?;
    scratch.app("second/applications/b.desktop", "Second", "")?;
    scratch.app("second/applications/c.desktop", "Second", "")?;
    let expected = [
        ("a.desktop", "Home"),
        ("b.desktop", "First"),
        ("c.desktop", "Second"),
    ];
    assert_eq!(scratch.installed(), pairs(&expected));
    Ok(())
}

#[test]
fn subfolders_are_part_of_the_id() -> io::Result<()> {
    let scratch = Scratch::new("id");
    scratch.app("first/applications/kde/sub/a.desktop", "Deep", "")?;
    scratch.app("home/applications/kde-sub-a.desktop", "Home", "")?;
    scratch.app("first/applications/wine/b.desktop", "Wine", "")?;
    let expected = [("kde-sub-a.desktop", "Home"), ("wine-b.desktop", "Wine")];
    assert_eq!(scratch.installed(), pairs(&expected));
    Ok(())
}

/// The specification leaves this open; it must not depend on the disk's order.
#[test]
fn a_subfolder_wins_over_the_same_id_next_to_it() -> io::Result<()> {
    let scratch = Scratch::new("same-id");
    scratch.app("first/applications/kde-a.desktop", "Beside", "")?;
    scratch.app("first/applications/kde/a.desktop", "Inside", "")?;
    assert_eq!(scratch.installed(), pairs(&[("kde-a.desktop", "Inside")]));
    Ok(())
}

#[test]
fn a_hidden_entry_removes_the_application_but_a_broken_one_does_not() -> io::Result<()> {
    let scratch = Scratch::new("hidden");
    scratch.app("home/applications/deleted.desktop", "A", "Hidden=true")?;
    scratch.app("first/applications/deleted.desktop", "A", "")?;
    scratch.write("home/applications/broken.desktop", "")?;
    scratch.app("first/applications/broken.desktop", "B", "")?;
    scratch.app("first/applications/helper.desktop", "C", "NoDisplay=true")?;
    let expected = [("broken.desktop", "B"), ("helper.desktop", "C")];
    assert_eq!(scratch.installed(), pairs(&expected));
    Ok(())
}

#[test]
fn other_files_are_ignored() -> io::Result<()> {
    let scratch = Scratch::new("other");
    scratch.app("first/applications/a.desktop.bak", "A", "")?;
    scratch.app("first/applications/folder.desktop/readme", "A", "")?;
    scratch.app("first/a.desktop", "A", "")?;
    assert!(scratch.installed().is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn links_are_followed_without_looping() -> io::Result<()> {
    use std::os::unix::fs::symlink;

    let scratch = Scratch::new("links");
    scratch.app("store/a.desktop", "A", "")?;
    scratch.app("store/sub/b.desktop", "B", "")?;
    fs::create_dir_all(scratch.0.join("first/applications"))?;
    let applications = scratch.0.join("first/applications");
    symlink(
        scratch.0.join("store/a.desktop"),
        applications.join("a.desktop"),
    )?;
    symlink(scratch.0.join("store/sub"), applications.join("sub"))?;
    symlink(&applications, applications.join("loop"))?;
    symlink(scratch.0.join("missing"), applications.join("c.desktop"))?;
    let expected = [("a.desktop", "A"), ("sub-b.desktop", "B")];
    assert_eq!(scratch.installed(), pairs(&expected));
    Ok(())
}

/// Many of each, because folders are not listed in a fixed order.
#[cfg(target_os = "linux")]
#[test]
fn one_bad_item_does_not_stop_the_search() -> io::Result<()> {
    use std::{
        ffi::OsStr,
        os::unix::{ffi::OsStrExt, fs::symlink},
    };

    let scratch = Scratch::new("bad-items");
    let applications = scratch.0.join("first/applications");
    for index in 0..8_u8 {
        scratch.app(&format!("first/applications/{index}.desktop"), "A", "")?;
        scratch.app(&format!("first/applications/{index}/b.desktop"), "B", "")?;
        symlink(&applications, applications.join(format!("loop{index}")))?;
        let not_utf8 = [b'0' + index, 0xff];
        fs::write(applications.join(OsStr::from_bytes(&not_utf8)), "")?;
    }
    assert_eq!(scratch.installed().len(), 16);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_folder_linked_twice_keeps_its_first_name() -> io::Result<()> {
    let scratch = Scratch::new("linked-twice");
    scratch.app("store/a.desktop", "A", "")?;
    let applications = scratch.0.join("first/applications");
    fs::create_dir_all(&applications)?;
    for name in ["m", "b", "z", "c"] {
        std::os::unix::fs::symlink(scratch.0.join("store"), applications.join(name))?;
    }
    assert_eq!(scratch.installed(), pairs(&[("b-a.desktop", "A")]));
    Ok(())
}

#[test]
fn one_application_is_found_as_the_whole_list_has_it() -> io::Result<()> {
    let scratch = Scratch::new("find");
    scratch.app("home/applications/a.desktop", "Home", "")?;
    scratch.app("first/applications/a.desktop", "First", "")?;
    scratch.app("second/applications/c.desktop", "Second", "NoDisplay=true")?;
    scratch.app("first/applications/kde/sub/a.desktop", "Deep", "")?;
    // The same ID twice in one folder, once with a broken file first.
    scratch.app("first/applications/x/a.desktop", "Inside", "")?;
    scratch.app("first/applications/x-a.desktop", "Beside", "")?;
    scratch.write("first/applications/y/a.desktop", "")?;
    scratch.app("first/applications/y-a.desktop", "Beside", "")?;
    // Deleted by the user, broken, and broken over a deleted one.
    scratch.app("home/applications/deleted.desktop", "A", "Hidden=true")?;
    scratch.app("first/applications/deleted.desktop", "A", "")?;
    scratch.write("home/applications/broken.desktop", "")?;
    scratch.app("first/applications/broken.desktop", "First", "")?;
    scratch.write("home/applications/both.desktop", "")?;
    scratch.app("first/applications/both.desktop", "A", "Hidden=true")?;
    scratch.app("second/applications/both.desktop", "A", "")?;
    let expected = [
        ("a.desktop", Some("Home")),
        ("both.desktop", None),
        ("broken.desktop", Some("First")),
        ("c.desktop", Some("Second")),
        ("deleted.desktop", None),
        ("kde-sub-a.desktop", Some("Deep")),
        ("x-a.desktop", Some("Inside")),
        ("y-a.desktop", Some("Beside")),
    ];
    for (id, name) in expected {
        assert_eq!(scratch.find(id).as_deref(), name, "{id}");
    }
    let listed: Vec<_> = expected
        .into_iter()
        .filter_map(|(id, name)| Some((id, name?)))
        .collect();
    assert_eq!(scratch.installed(), pairs(&listed));
    Ok(())
}

#[test]
fn only_a_whole_id_finds_an_application() -> io::Result<()> {
    let scratch = Scratch::new("find-id");
    scratch.app("first/applications/kde/a.desktop", "A", "")?;
    scratch.app("first/a.desktop", "Outside", "")?;
    assert_eq!(scratch.find("kde-a.desktop").as_deref(), Some("A"));
    let absolute = scratch.0.join("first/a.desktop");
    for id in [
        "",
        "a.desktop",
        "kde-a",
        "KDE-A.desktop",
        "kde/a.desktop",
        "../a.desktop",
        "../applications/kde/a.desktop",
        "kde-a.desktop.bak",
        "missing.desktop",
        &absolute.to_string_lossy(),
    ] {
        assert_eq!(scratch.find(id), None, "{id}");
    }
    Ok(())
}

/// As on Ubuntu, where the entries have no translations of their own.
#[test]
fn names_come_from_the_catalog_that_the_entry_names() -> io::Result<()> {
    let scratch = Scratch::new("catalog");
    let texts = [("Files", "Dosyalar"), ("New Window", "Yeni Pencere")];
    for (folder, domain) in [("locale", "files"), ("locale-langpack", "pack")] {
        let folder = scratch.0.join("second").join(folder).join("tr/LC_MESSAGES");
        fs::create_dir_all(&folder)?;
        fs::write(folder.join(format!("{domain}.mo")), catalog(&texts, false))?;
    }
    let action = "Actions=new;\n[Desktop Action new]\nName=New Window\nExec=a";
    let domain = |key: &str, domain| format!("X-{key}-Gettext-Domain={domain}");
    let app = |id: &str, extra: &str| {
        let file = format!("first/applications/{id}.desktop");
        scratch.app(&file, "Files", &format!("{extra}\n{action}"))
    };
    app("ubuntu", &domain("Ubuntu", "pack"))?;
    app("gnome", &domain("GNOME", "files"))?;
    app(
        "own",
        &format!("Name[tr]=Benim\n{}", domain("Ubuntu", "pack")),
    )?;
    app("debian", &domain("Debian", "files"))?;
    let both = [domain("Ubuntu", "missing"), domain("GNOME", "files")];
    app("both", &both.join("\n"))?;
    app("none", "")?;
    app("missing", &domain("Ubuntu", "missing"))?;
    let locale = |value: &str| Locale::new(|name| (name == "LANG").then(|| value.to_owned()));
    let turkish = locale("tr_TR.UTF-8");
    let all = installed(&scratch.dirs(), &turkish);
    for (id, name, action) in [
        ("ubuntu", "Dosyalar", "Yeni Pencere"),
        ("gnome", "Dosyalar", "Yeni Pencere"),
        ("own", "Benim", "Yeni Pencere"),
        ("debian", "Dosyalar", "Yeni Pencere"),
        ("both", "Dosyalar", "Yeni Pencere"),
        ("none", "Files", "New Window"),
        ("missing", "Files", "New Window"),
    ] {
        let id = format!("{id}.desktop");
        let entry = Finder::new(&scratch.dirs(), &turkish).find(&id);
        let texts = entry
            .as_ref()
            .map(|entry| (&*entry.name, &*entry.actions[0].name));
        assert_eq!(texts, Some((name, action)), "{id}");
        assert_eq!(all.get(&id), entry.as_ref());
    }
    for other in ["C", "en_US.UTF-8", "de_DE.UTF-8"] {
        let entry = Finder::new(&scratch.dirs(), &locale(other)).find("ubuntu.desktop");
        assert_eq!(entry.map(|entry| entry.name).as_deref(), Some("Files"));
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn every_folder_of_applications_is_a_place_to_watch() -> io::Result<()> {
    let scratch = Scratch::new("places");
    scratch.app("home/applications/wine/Programs/a.desktop", "A", "")?;
    scratch.app("home/applications/b.desktop", "B", "")?;
    fs::create_dir_all(scratch.0.join("second"))?;
    // Both lead to folders that are already there.
    std::os::unix::fs::symlink("..", scratch.0.join("home/applications/wine/up"))?;
    std::os::unix::fs::symlink("home", scratch.0.join("first"))?;
    let folder = |path: &str| Place::Folder(scratch.0.join(path));
    let above = |path: &str, name: &str| Place::Above {
        folder: scratch.0.join(path),
        name: name.into(),
    };
    let expected = [
        folder("home/applications"),
        above("second", "applications"),
        folder("home/applications/wine"),
        folder("home/applications/wine/Programs"),
    ];
    assert_eq!(places(&scratch.dirs(), 64), expected);
    assert_eq!(places(&scratch.dirs(), 2), expected[..2]);
    // Several folders may be missing at once.
    fs::remove_dir(scratch.0.join("second"))?;
    let missing = BaseDirs {
        data_home: scratch.0.join("no/such/home"),
        data_dirs: vec![scratch.0.join("no/other"), scratch.0.join("second")],
        ..scratch.dirs()
    };
    assert_eq!(places(&missing, 64), [above("", "no"), above("", "second")]);
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_link_to_very_many_folders_takes_no_app_away() -> io::Result<()> {
    let scratch = Scratch::new("many");
    for index in 0..40 {
        for below in 0..40 {
            fs::create_dir_all(scratch.0.join(format!("disk/{index}/{below}/deep")))?;
        }
    }
    scratch.app("disk/39/39/deep/far.desktop", "Far", "")?;
    scratch.app("first/applications/z/sub/near.desktop", "Near", "")?;
    let link = scratch.0.join("first/applications/a");
    std::os::unix::fs::symlink(scratch.0.join("disk"), link)?;
    assert_eq!(
        scratch.installed(),
        pairs(&[("z-sub-near.desktop", "Near")])
    );
    Ok(())
}
