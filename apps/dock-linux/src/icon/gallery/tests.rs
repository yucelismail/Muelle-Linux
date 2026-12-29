use std::{io::Write, sync::Mutex};

use calloop::ping::make_ping;

use super::*;
use crate::{
    icon::{Refused, tests::Folder},
    picture::{Pixel, Place, Target},
    plate::Order,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SMALL: Sides = (4, 8);
const LARGE: Sides = (8, 16);

/// The files that were drawn, in order.
static DRAWN: Mutex<Vec<(PathBuf, Sides)>> = Mutex::new(Vec::new());

/// The first byte of the file says what happens.
fn request(path: &Path, sides: Sides, stop: &AtomicBool) -> Result<Pair, Failure> {
    if let Ok(mut drawn) = DRAWN.lock() {
        drawn.push((path.to_owned(), sides));
    }
    let gray = match fs::read(path).map_err(helper::Failure::from)?.first() {
        None => return Err(Failure::Refused(Refused::Broken)),
        // Nothing is wrong with the file.
        Some(b'!') => {
            let error = io::Error::from(io::ErrorKind::WouldBlock);
            return Err(helper::Failure::from(error).into());
        }
        // Until it is stopped.
        Some(b'?') => loop {
            if stop.load(Ordering::Relaxed) {
                return Err(helper::Failure::Stopped.into());
            }
            thread::sleep(Duration::from_millis(1));
        },
        // Whatever it is told, as on a server that is gone.
        Some(b'~') => loop {
            thread::sleep(Duration::from_secs(1));
        },
        Some(&gray) => gray,
    };
    let pixels = |side: usize| vec![[gray, gray, gray, 255]; side * side];
    Ok([pixels(sides.0), pixels(sides.1)])
}

struct Icons(Folder);

impl Icons {
    fn new(files: &[(&str, &str)]) -> io::Result<Self> {
        let icons = Self(Folder::new()?);
        for theme in ["hicolor", "other"] {
            let text = "[Icon Theme]\nDirectories=48\n[48]\nSize=48\n";
            icons.write(&format!("{theme}/index.theme"), text)?;
        }
        for (name, content) in files {
            icons.write(name, content)?;
        }
        Ok(icons)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn write(&self, name: &str, content: &str) -> io::Result<()> {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap_or(&path))?;
        fs::File::create(path)?.write_all(content.as_bytes())
    }

    fn gallery(&self, names: &[&str]) -> io::Result<Gallery> {
        let dirs = IconDirs {
            themes: vec![self.0.path().to_owned()],
            pixmaps: Vec::new(),
        };
        let (ping, _) = make_ping()?;
        Ok(Gallery::new(named(names), dirs, ping, request, |_| {}))
    }

    /// How often this file was drawn.
    fn count(&self, name: &str) -> usize {
        let path = self.path(name);
        DRAWN.lock().map_or(0, |drawn| {
            drawn.iter().filter(|(drawn, _)| *drawn == path).count()
        })
    }
}

fn named(names: &[&str]) -> Vec<Arc<str>> {
    names.iter().map(|&name| name.into()).collect()
}

/// The first part of the color, or `None` for a gray box.
fn seen(gallery: &Gallery, icon: &str, sides: Sides) -> Option<u8> {
    let mut pixels = [[0; 4]; 16];
    let mut target = Target {
        pixels: pixels.as_flattened_mut(),
        width: 4,
        order: Order::Rgba,
    };
    let place = Place {
        x: 0.0,
        y: 0.0,
        side: 4.0,
    };
    gallery.picture(icon, sides)?.draw(&mut target, place);
    let [red, ..]: Pixel = pixels[5];
    Some(red)
}

/// Takes news, and draws docks of these sizes after each, until it is so.
fn until(gallery: &mut Gallery, docks: &[Sides], so: impl Fn(&Gallery) -> bool) -> bool {
    for _ in 0..2000 {
        if gallery.take_news() {
            for &sides in docks {
                gallery.need(sides);
            }
        }
        if so(gallery) {
            return true;
        }
        thread::sleep(Duration::from_millis(1));
    }
    false
}

#[test]
fn pictures_that_come_in_time_are_there_at_once() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "A"), ("hicolor/48/bad.png", "")])?;
    let mut gallery = icons.gallery(&["a", "bad", "missing"])?;
    gallery.need(SMALL);
    assert!(until(&mut gallery, &[SMALL], Gallery::is_idle));
    let all = ["a", "bad", "missing"].map(|icon| seen(&gallery, icon, SMALL));
    assert_eq!(all, [Some(b'A'), None, None]);
    Ok(())
}

