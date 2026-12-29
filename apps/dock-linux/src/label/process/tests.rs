use super::*;

const LARGEST: (usize, usize) = (100, 40);

fn text(width: usize, height: usize, colored: bool) -> Text {
    let patch = || Patch {
        x: 1,
        y: 0,
        width: 2,
        height: 1,
        pixels: vec![[1, 2, 3, 3], [0; 4]],
    };
    Text {
        width,
        height,
        mask: (0..width * height).map(|index| index as u8).collect(),
        color: colored.then(patch),
    }
}

fn written(texts: Vec<Option<Text>>, mut left: usize) -> Vec<u8> {
    let mut output = Vec::new();
    for text in texts {
        if !append(&mut output, text, &mut left) {
            break;
        }
    }
    output
}

#[test]
fn names_arrive_as_they_were() -> io::Result<()> {
    let names: [Arc<str>; 4] = [
        "a b".into(),
        "".into(),
        "-\u{1F600}\n".into(),
        "a\0b".into(),
    ];
    let mut bytes = Vec::new();
    put_together(&names)?.read_to_end(&mut bytes)?;
    let read: Vec<_> = taken_apart(&bytes).collect();
    assert_eq!(
        read,
        [Some("a b"), Some(""), Some("-\u{1F600}\n"), Some("a b")]
    );
    let broken: Vec<_> = taken_apart(b"\xFF\0a\0cut").collect();
    assert_eq!(broken, [None, Some("a"), None]);
    Ok(())
}

#[test]
fn what_is_written_is_read() {
    let texts = vec![Some(text(5, 3, false)), None, Some(text(100, 40, true))];
    let bytes = written(texts.clone(), BYTES);
    assert_eq!(parse(&bytes, 3, LARGEST), Some(texts));
    assert_eq!(parse(&[], 0, LARGEST), Some(vec![]));
}

#[test]
fn names_past_the_limit_are_left_for_the_next_call() {
    let texts = vec![
        Some(text(5, 3, false)),
        Some(text(9, 9, false)),
        Some(text(5, 3, true)),
    ];
    let read =
        |texts: &[Option<Text>], left| parse(&written(texts.to_vec(), left), texts.len(), LARGEST);
    // The third would fit, but it comes with the second.
    assert_eq!(read(&texts, 15 + 15 + 8), Some(texts[..1].to_vec()));
    assert_eq!(read(&texts[1..], 81 + 15 + 8), Some(texts[1..].to_vec()));
    // One that never fits has no picture, and holds up nobody.
    assert_eq!(
        read(&texts[1..], 15 + 8),
        Some(vec![None, texts[2].clone()])
    );
}

#[test]
fn anything_else_is_refused() {
    let good = written(vec![Some(text(5, 3, true))], BYTES);
    for length in 0..good.len() {
        assert_eq!(parse(&good[..length], 1, LARGEST), None, "{length}");
    }
    let longer = [&good[..], &[0]].concat();
    assert_eq!(parse(&longer, 1, LARGEST), None);
    assert_eq!(parse(&good, 0, LARGEST), None);
    // Fewer than were asked for, but not none.
    assert!(parse(&good, 2, LARGEST).is_some_and(|texts| texts.len() == 1));
    assert_eq!(parse(&[], 2, LARGEST), None);
    assert_eq!(parse(&good, 1, (4, 40)), None);
    assert_eq!(parse(&good, 1, (100, 2)), None);
    let with = |at: usize, value: u8| {
        let mut bad = good.clone();
        bad[at] = value;
        parse(&bad, 1, LARGEST)
    };
    // The colors past the right end, and one above its alpha.
    assert_eq!(with(4, 4), None);
    assert_eq!(with(HEADER + 15, 200), None);
    // The largest numbers there are.
    assert_eq!(parse(&[255; 4096], 1, (usize::MAX, usize::MAX)), None);
}

fn ended(raw: i32) -> Failure {
    helper::Failure::Ended(ExitStatus::from_raw(raw)).into()
}

