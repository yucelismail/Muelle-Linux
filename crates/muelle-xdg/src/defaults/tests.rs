use std::{env, fs, io};

use super::*;

struct Scratch(PathBuf);

impl Scratch {
    /// With these files and texts.
    fn new(name: &str, files: &[(&str, &str)]) -> io::Result<Self> {
        let folder = env::temp_dir().join(format!("muelle-defaults-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        let scratch = Self(folder);
        for (file, text) in files {
            let path = scratch.0.join(file);
            fs::create_dir_all(path.parent().unwrap_or(&scratch.0))?;
            fs::write(path, text)?;
        }
        Ok(scratch)
    }

    fn dirs(&self) -> BaseDirs {
        BaseDirs {
            config_home: self.0.join("config"),
            config_dirs: vec![self.0.join("etc")],
            data_home: self.0.join("data"),
            data_dirs: vec![self.0.join("usr")],
            ..BaseDirs::new(|_| None, None)
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn list(id: &str) -> String {
    format!("[Default Applications]\nx/y={id}.desktop\n")
}

#[test]
fn the_users_choice_comes_first_and_the_desktops_before_the_one_for_all() -> io::Result<()> {
    let names = [
        "config/one-mimeapps.list",
        "config/two-mimeapps.list",
        "config/mimeapps.list",
        "etc/mimeapps.list",
        "data/applications/mimeapps.list",
        "usr/applications/two-mimeapps.list",
        "usr/applications/mimeapps.list",
    ];
    let texts: Vec<_> = (0..names.len()).map(|id| list(&id.to_string())).collect();
    let mut files: Vec<_> = names
        .into_iter()
        .zip(texts.iter().map(String::as_str))
        .collect();
    let other = list("other");
    files.push(("usr/applications/three-mimeapps.list", &other));
    let scratch = Scratch::new("order", &files)?;
    let ids: Vec<_> = (0..names.len()).map(|id| format!("{id}.desktop")).collect();
    // `three` would be found with a path in the name of the desktop.
    let desktop = "One:TWO::../applications/three";
    assert_eq!(for_type(&scratch.dirs(), desktop, "x/y"), ids);
    assert_eq!(
        for_type(&scratch.dirs(), "", "x/y"),
        ["2.desktop", "3.desktop", "4.desktop", "6.desktop"]
    );
    Ok(())
}

#[test]
fn only_the_group_of_defaults_counts() -> io::Result<()> {
    let text = "x/y=0.desktop\n[Added Associations]\nx/y=1.desktop\n[Default Applications]\n\
        #x/y=2.desktop\nx/z=3.desktop\n x/y = 4.desktop; 5.desktop;;4.desktop;no\n\
        [Removed Associations]\nx/y=6.desktop\n";
    let scratch = Scratch::new("groups", &[("config/mimeapps.list", text)])?;
    let ids = for_type(&scratch.dirs(), "", "x/y");
    assert_eq!(ids, ["4.desktop", "5.desktop"]);
    Ok(())
}

#[test]
fn terminals_may_have_an_action() -> io::Result<()> {
    let scratch = Scratch::new(
        "terminals",
        &[
            (
                "config/xdg-terminals.list",
                "# mine\n/option:x.desktop\n-out.desktop\n+kept.desktop\n b.desktop \n",
            ),
            (
                "usr/xdg-terminal-exec/one-xdg-terminals.list",
                "a.desktop:new-window\nb.desktop\nout.desktop\n- kept.desktop\n-b.desktop\n",
            ),
        ],
    )?;
    let terminals = terminals(&scratch.dirs(), "One");
    assert_eq!(terminals.preferred, ["b.desktop", "a.desktop"]);
    assert_eq!(terminals.excluded, ["out.desktop"]);
    Ok(())
}
