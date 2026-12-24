use super::*;

fn dirs(vars: &[(&str, &str)], home: Option<&str>) -> BaseDirs {
    BaseDirs::new(
        |name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.into())
        },
        home.map(PathBuf::from),
    )
}

/// Joins with the separator of the system the test runs on.
fn joined(paths: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    Ok(env::join_paths(paths)?.to_string_lossy().into_owned())
}

#[test]
fn defaults_are_inside_the_home_folder() {
    assert_eq!(
        dirs(&[], Some("/home/demo")),
        BaseDirs {
            config_home: "/home/demo/.config".into(),
            config_dirs: vec!["/etc/xdg".into()],
            cache_home: "/home/demo/.cache".into(),
            state_home: "/home/demo/.local/state".into(),
            data_home: "/home/demo/.local/share".into(),
            runtime_dir: None,
            data_dirs: vec!["/usr/local/share".into(), "/usr/share".into()],
        }
    );
}

#[test]
fn every_variable_sets_its_own_folder() -> Result<(), Box<dyn std::error::Error>> {
    let vars = [
        ("XDG_CONFIG_HOME", "/x/config"),
        ("XDG_CONFIG_DIRS", &joined(&["/d", "/c"])?),
        ("XDG_CACHE_HOME", "/x/cache"),
        ("XDG_STATE_HOME", "/x/state"),
        ("XDG_DATA_HOME", "/x/data"),
        ("XDG_RUNTIME_DIR", "/x/run"),
        ("XDG_DATA_DIRS", &joined(&["/b", "/a"])?),
    ];
    assert_eq!(
        dirs(&vars, Some("/home/demo")),
        BaseDirs {
            config_home: "/x/config".into(),
            config_dirs: vec!["/d".into(), "/c".into()],
            cache_home: "/x/cache".into(),
            state_home: "/x/state".into(),
            data_home: "/x/data".into(),
            runtime_dir: Some("/x/run".into()),
            data_dirs: vec!["/b".into(), "/a".into()],
        }
    );
    Ok(())
}

#[test]
fn empty_and_relative_values_are_ignored() {
    let defaults = dirs(&[], Some("/home/demo"));
    for value in ["", "folder", "./folder", "~"] {
        let vars = [
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "XDG_STATE_HOME",
            "XDG_DATA_HOME",
            "XDG_RUNTIME_DIR",
            "XDG_DATA_DIRS",
        ]
        .map(|name| (name, value));
        assert_eq!(dirs(&vars, Some("/home/demo")), defaults, "{value:?}");
    }
}

#[test]
fn only_the_bad_data_folders_are_dropped() -> Result<(), Box<dyn std::error::Error>> {
    let value = joined(&["", "/a", "relative", "/b"])?;
    let found = dirs(&[("XDG_DATA_DIRS", &value)], None).data_dirs;
    assert_eq!(found, [Path::new("/a"), Path::new("/b")]);
    Ok(())
}

#[test]
fn without_a_usable_home_paths_start_at_the_root() {
    for home in [None, Some(""), Some("demo")] {
        assert_eq!(
            dirs(&[], home).config_home,
            Path::new("/.config"),
            "{home:?}"
        );
    }
}

#[test]
fn the_users_data_folder_comes_first() {
    let paths: Vec<_> = dirs(&[], Some("/home/demo"))
        .data_paths("applications")
        .collect();
    assert_eq!(
        paths,
        [
            Path::new("/home/demo/.local/share/applications"),
            Path::new("/usr/local/share/applications"),
            Path::new("/usr/share/applications"),
        ]
    );
}

#[test]
fn from_env_reads_the_real_environment() {
    // Compared with the process's own variables: changing them here would
    // race with the other tests.
    let expected = BaseDirs::new(|name| env::var_os(name), env::home_dir());
    assert_eq!(BaseDirs::from_env(), expected);
    assert!(!BaseDirs::from_env().config_home.as_os_str().is_empty());
}
