use std::{env, io};

use super::*;

/// A scratch folder with a user (`home`) and two theme folders.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let folder = env::temp_dir().join(format!("muelle-icons-{}-{name}", std::process::id()));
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

    /// An `index.theme` with these folders; each is `name:keys`, keys
    /// separated by spaces.
    fn theme(&self, root: &str, name: &str, inherits: &str, folders: &[&str]) -> io::Result<()> {
        let mut text = format!("[Icon Theme]\nName={name}\nInherits={inherits}\nDirectories=");
        let names: Vec<&str> = folders
            .iter()
            .map(|f| f.split(':').next().unwrap_or(f))
            .collect();
        text.push_str(&names.join(","));
        text.push('\n');
        for folder in folders {
            let (dir, keys) = folder.split_once(':').unwrap_or((folder, ""));
            text.push_str(&format!("\n[{dir}]\n"));
            for key in keys.split_whitespace() {
                text.push_str(key);
                text.push('\n');
            }
        }
        self.write(&format!("{root}/{name}/index.theme"), &text)
    }

    fn icon(&self, file: &str) -> io::Result<()> {
        self.write(file, "")
    }

    fn dirs(&self) -> IconDirs {
        IconDirs {
            themes: vec![self.0.join("home"), self.0.join("system")],
            pixmaps: vec![self.0.join("pixmaps")],
        }
    }

    fn lookup(&self, theme: &str) -> IconLookup {
        IconLookup::new(&self.dirs(), theme)
    }

    /// The found file relative to the scratch folder.
    fn find(&self, lookup: &IconLookup, icon: &str, size: u32, scale: u32) -> Option<String> {
        let path = lookup.find(icon, size, scale)?;
        let relative = path.strip_prefix(&self.0).ok()?;
        Some(relative.to_string_lossy().replace('\\', "/"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn found(path: &str) -> Option<String> {
    Some(path.to_owned())
}

#[test]
fn icon_dirs_follow_the_specification() {
    let base = BaseDirs {
        data_home: "/h/.local/share".into(),
        data_dirs: vec!["/usr/local/share".into(), "/usr/share".into()],
        ..BaseDirs::new(|_| None, None)
    };
    let dirs = IconDirs::new(&base, Some(Path::new("/h")));
    let themes: Vec<PathBuf> = [
        "/h/.icons",
        "/h/.local/share/icons",
        "/usr/local/share/icons",
        "/usr/share/icons",
    ]
    .map(PathBuf::from)
    .into();
    assert_eq!(dirs.themes, themes);
    let pixmaps: Vec<PathBuf> = [
        "/h/.local/share/pixmaps",
        "/usr/local/share/pixmaps",
        "/usr/share/pixmaps",
    ]
    .map(PathBuf::from)
    .into();
    assert_eq!(dirs.pixmaps, pixmaps);

    // Without `/usr/share` among the data folders, the pixmaps folder the
    // specification names is still added; a relative home is not used.
    let base = BaseDirs {
        data_dirs: vec!["/opt/share".into()],
        ..base
    };
    let dirs = IconDirs::new(&base, Some(Path::new("h")));
    assert_eq!(dirs.themes[0], PathBuf::from("/h/.local/share/icons"));
    assert_eq!(
        dirs.pixmaps.last(),
        Some(&PathBuf::from("/usr/share/pixmaps"))
    );
}

#[test]
fn exact_size_wins_over_order_and_closest_is_the_fallback() -> io::Result<()> {
    let s = Scratch::new("size");
    s.theme(
        "system",
        "t",
        "",
        &[
            "16:Size=16 Type=Fixed",
            "48:Size=48 Type=Fixed",
            "sc:Size=64 Type=Scalable MinSize=8 MaxSize=512",
        ],
    )?;
    s.icon("system/t/16/a.png")?;
    s.icon("system/t/48/a.png")?;
    s.icon("system/t/16/b.png")?;
    s.icon("system/t/48/b.png")?;
    let lookup = s.lookup("t");
    assert_eq!(s.find(&lookup, "a", 48, 1), found("system/t/48/a.png"));
    assert_eq!(s.find(&lookup, "a", 16, 1), found("system/t/16/a.png"));
    // 40 is 8 from 48 and 24 from 16.
    assert_eq!(s.find(&lookup, "a", 40, 1), found("system/t/48/a.png"));
    assert_eq!(s.find(&lookup, "a", 20, 1), found("system/t/16/a.png"));
    // A scalable folder matches every size in its range.
    s.icon("system/t/sc/c.svg")?;
    let lookup = s.lookup("t");
    assert_eq!(s.find(&lookup, "c", 300, 1), found("system/t/sc/c.svg"));
    assert_eq!(s.find(&lookup, "c", 1024, 1), found("system/t/sc/c.svg"));
    assert_eq!(s.find(&lookup, "missing", 48, 1), None);
    Ok(())
}

#[test]
fn equally_far_the_larger_icon_wins() -> io::Result<()> {
    let s = Scratch::new("tie");
    s.theme(
        "system",
        "t",
        "",
        &["32:Size=32", "64:Size=64", "16:Size=16"],
    )?;
    s.icon("system/t/32/a.png")?;
    s.icon("system/t/64/a.png")?;
    s.icon("system/t/16/a.png")?;
    let lookup = s.lookup("t");
    // 48 is 16 from both 32 and 64.
    assert_eq!(s.find(&lookup, "a", 48, 1), found("system/t/64/a.png"));
    // 24 is 8 from both 16 and 32.
    assert_eq!(s.find(&lookup, "a", 24, 1), found("system/t/32/a.png"));
    Ok(())
}

#[test]
fn inside_several_ranges_the_nearest_own_size_wins() -> io::Result<()> {
    let s = Scratch::new("ranges");
    // Ordered so that the list order alone would pick the wrong one.
    s.theme(
        "system",
        "t",
        "",
        &[
            "512:Size=512 MinSize=64 MaxSize=512 Type=Scalable",
            "svg:Size=128 MinSize=1 MaxSize=256 Type=Scalable",
            "256:Size=256 MinSize=64 MaxSize=256 Type=Scalable",
            "128:Size=128",
        ],
    )?;
    for dir in ["512", "256", "128"] {
        s.icon(&format!("system/t/{dir}/a.png"))?;
    }
    s.icon("system/t/svg/a.svg")?;
    s.icon("system/t/512/b.png")?;
    s.icon("system/t/svg/b.svg")?;
    s.icon("system/t/256/b.png")?;
    let lookup = s.lookup("t");
    // 64 at scale 2 is 128 device pixels: every folder holds it. The fixed
    // 128 wins over the scalable folder of the same size.
    assert_eq!(s.find(&lookup, "a", 64, 2), found("system/t/128/a.png"));
    assert_eq!(s.find(&lookup, "b", 64, 2), found("system/t/svg/b.svg"));
    assert_eq!(s.find(&lookup, "b", 240, 1), found("system/t/256/b.png"));
    Ok(())
}

#[test]
fn threshold_folders_match_near_sizes() -> io::Result<()> {
    let s = Scratch::new("threshold");
    s.theme("system", "t", "", &["32:Size=32 Threshold=4", "64:Size=64"])?;
    s.icon("system/t/32/a.png")?;
    s.icon("system/t/64/a.png")?;
    let lookup = s.lookup("t");
    // 36 is inside 32 ± 4; 62 inside 64 ± 2 (the default).
    assert_eq!(s.find(&lookup, "a", 36, 1), found("system/t/32/a.png"));
    assert_eq!(s.find(&lookup, "a", 62, 1), found("system/t/64/a.png"));
    // 50: 18 from 32, 14 from 64.
    assert_eq!(s.find(&lookup, "a", 50, 1), found("system/t/64/a.png"));
    Ok(())
}

#[test]
fn scale_must_match_exactly_but_counts_for_the_distance() -> io::Result<()> {
    let s = Scratch::new("scale");
    s.theme(
        "system",
        "t",
        "",
        &[
            "24:Size=24 Type=Fixed",
            "24@2:Size=24 Scale=2 Type=Fixed",
            "48:Size=48 Type=Fixed",
        ],
    )?;
    s.icon("system/t/24/a.png")?;
    s.icon("system/t/24@2/a.png")?;
    s.icon("system/t/48/a.png")?;
    let lookup = s.lookup("t");
    assert_eq!(s.find(&lookup, "a", 24, 2), found("system/t/24@2/a.png"));
    assert_eq!(s.find(&lookup, "a", 24, 1), found("system/t/24/a.png"));
    // Without the scaled folder, 24 at 2 is 48 device pixels.
    fs::remove_file(s.0.join("system/t/24@2/a.png"))?;
    let lookup = s.lookup("t");
    assert_eq!(s.find(&lookup, "a", 24, 2), found("system/t/48/a.png"));
    // A scale of 0 counts as 1.
    assert_eq!(s.find(&lookup, "a", 24, 0), found("system/t/24/a.png"));
    Ok(())
}

#[test]
fn inherited_themes_then_hicolor_then_pixmaps() -> io::Result<()> {
    let s = Scratch::new("chain");
    s.theme("system", "child", "parent,other", &["48:Size=48"])?;
    s.theme("system", "parent", "grand", &["48:Size=48"])?;
    s.theme("system", "grand", "", &["48:Size=48"])?;
    s.theme("system", "other", "", &["48:Size=48"])?;
    s.theme("system", "hicolor", "", &["48:Size=48"])?;
    s.icon("system/child/48/a.png")?;
    s.icon("system/grand/48/b.png")?;
    s.icon("system/other/48/b.png")?;
    s.icon("system/hicolor/48/c.png")?;
    s.icon("pixmaps/d.png")?;
    let lookup = s.lookup("child");
    let themes: Vec<&str> = lookup.themes().collect();
    // Depth first, as the specification's lookup recurses into each parent.
    assert_eq!(themes, ["child", "parent", "grand", "other", "hicolor"]);
    assert_eq!(s.find(&lookup, "a", 48, 1), found("system/child/48/a.png"));
    assert_eq!(s.find(&lookup, "b", 48, 1), found("system/grand/48/b.png"));
    assert_eq!(
        s.find(&lookup, "c", 48, 1),
        found("system/hicolor/48/c.png")
    );
    assert_eq!(s.find(&lookup, "d", 48, 1), found("pixmaps/d.png"));
    Ok(())
}

#[test]
fn a_closer_size_in_a_parent_does_not_beat_any_size_in_the_child() -> io::Result<()> {
    let s = Scratch::new("child-first");
    s.theme("system", "child", "parent", &["16:Size=16 Type=Fixed"])?;
    s.theme("system", "parent", "", &["48:Size=48 Type=Fixed"])?;
    s.icon("system/child/16/a.png")?;
    s.icon("system/parent/48/a.png")?;
    let lookup = s.lookup("child");
    assert_eq!(s.find(&lookup, "a", 48, 1), found("system/child/16/a.png"));
    Ok(())
}

#[test]
fn broken_chains_end() -> io::Result<()> {
    let s = Scratch::new("loop");
    s.theme("system", "a", "b,missing,hicolor", &["48:Size=48"])?;
    s.theme("system", "b", "a,../a", &["48:Size=48"])?;
    s.theme("system", "hicolor", "a", &["48:Size=48"])?;
    let lookup = s.lookup("a");
    let themes: Vec<&str> = lookup.themes().collect();
    assert_eq!(themes, ["a", "b", "hicolor"]);
    // A theme that is not installed still leaves hicolor.
    let lookup = s.lookup("missing");
    assert_eq!(lookup.themes().collect::<Vec<_>>(), ["hicolor"]);
    Ok(())
}

#[test]
fn a_theme_spreads_over_every_theme_folder() -> io::Result<()> {
    let s = Scratch::new("spread");
    s.theme("system", "t", "", &["48:Size=48"])?;
    s.icon("home/t/48/a.png")?;
    s.icon("system/t/48/a.png")?;
    s.icon("system/t/48/b.png")?;
    // The user's index is read first, and replaces the system one.
    let lookup = s.lookup("t");
    assert_eq!(s.find(&lookup, "a", 48, 1), found("home/t/48/a.png"));
    assert_eq!(s.find(&lookup, "b", 48, 1), found("system/t/48/b.png"));
    s.theme("home", "t", "", &["32:Size=32"])?;
    s.icon("home/t/32/c.png")?;
    let lookup = s.lookup("t");
    assert_eq!(s.find(&lookup, "c", 48, 1), found("home/t/32/c.png"));
    assert_eq!(s.find(&lookup, "a", 48, 1), None);
    Ok(())
}

#[test]
fn extensions_in_order_and_names_that_are_paths() -> io::Result<()> {
    let s = Scratch::new("names");
    s.theme("system", "t", "", &["48:Size=48"])?;
    s.icon("system/t/48/a.svg")?;
    s.icon("system/t/48/a.png")?;
    s.icon("system/t/48/org.gnome.Nautilus.svg")?;
    s.icon("system/t/48/b.svg")?;
    s.icon("system/t/48/c.ico")?;
    let lookup = s.lookup("t");
    assert_eq!(s.find(&lookup, "a", 48, 1), found("system/t/48/a.png"));
    // Dots inside a name stay; a known extension at the end is dropped.
    assert_eq!(
        s.find(&lookup, "org.gnome.Nautilus", 48, 1),
        found("system/t/48/org.gnome.Nautilus.svg")
    );
    assert_eq!(s.find(&lookup, "b.png", 48, 1), found("system/t/48/b.svg"));
    assert_eq!(s.find(&lookup, "c", 48, 1), None);
    assert_eq!(s.find(&lookup, "", 48, 1), None);
    assert_eq!(s.find(&lookup, "48/a", 48, 1), None);
    // An absolute path is used as it is, if the file is there.
    let absolute = s.0.join("system/t/48/b.svg");
    assert_eq!(
        lookup.find(&absolute.to_string_lossy(), 48, 1),
        Some(absolute)
    );
    let gone = s.0.join("gone.png");
    assert_eq!(lookup.find(&gone.to_string_lossy(), 48, 1), None);
    Ok(())
}

#[test]
fn folders_without_a_usable_size_are_skipped() -> io::Result<()> {
    let s = Scratch::new("no-size");
    s.theme(
        "system",
        "t",
        "",
        &[
            "none:Type=Fixed",
            "zero:Size=0",
            "bad:Size=big",
            "ok:Size=48",
        ],
    )?;
    for dir in ["none", "zero", "bad"] {
        s.icon(&format!("system/t/{dir}/a.png"))?;
    }
    s.icon("system/t/ok/b.png")?;
    let lookup = s.lookup("t");
    assert_eq!(s.find(&lookup, "a", 48, 1), None);
    assert_eq!(s.find(&lookup, "b", 48, 1), found("system/t/ok/b.png"));
    Ok(())
}

#[test]
fn index_reader() {
    let text = b"Size=1\n# comment\n[Icon Theme]\nName=T\tU\nName[tr]=X\nDirectories = a, b,,c ,a\n\xff\nnot a key\n[a]\n#Size=99\nSize=16\n";
    let groups = groups(text);
    let main = &groups["Icon Theme"];
    // A tab stays inside the value; translations and comments are not keys.
    assert_eq!(main.get("Name"), Some(&"T\tU"));
    assert_eq!(main.get("Name[tr]"), None);
    assert_eq!(groups["a"].get("#Size"), None);
    assert_eq!(groups.len(), 2);
    assert_eq!(list(main.get("Directories").copied()), ["a", "b", "c", "a"]);
    assert_eq!(groups["a"].get("Size"), Some(&"16"));
}

#[test]
fn distance_follows_the_specification() {
    let want = |size, scale| Want { size, scale };
    let meta = |kind, size, min, max, threshold, scale| DirMeta {
        size,
        scale,
        kind,
        min,
        max,
        threshold,
    };
    let fixed = meta(Kind::Fixed, 48, 48, 48, 2, 1);
    assert_eq!(fixed.distance(want(40, 1)), 8);
    assert_eq!(fixed.distance(want(56, 1)), 8);
    assert_eq!(fixed.distance(want(24, 2)), 0);
    let scalable = meta(Kind::Scalable, 64, 16, 256, 2, 1);
    assert_eq!(scalable.distance(want(8, 1)), 8);
    assert_eq!(scalable.distance(want(100, 1)), 0);
    assert_eq!(scalable.distance(want(300, 1)), 44);
    // Threshold folders measure from MinSize and MaxSize outside the band.
    let threshold = meta(Kind::Threshold, 32, 24, 40, 4, 1);
    assert_eq!(threshold.distance(want(30, 1)), 0);
    assert_eq!(threshold.distance(want(20, 1)), 4);
    assert_eq!(threshold.distance(want(50, 1)), 10);
    let scaled = meta(Kind::Fixed, 24, 24, 24, 2, 2);
    assert_eq!(scaled.distance(want(48, 1)), 0);
    assert!(!scaled.matches(want(48, 1)));
    assert!(!scaled.matches(want(24, 1)));
    assert!(!scaled.matches(want(24, 3)));
    assert!(scaled.matches(want(24, 2)));
    // The edges of ranges belong to them.
    let scalable = meta(Kind::Scalable, 64, 16, 256, 2, 1);
    assert!(scalable.matches(want(16, 1)));
    assert!(scalable.matches(want(256, 1)));
    assert!(!scalable.matches(want(257, 1)));
    let threshold = meta(Kind::Threshold, 32, 32, 32, 4, 1);
    assert!(threshold.matches(want(28, 1)));
    assert!(threshold.matches(want(36, 1)));
    assert!(!threshold.matches(want(37, 1)));
    assert_eq!(threshold.distance(want(28, 1)), 0);
    assert_eq!(threshold.distance(want(34, 1)), 0);
    assert_eq!(threshold.distance(want(36, 1)), 0);
    assert_eq!(threshold.distance(want(37, 1)), 5);
    assert_eq!(threshold.distance(want(26, 1)), 6);
}

#[test]
fn equal_folders_keep_the_listed_order_and_scale_0_is_1() -> io::Result<()> {
    let s = Scratch::new("order");
    s.theme(
        "system",
        "t",
        "",
        &[
            "first:Size=48 Scale=0",
            "second:Size=48",
            "x2:Size=48 Scale=2",
        ],
    )?;
    s.icon("system/t/first/a.png")?;
    s.icon("system/t/second/a.png")?;
    s.icon("system/t/x2/a.png")?;
    let lookup = s.lookup("t");
    assert_eq!(s.find(&lookup, "a", 48, 1), found("system/t/first/a.png"));
    Ok(())
}

#[test]
fn scaled_directories_count_too() -> io::Result<()> {
    let s = Scratch::new("scaled-dirs");
    s.write(
        "system/t/index.theme",
        "[Icon Theme]\nName=t\nDirectories=48\nScaledDirectories=48@2\n[48]\nSize=48\n[48@2]\nSize=48\nScale=2\n",
    )?;
    s.icon("system/t/48/a.png")?;
    s.icon("system/t/48@2/a.png")?;
    let lookup = s.lookup("t");
    assert_eq!(s.find(&lookup, "a", 48, 2), found("system/t/48@2/a.png"));
    Ok(())
}

#[test]
fn long_chains_stop() -> io::Result<()> {
    let s = Scratch::new("long");
    for index in 0..20 {
        s.theme(
            "system",
            &format!("t{index}"),
            &format!("t{}", index + 1),
            &["48:Size=48"],
        )?;
    }
    let lookup = s.lookup("t0");
    let themes: Vec<&str> = lookup.themes().collect();
    assert_eq!(themes.len(), MAX_THEMES);
    assert_eq!(themes.last(), Some(&"t15"));
    Ok(())
}

#[test]
fn theme_names_cannot_leave_the_theme_folders() -> io::Result<()> {
    let s = Scratch::new("escape");
    s.theme("system", "t", "../outside,.,..", &["48:Size=48"])?;
    // `system/../outside` would be this theme.
    s.write(
        "outside/index.theme",
        "[Icon Theme]\nName=x\nDirectories=48\n[48]\nSize=48\n",
    )?;
    s.icon("outside/48/a.png")?;
    s.icon("system/48/a.png")?;
    let lookup = s.lookup("t");
    assert_eq!(lookup.themes().collect::<Vec<_>>(), ["t"]);
    assert_eq!(s.find(&lookup, "a", 48, 1), None);
    assert_eq!(s.lookup("../outside").themes().count(), 0);
    Ok(())
}

#[test]
fn theme_folders_cannot_leave_the_theme() -> io::Result<()> {
    let s = Scratch::new("dir-escape");
    let outside = s.0.join("outside");
    s.write(
        "system/t/index.theme",
        &format!(
            "[Icon Theme]\nName=t\nDirectories=../../outside,{},ok\n[../../outside]\nSize=48\n[{}]\nSize=48\n[ok]\nSize=48\n",
            outside.display(),
            outside.display()
        ),
    )?;
    s.icon("outside/a.png")?;
    s.icon("system/t/ok/b.png")?;
    let lookup = s.lookup("t");
    assert_eq!(s.find(&lookup, "a", 48, 1), None);
    assert_eq!(s.find(&lookup, "b", 48, 1), found("system/t/ok/b.png"));
    Ok(())
}

#[test]
fn only_a_sane_index_file_is_read() -> io::Result<()> {
    let s = Scratch::new("index-file");
    // A folder named like the index.
    fs::create_dir_all(s.0.join("system/folder/index.theme"))?;
    // An index over the size limit.
    let mut big = String::from("[Icon Theme]\nName=big\nDirectories=48\n[48]\nSize=48\n#");
    big.push_str(&"x".repeat(1024 * 1024));
    s.write("system/big/index.theme", &big)?;
    assert_eq!(s.lookup("folder").themes().count(), 0);
    assert_eq!(s.lookup("big").themes().count(), 0);
    Ok(())
}

#[test]
fn loose_icons_in_theme_folders_and_names_that_are_not_files() -> io::Result<()> {
    let s = Scratch::new("loose");
    s.theme("system", "t", "", &["48:Size=48"])?;
    // The specification's last resort: icons right in a theme folder.
    s.icon("home/a.png")?;
    s.icon("system/b.svg")?;
    s.icon("pixmaps/b.png")?;
    // A folder with an icon's name is skipped for the next extension.
    fs::create_dir_all(s.0.join("system/t/48/c.png"))?;
    s.icon("system/t/48/c.svg")?;
    let lookup = s.lookup("t");
    assert_eq!(s.find(&lookup, "a", 48, 1), found("home/a.png"));
    assert_eq!(s.find(&lookup, "b", 48, 1), found("system/b.svg"));
    assert_eq!(s.find(&lookup, "c", 48, 1), found("system/t/48/c.svg"));
    // An extension in capitals is dropped too.
    assert_eq!(s.find(&lookup, "a.PNG", 48, 1), found("home/a.png"));
    assert_eq!(s.find(&lookup, "a.Svg", 48, 1), found("home/a.png"));
    Ok(())
}

#[test]
fn index_size_limit_and_theme_names_that_are_paths() -> io::Result<()> {
    let s = Scratch::new("limits");
    // 200 KB is well under the limit.
    let mut text = String::from("[Icon Theme]\nName=wide\nDirectories=48\n[48]\nSize=48\n#");
    text.push_str(&"x".repeat(200 * 1024));
    s.write("system/wide/index.theme", &text)?;
    assert_eq!(s.lookup("wide").themes().collect::<Vec<_>>(), ["wide"]);
    // `x/t` and `..` are paths, not theme names.
    s.theme("system/x", "t", "", &["48:Size=48"])?;
    s.write(
        "index.theme",
        "[Icon Theme]\nName=up\nDirectories=48\n[48]\nSize=48\n",
    )?;
    assert_eq!(s.lookup("x/t").themes().count(), 0);
    assert_eq!(s.lookup("..").themes().count(), 0);
    Ok(())
}

#[test]
fn theme_names_with_trailing_parts_are_not_names() -> io::Result<()> {
    let s = Scratch::new("trailing");
    s.theme("system", "t", "", &["48:Size=48"])?;
    for name in ["t/", "t/.", "./t", "hicolor/"] {
        assert_eq!(s.lookup(name).themes().count(), 0, "{name}");
    }
    assert_eq!(s.lookup("t").themes().collect::<Vec<_>>(), ["t"]);
    Ok(())
}

#[test]
fn an_xpm_never_hides_a_picture_that_can_be_drawn() -> io::Result<()> {
    let s = Scratch::new("xpm");
    s.theme("system", "child", "parent", &["48:Size=48", "16:Size=16"])?;
    s.theme("system", "parent", "", &["48:Size=48"])?;
    for name in ["only", "size", "parent", "loose"] {
        s.icon(&format!("system/child/48/{name}.xpm"))?;
    }
    s.icon("pixmaps/only.xpm")?;
    s.icon("system/child/16/size.svg")?;
    s.icon("system/parent/48/parent.png")?;
    s.icon("pixmaps/loose.png")?;
    let lookup = s.lookup("child");
    for (name, file) in [
        ("only", None),
        ("size", found("system/child/16/size.svg")),
        ("parent", found("system/parent/48/parent.png")),
        ("loose", found("pixmaps/loose.png")),
    ] {
        // The ending is still dropped from a name.
        for icon in [
            name.to_owned(),
            format!("{name}.xpm"),
            format!("{name}.XPM"),
        ] {
            assert_eq!(s.find(&lookup, &icon, 48, 1), file, "{icon}");
        }
    }
    // A path says which file is meant.
    let path = s.0.join("pixmaps/only.xpm");
    assert_eq!(lookup.find(&path.to_string_lossy(), 48, 1), Some(path));
    let missing = s.0.join("pixmaps/missing.xpm");
    assert_eq!(lookup.find(&missing.to_string_lossy(), 48, 1), None);
    Ok(())
}

/// A theme that names full folders again and again must not fill memory.
#[test]
fn a_lookup_reads_only_so_many_names() -> io::Result<()> {
    let scratch = Scratch::new("room");
    scratch.theme("system", "hicolor", "", &["a:Size=48", "b:Size=32"])?;
    for file in ["a/one.png", "a/two.png", "b/three.png", "b/four.png"] {
        scratch.icon(&format!("system/hicolor/{file}"))?;
    }
    let mut lookup = scratch.lookup("hicolor");
    assert!(scratch.find(&lookup, "three", 48, 1).is_some());
    // The first folder takes all the room, so the second counts as empty.
    lookup = scratch.lookup("hicolor");
    lookup.room = AtomicUsize::new(2 * ("one.png".len() + NAME));
    assert_eq!(scratch.find(&lookup, "three", 48, 1), None);
    assert_eq!(
        scratch.find(&lookup, "one", 48, 1),
        found("system/hicolor/a/one.png")
    );
    let folders = lookup.themes.iter().flat_map(|theme| &theme.dirs);
    let names = folders
        .flat_map(|dir| &dir.folders)
        .filter_map(|folder| folder.names.get());
    assert_eq!(names.map(HashSet::len).sum::<usize>(), 2);
    Ok(())
}

#[test]
fn a_theme_has_only_so_many_folders() -> io::Result<()> {
    let scratch = Scratch::new("many");
    let folders: Vec<String> = (0..=MAX_DIRS).map(|n| format!("{n}:Size=48")).collect();
    let folders: Vec<&str> = folders.iter().map(String::as_str).collect();
    scratch.theme("system", "hicolor", "", &folders)?;
    let lookup = scratch.lookup("hicolor");
    assert_eq!(lookup.themes[0].dirs.len(), MAX_DIRS);
    Ok(())
}

#[test]
fn a_theme_has_only_so_many_parents() -> io::Result<()> {
    let scratch = Scratch::new("parents");
    let parents: Vec<String> = (0..=MAX_THEMES).map(|n| format!("p{n}")).collect();
    let last = &parents[MAX_THEMES];
    // The same one again takes no place.
    let first = format!("p0,p0,{}", parents.join(","));
    scratch.theme("system", "child", &first, &[])?;
    scratch.theme("system", &parents[MAX_THEMES - 1], "", &[])?;
    scratch.theme("system", last, "", &[])?;
    let lookup = scratch.lookup("child");
    assert_eq!(lookup.themes[0].inherits.len(), MAX_THEMES);
    let names: Vec<&str> = lookup.themes().collect();
    assert_eq!(names, ["child", &parents[MAX_THEMES - 1]]);
    Ok(())
}