#[test]
fn the_first_drawing_waits_only_a_moment() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/slow.png", "?")])?;
    let mut gallery = icons.gallery(&["slow"])?;
    let start = Instant::now();
    gallery.need(SMALL);
    assert!(start.elapsed() >= FIRST_WAIT);
    assert_eq!(seen(&gallery, "slow", SMALL), None);
    // And only once.
    let start = Instant::now();
    gallery.need(LARGE);
    assert!(start.elapsed() < FIRST_WAIT);
    gallery.finish();
    assert!(gallery.is_idle());
    Ok(())
}

#[test]
fn two_sizes_come_one_after_the_other() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "A")])?;
    let mut gallery = icons.gallery(&["a"])?;
    gallery.need(SMALL);
    gallery.need(LARGE);
    // Until its own is there.
    assert!(until(&mut gallery, &[SMALL, LARGE], Gallery::is_idle));
    for sides in [SMALL, LARGE] {
        let picture = gallery.picture("a", sides).ok_or("no picture")?;
        assert!(picture.is_for(sides.0, sides.1));
    }
    assert_eq!(icons.count("hicolor/48/a.png"), 2);
    gallery.need(SMALL);
    assert!(gallery.is_idle(), "drawn again");
    Ok(())
}

#[test]
fn another_size_stands_in_until_its_own_is_there() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "A"), ("hicolor/48/b.png", "B")])?;
    let mut gallery = icons.gallery(&["a", "b"])?;
    gallery.need(SMALL);
    assert!(until(&mut gallery, &[SMALL], Gallery::is_idle));
    icons.write("hicolor/48/a.png", "?")?;
    gallery.need(LARGE);
    assert!(gallery.picture("b", LARGE).is_some_and(|b| b.is_for(4, 8)));
    gallery.finish();
    Ok(())
}

#[test]
fn a_new_theme_replaces_the_pictures_one_by_one() -> TestResult {
    let icons = Icons::new(&[
        ("hicolor/48/a.png", "A"),
        ("hicolor/48/only.png", "O"),
        ("hicolor/48/slow.png", "S"),
        ("other/48/a.png", "a"),
        ("other/48/only.png", ""),
        ("other/48/slow.png", "?"),
    ])?;
    let mut gallery = icons.gallery(&["a", "only", "slow"])?;
    gallery.need(SMALL);
    assert!(until(&mut gallery, &[SMALL], Gallery::is_idle));
    gallery.set_theme("other");
    assert_eq!(seen(&gallery, "a", SMALL), Some(b'A'), "not kept");
    let new = |gallery: &Gallery| seen(gallery, "a", SMALL) == Some(b'a');
    assert!(until(&mut gallery, &[SMALL], new));
    assert_eq!(seen(&gallery, "slow", SMALL), Some(b'S'));
    // Back while the slow one is still being drawn.
    gallery.set_theme("hicolor");
    assert!(until(&mut gallery, &[SMALL], Gallery::is_idle));
    let all = ["a", "only", "slow"].map(|icon| seen(&gallery, icon, SMALL));
    assert_eq!(all, [Some(b'A'), Some(b'O'), Some(b'S')]);
    gallery.set_theme("hicolor");
    assert!(gallery.is_idle(), "the same theme");
    Ok(())
}

#[test]
fn a_file_that_failed_is_tried_again_only_when_it_has_changed() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "")])?;
    let mut gallery = icons.gallery(&["a"])?;
    for sides in [SMALL, LARGE] {
        gallery.need(sides);
        assert!(until(&mut gallery, &[sides], Gallery::is_idle));
    }
    assert_eq!(icons.count("hicolor/48/a.png"), 1);
    // As often as it fails, it is one file.
    // The clock of the file system has steps.
    thread::sleep(Duration::from_millis(20));
    icons.write("hicolor/48/a.png", "")?;
    gallery.need((10, 20));
    assert!(until(&mut gallery, &[(10, 20)], Gallery::is_idle));
    assert_eq!(icons.count("hicolor/48/a.png"), 2);
    assert_eq!(gallery.failed.len(), 1);
    icons.write("hicolor/48/a.png", "A")?;
    gallery.need((12, 24));
    assert!(until(&mut gallery, &[(12, 24)], Gallery::is_idle));
    assert_eq!(seen(&gallery, "a", (12, 24)), Some(b'A'));
    assert!(gallery.failed.is_empty());
    Ok(())
}

