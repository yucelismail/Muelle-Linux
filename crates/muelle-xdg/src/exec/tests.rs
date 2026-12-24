use super::*;

fn fields() -> Fields<'static> {
    Fields {
        name: "My Viewer",
        icon: Some("viewer"),
        path: "/a/my viewer.desktop".into(),
    }
}

/// Each command line as one list, the program first.
fn run(exec: &str, targets: &[Target]) -> Result<Vec<Vec<String>>, ExecError> {
    let text = |value: OsString| value.to_string_lossy().into_owned();
    Ok(command_lines(exec, &fields(), targets)?
        .into_iter()
        .map(|line| {
            let args = line.args.into_iter().map(text);
            std::iter::once(text(line.program)).chain(args).collect()
        })
        .collect())
}

fn one(exec: &str) -> Result<Vec<String>, ExecError> {
    run(exec, &[]).map(|lines| lines.concat())
}

fn files() -> [Target; 2] {
    ["/x/a b", "/x/%f"].map(|path| Target::File(path.into()))
}

fn url() -> Target {
    Target::Url("https://example.org/a%20b".into())
}

#[test]
fn arguments_are_separated_by_spaces() -> Result<(), ExecError> {
    assert_eq!(one("viewer")?, ["viewer"]);
    assert_eq!(one("  viewer \t --new\n x ")?, ["viewer", "--new", "x"]);
    Ok(())
}