#[test]
fn how_it_ended_is_told() {
    let judged = |raw: i32| judge(&[], ExitStatus::from_raw(raw), 0, LARGEST);
    assert!(matches!(judged(0), Ok(texts) if texts.is_empty()));
    assert!(matches!(judged(10 << 8), Err(Failure::NoFontconfig)));
    assert!(matches!(judged(11 << 8), Err(Failure::NoFont)));
    for raw in [1 << 8, 2 << 8, 9] {
        let failure = judged(raw).err();
        assert!(failure.is_some_and(|failure| !failure.is_crash()));
    }
    assert!(ended(libc::SIGABRT).is_crash() && ended(libc::SIGSEGV).is_crash());
    assert!(ended(PANIC << 8).is_crash());
    // It took too long, or someone ended it.
    assert!(!ended(libc::SIGXCPU).is_crash() && !ended(libc::SIGKILL).is_crash());
}

/// How often it is drawn, and what comes of it.
fn drawn(names: &[&str], bad: &str, failure: fn() -> Failure) -> (usize, Option<String>) {
    let names: Vec<Arc<str>> = names.iter().map(|&name| name.into()).collect();
    let mut calls = 0;
    let texts = each_if_crashed(&names, |names| {
        calls += 1;
        if names.iter().any(|name| name.contains(bad)) {
            return Err(failure());
        }
        Ok(names.iter().map(|_| Some(text(5, 3, false))).collect())
    });
    let shown = |text: &Option<Text>| if text.is_some() { 'x' } else { '-' };
    (
        calls,
        texts.ok().map(|texts| texts.iter().map(shown).collect()),
    )
}

#[test]
fn a_name_that_crashes_it_costs_only_its_own_label() {
    let crash = || ended(libc::SIGABRT);
    assert_eq!(drawn(&["a", "b", "c"], "!", crash), (1, Some("xxx".into())));
    assert_eq!(drawn(&["a", "!", "c"], "!", crash), (4, Some("x-x".into())));
    // Not one process for each of many.
    let (calls, texts) = drawn(&[&["!"][..], &["a"; 20]].concat(), "!", crash);
    assert_eq!((calls, texts), (9, Some(format!("-{}", "x".repeat(7)))));
    assert_eq!(drawn(&["!", "!"], "!", crash), (3, None));
    assert_eq!(drawn(&["!"], "!", crash), (1, None));
}

#[test]
fn nothing_is_said_of_names_that_were_not_tried() {
    let names: Vec<Arc<str>> = ["!", "a", "b"].map(Into::into).into();
    let mut calls = 0;
    let texts = each_if_crashed(&names, |_| {
        calls += 1;
        // All, then the first alone; then the time is over.
        Err(if calls < 3 {
            ended(libc::SIGABRT)
        } else {
            helper::Failure::Late.into()
        })
    });
    assert!(matches!(texts, Err(Failure::Names(1, _))));
}

#[test]
fn what_no_name_is_the_reason_of_is_not_tried_again() {
    assert_eq!(drawn(&["!", "a"], "!", || Failure::NoFont), (1, None));
    assert_eq!(
        drawn(&["!", "a"], "!", || helper::Failure::Late.into()),
        (1, None)
    );
}

#[test]
fn there_is_a_limit_to_the_names() {
    let (calls, texts) = drawn(&["a"; NAMES + 2], "!", || Failure::NoFont);
    assert_eq!((calls, texts), (1, Some("x".repeat(NAMES))));
}

#[test]
fn only_what_fonts_and_language_need_is_handed_on() {
    for name in ["HOME", "LC_ALL", "LANG", "FONTCONFIG_FILE", "XDG_DATA_HOME"] {
        assert!(is_handed_on(OsStr::new(name)));
    }
    for name in [
        "PATH",
        "LD_PRELOAD",
        "DBUS_SESSION_BUS_ADDRESS",
        "WAYLAND_DISPLAY",
        "SECRET",
    ] {
        assert!(!is_handed_on(OsStr::new(name)));
    }
}

#[test]
fn only_scales_of_screens_are_accepted() {
    for (text, expected) in [
        ("120", Some(1.0)),
        ("150", Some(1.25)),
        ("29", None),
        ("961", None),
        ("", None),
        ("1x", None),
    ] {
        assert_eq!(scale(OsStr::new(text)), expected, "{text}");
    }
}