#[test]
fn a_process_that_cannot_start_says_nothing_about_the_file() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "!")])?;
    let mut gallery = icons.gallery(&["a"])?;
    for sides in [SMALL, LARGE] {
        gallery.need(sides);
        assert!(until(&mut gallery, &[sides], Gallery::is_idle));
    }
    assert_eq!(icons.count("hicolor/48/a.png"), 2);
    Ok(())
}

/// One that was only stopped has not failed.
#[test]
fn a_size_that_is_no_longer_used_gives_way() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "A"), ("hicolor/48/b.png", "?")])?;
    let mut gallery = icons.gallery(&["a", "b"])?;
    gallery.need(SMALL);
    // The dock is on another output now.
    gallery.need(LARGE);
    gallery.round += 3;
    gallery.need(LARGE);
    let _ = gallery.sender.send(News::Picture("a".into(), None));
    assert!(until(&mut gallery, &[LARGE], |gallery| {
        gallery
            .running
            .as_ref()
            .is_some_and(|now| now.sides == LARGE)
    }));
    assert!(gallery.failed.is_empty());
    gallery.finish();
    Ok(())
}

#[test]
fn only_sizes_in_use_are_kept() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "A")])?;
    let mut gallery = icons.gallery(&["a"])?;
    for side in 1..10 {
        gallery.need((side, side * 2));
        assert!(until(&mut gallery, &[(side, side * 2)], Gallery::is_idle));
        assert!(gallery.sets.len() <= KEPT);
    }
    // A dock whose drawing is late keeps its pictures until then.
    assert!(gallery.sets.len() > 1);
    gallery.need((9, 18));
    assert!(gallery.forget_unused(gallery.turn()));
    assert_eq!(gallery.sets.len(), 1);
    assert_eq!(gallery.sets[0].sides, (9, 18));
    Ok(())
}

/// They would otherwise push each other out with every drawing, for ever.
#[test]
fn more_sizes_than_are_kept_can_be_in_use_at_once() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "A")])?;
    let mut gallery = icons.gallery(&["a"])?;
    let docks: Vec<Sides> = (1..=KEPT + 2).map(|side| (side, side * 2)).collect();
    for &sides in &docks {
        gallery.need(sides);
    }
    assert!(until(&mut gallery, &docks, Gallery::is_idle));
    assert_eq!(icons.count("hicolor/48/a.png"), docks.len());
    Ok(())
}

/// The first to be drawn after news must not push out the others, which are
/// about to be.
#[test]
fn a_dock_that_changes_its_size_leaves_the_others_their_pictures() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "A")])?;
    let mut gallery = icons.gallery(&["a"])?;
    let mut docks: Vec<Sides> = (1..=KEPT).map(|side| (side, side * 2)).collect();
    for &sides in &docks {
        gallery.need(sides);
    }
    assert!(until(&mut gallery, &docks, Gallery::is_idle));
    gallery.round += 1;
    docks[KEPT - 1] = LARGE;
    docks.rotate_right(1);
    for &sides in &docks {
        gallery.need(sides);
    }
    assert!(until(&mut gallery, &docks, Gallery::is_idle));
    assert_eq!(icons.count("hicolor/48/a.png"), KEPT + 1);
    Ok(())
}

/// Apps that open and close at once take the dock to another size and back.
#[test]
fn a_size_that_was_used_for_a_moment_goes() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "A")])?;
    let mut gallery = icons.gallery(&["a"])?;
    for sides in [SMALL, LARGE] {
        gallery.need(sides);
        assert!(until(&mut gallery, &[sides], Gallery::is_idle));
    }
    gallery.need(LARGE);
    gallery.set_icons(vec!["a".into()]);
    gallery.need(SMALL);
    assert!(gallery.is_idle());
    assert!(gallery.forget_unused(gallery.turn()));
    let kept: Vec<Sides> = gallery.sets.iter().map(|set| set.sides).collect();
    assert_eq!(kept, [SMALL]);
    Ok(())
}

#[test]
fn only_the_first_drawing_waits() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "A")])?;
    let mut gallery = icons.gallery(&[])?;
    gallery.need(SMALL);
    assert!(gallery.waited);
    Ok(())
}

#[test]
fn nothing_is_forgotten_between_new_pictures_and_their_drawing() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "A")])?;
    let mut gallery = icons.gallery(&["a"])?;
    gallery.need(SMALL);
    assert!(until(&mut gallery, &[SMALL], Gallery::is_idle));
    let before = gallery.turn();
    gallery.turn += 1;
    assert!(!gallery.forget_unused(before));
    assert_eq!(gallery.sets.len(), 1);
    Ok(())
}

