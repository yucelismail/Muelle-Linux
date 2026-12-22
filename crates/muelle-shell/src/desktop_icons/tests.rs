use super::*;

const CELL: POINT = POINT { x: 100, y: 100 };

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
    RECT {
        left,
        top,
        right,
        bottom,
    }
}

/// Two side-by-side displays after Muelle quits: the taskbar is back, so
/// each work area ends 48 px above the bottom.
fn displays() -> Vec<Display> {
    vec![
        Display {
            screen: rect(0, 0, 1920, 1080),
            work: rect(0, 0, 1920, 1032),
        },
        Display {
            screen: rect(1920, 0, 3840, 1080),
            work: rect(1920, 0, 3840, 1032),
        },
    ]
}

fn icon(id: u8, x: i32, y: i32) -> Icon {
    Icon {
        id: vec![id],
        at: POINT { x, y },
    }
}

#[test]
fn an_icon_moved_to_another_display_goes_back_to_the_nearest_free_cell_of_its_own() {
    // The bottom row of the right display no longer fits, and Explorer put
    // that icon on the left display.
    let before = [icon(1, 1930, 10), icon(2, 1930, 950)];
    let now = [icon(1, 1930, 10), icon(2, 10, 10)];
    assert_eq!(
        plan(&before, &now, &displays(), CELL),
        vec![(1, POINT { x: 1930, y: 910 })]
    );
}

#[test]
fn an_icon_explorer_kept_on_its_display_is_left_alone() {
    let before = [icon(1, 1930, 950)];
    let now = [icon(1, 1930, 850)];
    assert!(plan(&before, &now, &displays(), CELL).is_empty());
}

#[test]
fn icons_moved_together_get_different_cells() {
    let before = [icon(1, 1930, 10), icon(2, 1930, 950), icon(3, 2030, 950)];
    let now = [icon(1, 1930, 10), icon(2, 10, 10), icon(3, 10, 110)];
    let moves = plan(&before, &now, &displays(), CELL);
    assert_eq!(
        moves,
        vec![
            (1, POINT { x: 1930, y: 910 }),
            (2, POINT { x: 2030, y: 910 })
        ]
    );
}

#[test]
fn a_moved_icon_never_lands_on_another_icon() {
    let before = [icon(1, 1930, 910), icon(2, 1930, 950)];
    let now = [icon(1, 1930, 910), icon(2, 10, 10)];
    assert_eq!(
        plan(&before, &now, &displays(), CELL),
        vec![(1, POINT { x: 2030, y: 910 })]
    );
}

#[test]
fn an_icon_whose_display_is_full_stays_where_explorer_put_it() {
    // The left display has room for two icons; both cells are taken.
    let displays = [
        Display {
            screen: rect(0, 0, 200, 200),
            work: rect(0, 0, 200, 100),
        },
        Display {
            screen: rect(200, 0, 400, 200),
            work: rect(200, 0, 400, 200),
        },
    ];
    let before = [icon(1, 0, 0), icon(2, 100, 0), icon(3, 0, 100)];
    let now = [icon(1, 0, 0), icon(2, 100, 0), icon(3, 200, 0)];
    assert!(plan(&before, &now, &displays, CELL).is_empty());
}

#[test]
fn icons_unknown_before_or_off_every_display_are_left_alone() {
    let before = [icon(1, -500, -500)];
    let now = [icon(1, 10, 10), icon(2, 1930, 10)];
    assert!(plan(&before, &now, &displays(), CELL).is_empty());
}

#[test]
fn cells_follow_the_grid_and_fit_inside_the_work_area() {
    let spots: Vec<POINT> = cells(POINT { x: 15, y: 40 }, rect(0, 28, 220, 260), CELL).collect();
    assert_eq!(
        spots,
        vec![
            POINT { x: 15, y: 40 },
            POINT { x: 15, y: 140 },
            POINT { x: 115, y: 40 },
            POINT { x: 115, y: 140 },
        ]
    );
}

/// Reads Explorer's desktop view without moving anything: run by hand with
/// `cargo test -p muelle-shell desktop_icons::tests::reads_the_desktop -- --ignored --nocapture`.
#[test]
#[ignore = "reads the live desktop"]
fn reads_the_desktop() {
    let _com = Mta::enter();
    let start = Instant::now();
    let Some(desktop) = Desktop::open() else {
        panic!("Explorer's desktop view did not open");
    };
    let icons = desktop.icons();
    let mut spacing = POINT::default();
    // SAFETY: Valid output for the synchronous call.
    assert!(unsafe { desktop.view.GetSpacing(&mut spacing) }.is_ok());
    // SAFETY: Synchronous query.
    let flags = unsafe { desktop.view.GetCurrentFolderFlags() }.unwrap_or(0);
    println!(
        "{} icons, spacing {}x{}, auto-arrange {}, {} ms",
        icons.len(),
        spacing.x,
        spacing.y,
        flags & FWF_AUTOARRANGE.0 as u32 != 0,
        start.elapsed().as_millis()
    );
    for icon in &icons {
        println!("  {} bytes at {},{}", icon.id.len(), icon.at.x, icon.at.y);
    }
    let timed = Instant::now();
    let limited = read_with_limit().unwrap_or_default();
    println!(
        "bounded read: {} icons, {} ms",
        limited.len(),
        timed.elapsed().as_millis()
    );
    assert_eq!(limited, icons);
}
