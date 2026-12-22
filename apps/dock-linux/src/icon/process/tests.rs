use std::os::unix::process::ExitStatusExt;

use super::*;

#[test]
fn only_all_of_the_pixels_are_taken() {
    let well = ExitStatus::from_raw(0);
    assert!(matches!(whole((vec![1; 4], well), 4), Ok(bytes) if bytes == [1; 4]));
    for length in [0, 3, 5] {
        let result = whole((vec![1; length], well), 4);
        assert!(matches!(
            result,
            Err(Failure::Helper(helper::Failure::Output))
        ));
    }
}

#[test]
fn the_reason_is_told() {
    let exit = |code: i32| whole((vec![1; 4], ExitStatus::from_raw(code << 8)), 4);
    for (code, reason) in (i32::from(FIRST_REASON)..).zip(REASONS) {
        assert!(matches!(exit(code), Err(Failure::Refused(told)) if told == reason));
    }
    for code in [1, 9, 14] {
        assert!(matches!(
            exit(code),
            Err(Failure::Helper(helper::Failure::Ended(_)))
        ));
    }
    let killed = whole((vec![1; 4], ExitStatus::from_raw(9)), 4);
    assert!(matches!(
        killed,
        Err(Failure::Helper(helper::Failure::Ended(_)))
    ));
}

/// Before there is room made for the pixels, or a process.
#[test]
fn sides_no_icon_has_are_not_asked_for() {
    for sides in [(0, 48), (48, LARGEST + 1), (usize::MAX, usize::MAX)] {
        let result = request(Path::new("/"), sides, &AtomicBool::new(false));
        assert!(
            matches!(result, Err(Failure::Helper(helper::Failure::Process(_)))),
            "{sides:?}"
        );
    }
}

#[test]
fn only_sides_of_icons_are_accepted() {
    for (text, expected) in [
        ("1", Some(1)),
        ("1024", Some(1024)),
        ("0", None),
        ("1025", None),
        ("-1", None),
        ("", None),
        ("48x", None),
    ] {
        assert_eq!(side(OsStr::new(text)), expected, "{text}");
    }
}