#[test]
fn double_quotes_and_their_four_escapes() -> Result<(), ExecError> {
    assert_eq!(
        one(r#""/opt/my app/run" "a b""#)?,
        ["/opt/my app/run", "a b"]
    );
    assert_eq!(one(r#"a "\"\`\$\\""#)?, ["a", r#""`$\"#]);
    assert_eq!(one(r#"a "C:\new 'x'""#)?, ["a", r"C:\new 'x'"]);
    assert_eq!(one(r#"a "" b"#)?, ["a", "", "b"]);
    Ok(())
}

#[test]
fn shell_quoting_found_in_real_entries() -> Result<(), ExecError> {
    assert_eq!(
        one(r#"env WINEPREFIX="/home/demo/my wine" wine C:\\Start\ Menu\\App.lnk"#)?,
        [
            "env",
            "WINEPREFIX=/home/demo/my wine",
            "wine",
            r"C:\Start Menu\App.lnk"
        ]
    );
    assert_eq!(
        one(r#"sh -c '"$(dirname "$1")"/run \x' dummy %k"#)?,
        [
            "sh",
            "-c",
            r#""$(dirname "$1")"/run \x"#,
            "dummy",
            "/a/my viewer.desktop"
        ]
    );
    assert_eq!(one(r"a b\")?, ["a", r"b\"]);
    Ok(())
}

#[test]
fn nothing_is_expanded_like_a_shell_would() -> Result<(), ExecError> {
    assert_eq!(
        one("a ~ $HOME * ; | & #x")?,
        ["a", "~", "$HOME", "*", ";", "|", "&", "#x"]
    );
    Ok(())
}

#[test]
fn name_icon_and_path_stay_single_arguments() -> Result<(), ExecError> {
    assert_eq!(
        one("a %c --at=%k %i")?,
        [
            "a",
            "My Viewer",
            "--at=/a/my viewer.desktop",
            "--icon",
            "viewer"
        ]
    );
    let bare = Fields {
        icon: None,
        ..fields()
    };
    let line = command_lines("a %i b", &bare, &[])?;
    assert_eq!(line[0].args, ["b"]);
    Ok(())
}

#[test]
fn percent_signs_that_are_not_codes_stay() -> Result<(), ExecError> {
    assert_eq!(one("a 100%% %%f")?, ["a", "100%", "%f"]);
    assert_eq!(one("a x%20y 5% 6%")?, ["a", "x%20y", "5%", "6%"]);
    Ok(())
}

#[test]
fn codes_without_a_value_leave_no_argument() -> Result<(), ExecError> {
    for code in ["f", "F", "u", "U", "d", "D", "n", "N", "v", "m"] {
        assert_eq!(one(&format!("a %{code} b"))?, ["a", "b"], "{code}");
        assert_eq!(one(&format!("a x=%{code}"))?, ["a", "x="], "{code}");
        assert_eq!(one(&format!("a %{code}%{code} b"))?, ["a", "b"], "{code}");
    }
    assert_eq!(one("a x%i")?, ["a", "x"]);
    Ok(())
}

#[test]
fn list_codes_take_every_file_at_once() -> Result<(), ExecError> {
    for code in ["%F", "%U", "\"%F\""] {
        assert_eq!(
            run(&format!("a {code} b"), &files())?,
            [["a", "/x/a b", "/x/%f", "b"]],
            "{code}"
        );
    }
    Ok(())
}

#[test]
fn single_codes_run_once_per_file() -> Result<(), ExecError> {
    for code in ["%f", "%u", "\"%f\""] {
        assert_eq!(
            run(&format!("a {code} b"), &files())?,
            [["a", "/x/a b", "b"], ["a", "/x/%f", "b"]],
            "{code}"
        );
    }
    // A list inside an argument may not split it.
    for code in ["%f", "%F", "%f%f"] {
        assert_eq!(
            run(&format!("a --open={code}"), &files())?,
            [["a", "--open=/x/a b"], ["a", "--open=/x/%f"]],
            "{code}"
        );
    }
    Ok(())
}

#[test]
fn only_the_first_file_code_is_filled() -> Result<(), ExecError> {
    assert_eq!(
        run("a %F %u x=%f", &files())?,
        [["a", "/x/a b", "/x/%f", "x="]]
    );
    Ok(())
}

#[test]
fn urls_need_a_url_code() -> Result<(), ExecError> {
    let address = "https://example.org/a%20b";
    for code in ["%u", "%U"] {
        assert_eq!(run(&format!("a {code}"), &[url()])?, [["a", address]]);
    }
    for code in ["%f", "%F"] {
        assert_eq!(
            run(&format!("a {code}"), &[url()]),
            Err(ExecError::OnlyLocalFiles)
        );
    }
    Ok(())
}

#[test]
fn file_names_never_become_part_of_a_script() -> Result<(), ExecError> {
    for exec in [
        r#"sh -c "view %f""#,
        "sh -c 'view %U'",
        r#"sh -c "view%f""#,
        r"sh -c view\ %f",
        "sh -c view;%f",
        "a",
        "a %c",
    ] {
        assert_eq!(run(exec, &files()), Err(ExecError::TakesNoFiles), "{exec}");
    }
    assert_eq!(one(r#"sh -c "view %f""#)?, ["sh", "-c", "view "]);
    assert_eq!(
        run(r#"sh -c "view %f \"$1\"" x %f"#, &files()[..1])?,
        [["sh", "-c", r#"view  "$1""#, "x", "/x/a b"]]
    );
    Ok(())
}

#[test]
fn invalid_command_lines_are_refused() {
    assert_eq!(run("%f", &files()), Err(ExecError::InvalidProgram));
    for (exec, error) in [
        ("", ExecError::Empty),
        ("  ", ExecError::Empty),
        ("%f", ExecError::InvalidProgram),
        ("%i a", ExecError::InvalidProgram),
        ("a%c b", ExecError::InvalidProgram),
        ("\"\" a", ExecError::Empty),
        ("a \"b", ExecError::UnclosedQuote),
        ("a 'b\"", ExecError::UnclosedQuote),
        ("a %x", ExecError::UnknownFieldCode('x')),
        ("A=b run", ExecError::InvalidProgram),
    ] {
        assert_eq!(one(exec), Err(error), "{exec:?}");
    }
}

/// An entry of 1 MB could otherwise ask for 100 GB.
#[test]
fn fields_that_expand_to_too_much_are_an_error() -> Result<(), ExecError> {
    let name = "n".repeat(1024);
    let fields = Fields {
        name: &name,
        icon: Some(&name),
        path: name.clone().into(),
    };
    let most = MAX_FIELD_BYTES / name.len();
    for code in ["%c ", "%c", "%k ", "%i "] {
        let line = |times| {
            command_lines(
                &format!("x a{}", format!(" {code}").repeat(times)),
                &fields,
                &[],
            )
        };
        assert!(line(most).is_ok(), "{code}");
        assert_eq!(line(most + 1), Err(ExecError::TooLong), "{code}");
    }
    // In one argument, and with files, which do not count.
    let exec = format!("x {}", "%c".repeat(most + 1));
    assert_eq!(command_lines(&exec, &fields, &[]), Err(ExecError::TooLong));
    let file = Target::File("f".repeat(MAX_FIELD_BYTES + 1).into());
    assert_eq!(command_lines("x %c %f", &fields, &[file])?.len(), 1);
    Ok(())
}