#[test]
fn nothing_is_forgotten_while_no_dock_is_drawn() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "A")])?;
    let mut gallery = icons.gallery(&["a"])?;
    gallery.need(SMALL);
    assert!(until(&mut gallery, &[SMALL], Gallery::is_idle));
    gallery.set_icons(vec!["a".into()]);
    assert!(gallery.forget_unused(gallery.turn()));
    assert!(gallery.picture("a", SMALL).is_some());
    Ok(())
}

#[test]
fn a_file_that_does_not_answer_does_not_hold_up_the_end() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "~")])?;
    let mut gallery = icons.gallery(&["a"])?;
    gallery.need(SMALL);
    let start = Instant::now();
    gallery.finish();
    assert!(start.elapsed() < helper::END_WAIT * 2);
    Ok(())
}

#[test]
fn sizes_that_were_passed_over_are_not_drawn() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "?")])?;
    let mut gallery = icons.gallery(&["a"])?;
    // While the first is being drawn, the scale changes again and again.
    for side in 1..10 {
        gallery.need((side, side * 2));
    }
    gallery.round += LATE + 1;
    gallery.need((9, 18));
    gallery.stop();
    assert!(until(&mut gallery, &[(9, 18)], |gallery| {
        let now = gallery.running.as_ref();
        now.is_some_and(|now| now.sides == (9, 18))
    }));
    assert_eq!(gallery.sets.len(), 1);
    gallery.finish();
    Ok(())
}

#[test]
fn a_dock_without_icons_needs_no_thread() -> TestResult {
    let mut gallery = Icons::new(&[])?.gallery(&[])?;
    gallery.need(SMALL);
    assert!(gallery.is_idle() && gallery.sets.is_empty());
    Ok(())
}

#[test]
fn only_a_new_icon_is_drawn_and_one_that_is_gone_goes() -> TestResult {
    let icons = Icons::new(&[
        ("hicolor/48/a.png", "A"),
        ("hicolor/48/b.png", "B"),
        ("hicolor/48/c.png", "C"),
        ("hicolor/48/bad.png", ""),
    ])?;
    let mut gallery = icons.gallery(&["a", "b", "bad"])?;
    gallery.need(SMALL);
    assert!(until(&mut gallery, &[SMALL], Gallery::is_idle));
    gallery.set_icons(named(&["c", "a", "bad"]));
    assert_eq!(seen(&gallery, "a", SMALL), Some(b'A'), "not kept");
    assert_eq!(seen(&gallery, "b", SMALL), None);
    // The new one makes the dock change its size.
    assert!(gallery.is_idle(), "drawn in a size of before");
    gallery.need(SMALL);
    assert!(until(&mut gallery, &[SMALL], Gallery::is_idle));
    assert_eq!(seen(&gallery, "c", SMALL), Some(b'C'));
    for name in ["a", "b", "c", "bad"] {
        assert_eq!(icons.count(&format!("hicolor/48/{name}.png")), 1, "{name}");
    }
    assert_eq!(gallery.sets[0].pictures.len(), 3);
    gallery.set_icons(named(&["a"]));
    gallery.need(SMALL);
    assert!(gallery.is_idle(), "nothing is new");
    Ok(())
}

/// The thread knows only the icons that were there when it started.
#[test]
fn icons_that_change_while_others_are_drawn_come_after_them() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "A"), ("hicolor/48/b.png", "B")])?;
    let mut gallery = icons.gallery(&["a"])?;
    // The first has been waited for, so this one has a thread at once.
    gallery.waited = true;
    gallery.need(SMALL);
    assert!(!gallery.is_idle());
    gallery.set_icons(named(&["b"]));
    assert!(until(&mut gallery, &[SMALL], Gallery::is_idle));
    assert_eq!(seen(&gallery, "b", SMALL), Some(b'B'));
    assert_eq!(gallery.sets[0].pictures.len(), 1);
    Ok(())
}

/// As in an open group, on one of two screens.
#[test]
fn a_picture_for_no_dock_is_the_nearest_that_is_enough() -> TestResult {
    let icons = Icons::new(&[("hicolor/48/a.png", "A")])?;
    for sizes in [[SMALL, LARGE], [LARGE, SMALL]] {
        let mut gallery = icons.gallery(&["a"])?;
        for sides in sizes {
            gallery.need(sides);
            assert!(until(&mut gallery, &sizes, Gallery::is_idle));
        }
        let from = |side: usize| gallery.nearest("a", side).map(|from| from.side_for(side));
        assert_eq!(
            [3, 4, 6, 8, 12, 40].map(from),
            [4, 4, 8, 8, 16, 16].map(Some)
        );
        assert!(gallery.nearest("b", 4).is_none());
    }
    Ok(())
}
