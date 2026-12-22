//! Puts the settings, the signals and the compositor together.

use std::{cell::Cell, rc::Rc, time::Duration};

use anyhow::{Context, Result, anyhow};
use calloop::{EventLoop, signals::Signals};
use muelle_config::{Appearance, Config, DockPosition, Look};
use muelle_core::{frame::DockEdge, layout::Metrics, roster::is_separator_id};
use muelle_wayland::{Canvas, Draw, Item, Options, PixelOrder, Placement, Shell};

use crate::{
    log,
    palette::{self, Palette},
    picture::{Picture, Place, Target},
    plate::{self, Painter, Scene},
};

/// How long the first drawing waits for the desktop's theme. Longer would
/// show as a late dock, shorter would often show the wrong colors first.
const THEME_WAIT: Duration = Duration::from_millis(50);

/// `indicator_gutter` of `apps/dock/src/scene.rs`: the dot of an open app
/// with 3 above and 2 below it.
const DOT_ROOM: f32 = 3.0 + 4.0 + 2.0;

/// Sizes whose picture is kept, one for each scale in use.
const KEPT_BOXES: usize = 4;

/// Shows the dock until a signal or the end of the session.
pub fn run(signals: Signals) -> Result<()> {
    let mut event_loop = EventLoop::try_new().context("cannot create the event loop")?;
    let result = show(&mut event_loop, signals);
    // Dropping the source of the signals would let them through again, and a
    // second one would end the process before the log is written.
    std::mem::forget(event_loop);
    result
}

fn show(event_loop: &mut EventLoop<'static, Shell>, signals: Signals) -> Result<()> {
    event_loop
        .handle()
        .insert_source(signals, |event, (), shell| {
            log::line(&format!("stopping on {:?}", event.signal()));
            shell.stop();
        })
        .map_err(|error| anyhow!("cannot watch for signals: {error}"))?;
    let config = settings();
    let appearance = config.appearance;
    let desktop = Rc::new(Desktop::default());
    // Before the compositor is asked: the answer may then be there for the
    // first drawing, which waits only a moment for it.
    #[cfg(feature = "dbus")]
    let follows = follow_theme(event_loop, appearance, Rc::clone(&desktop))?;
    #[cfg(not(feature = "dbus"))]
    let follows = false;
    let options = Options {
        every_output: config.dock_all_displays,
        placement: Box::new(move |output| placement(&config, output)),
        draw: if plain() {
            Box::new(move |canvas| draw_plain(canvas, desktop.look(appearance).light))
        } else {
            drawing(appearance, desktop)
        },
        hold: follows.then_some(THEME_WAIT),
        log: log::line,
    };
    Shell::connect(&event_loop.handle(), options)?.run(event_loop)?;
    Ok(())
}

/// What the drawing depends on besides the settings. Dark until the desktop
/// says something else, as on Windows.
#[derive(Debug, Default)]
struct Desktop {
    light: Cell<bool>,
    high_contrast: Cell<bool>,
    /// Whether the compositor could blur at the last drawing.
    blur: Cell<bool>,
}

impl Desktop {
    fn look(&self, appearance: Appearance) -> Look {
        palette::look(
            appearance,
            self.light.get(),
            self.high_contrast.get(),
            self.blur.get(),
        )
    }

    /// Takes the desktop's theme. Returns whether the dock now looks
    /// different.
    #[cfg(feature = "dbus")]
    fn take(&self, theme: &muelle_desktop::Theme, appearance: Appearance) -> bool {
        let before = self.look(appearance);
        self.light.set(theme.light);
        self.high_contrast.set(theme.high_contrast);
        before != self.look(appearance)
    }
}

fn drawing(appearance: Appearance, desktop: Rc<Desktop>) -> Draw {
    let mut painter = Painter::default();
    // Until icons are looked up (plan-linux.md §11, Phase 2), all of them
    // are the box that later stands for one that is missing.
    let mut boxes: Vec<Picture> = Vec::new();
    let mut trials: Vec<Picture> = Vec::new();
    Box::new(move |canvas| {
        desktop.blur.set(canvas.blur);
        let look = desktop.look(appearance);
        let bar = area(canvas.bar);
        let items: Vec<plate::Item> = canvas
            .items
            .iter()
            .filter_map(|&(item, place)| match item {
                Item::Separator => Some(plate::Item::Separator(place)),
                Item::Icon { running: true } => Some(plate::Item::Running(place)),
                Item::Icon { running: false } => None,
            })
            .collect();
        let scene = Scene {
            size: (canvas.width as usize, canvas.height as usize),
            plate: bar,
            items: &items,
            icon: canvas.icon_sides.0 as usize,
            edge: canvas.edge,
            scale: canvas.scale as f32,
            order: match canvas.order {
                PixelOrder::Rgba => plate::Order::Rgba,
                PixelOrder::Bgra => plate::Order::Bgra,
            },
        };
        painter.draw(canvas.pixels, &scene, &Palette::new(look));
        let mut target = Target {
            pixels: canvas.pixels,
            width: scene.size.0,
            order: scene.order,
        };
        let sides = canvas.icon_sides;
        let sides = (sides.0 as usize, sides.1 as usize);
        if cfg!(feature = "frame-times") {
            // One for each icon, as there will be.
            trials.retain(|trial| trial.is_for(sides.0, sides.1));
            let trial = || Picture::trial(sides.0, sides.1);
            trials.resize_with(canvas.items.len(), trial);
        }
        for (index, &(item, place)) in canvas.items.iter().enumerate() {
            if matches!(item, Item::Icon { .. }) {
                let place = Place {
                    x: place.x,
                    y: place.y,
                    side: place.width,
                };
                let trial = trials.get(index);
                let picture = trial.unwrap_or_else(|| neutral(&mut boxes, sides));
                picture.draw(&mut target, place);
            }
        }
        look.glass
            .has_backdrop()
            .then(|| plate::corner(bar, canvas.edge))
    })
}

/// The box for icons of this size, which is made when it is new.
fn neutral(boxes: &mut Vec<Picture>, (rest, largest): (usize, usize)) -> &Picture {
    let index = boxes.iter().position(|kept| kept.is_for(rest, largest));
    let index = index.unwrap_or_else(|| {
        if boxes.len() == KEPT_BOXES {
            boxes.remove(0);
        }
        boxes.push(Picture::neutral(rest, largest));
        boxes.len() - 1
    });
    &boxes[index]
}

fn area(area: muelle_wayland::Area) -> plate::Area {
    plate::Area {
        x: area.x as usize,
        y: area.y as usize,
        width: area.width as usize,
        height: area.height as usize,
    }
}

/// The tests' way to a bar of one color with sharp corners, whose place they
/// can read from the screen to the pixel. Not in release builds.
fn plain() -> bool {
    cfg!(debug_assertions) && std::env::var_os("MUELLE_PLAIN").is_some()
}

fn draw_plain(canvas: Canvas<'_>, light: bool) -> Option<f32> {
    let [red, green, blue] = if light {
        [0xE2, 0xE2, 0xE4]
    } else {
        [0x1C, 0x1C, 0x22]
    };
    let color = match canvas.order {
        PixelOrder::Rgba => [red, green, blue, 0xFF],
        PixelOrder::Bgra => [blue, green, red, 0xFF],
    };
    let bar = canvas.bar;
    let pixels = canvas.pixels.as_chunks_mut::<4>().0;
    for (y, line) in (0..).zip(pixels.chunks_exact_mut(canvas.width as usize)) {
        line.fill([0; 4]);
        if (bar.y..bar.y + bar.height).contains(&y) {
            line[bar.x as usize..][..bar.width as usize].fill(color);
        }
    }
    None
}

/// Keeps the docks in the desktop's colors. Without a session bus there is
/// nothing to follow, and no thread for it. Returns whether an answer is to
/// be expected; whatever comes first then releases the first drawing.
#[cfg(feature = "dbus")]
fn follow_theme(
    event_loop: &EventLoop<'static, Shell>,
    appearance: Appearance,
    desktop: Rc<Desktop>,
) -> Result<bool> {
    use calloop::channel::{Event, sync_channel};

    let Some(bus) = muelle_desktop::Bus::session() else {
        log::line("no session bus: default theme");
        return Ok(false);
    };
    let (sender, themes) = sync_channel(1);
    event_loop
        .handle()
        .insert_source(themes, move |event, (), shell| {
            if let Event::Msg(Some(theme)) = event {
                log::line(&describe(&theme));
                if desktop.take(&theme, appearance) {
                    shell.redraw();
                }
            }
            // Also when the theme cannot be read or the thread has ended.
            shell.release();
        })
        .map_err(|error| anyhow!("cannot watch for the theme: {error}"))?;
    let send = move |theme| {
        // An error means that the dock is about to end.
        let _ = sender.send(theme);
    };
    if let Err(error) = muelle_desktop::watch(bus, send, log::line) {
        log::line(&format!("default theme used: {error}"));
        return Ok(false);
    }
    Ok(true)
}

#[cfg(feature = "dbus")]
fn describe(theme: &muelle_desktop::Theme) -> String {
    let scheme = if theme.light { "light" } else { "dark" };
    let accent = theme.accent.map_or_else(
        || "none".to_owned(),
        |[red, green, blue]| format!("{red:.2} {green:.2} {blue:.2}"),
    );
    let contrast = if theme.high_contrast {
        "high"
    } else {
        "normal"
    };
    format!(
        "desktop theme: {scheme}, accent {accent}, contrast {contrast}, icons {}",
        theme.icon_theme
    )
}

/// A file that cannot be read must not keep the dock from starting; it is
/// left as it is for repair.
fn settings() -> Config {
    muelle_config::load(&muelle_config::default_path())
        .unwrap_or_else(|error| {
            log::line(&format!("default settings used: {error}"));
            None
        })
        .unwrap_or_default()
}

/// Space is reserved even when the settings hide the dock: hiding comes with
/// Phase 4 (plan-linux.md §11), and until then the dock is always there.
fn placement(config: &Config, output: Option<&str>) -> Placement {
    let (gap, padding) = config.dock_density.spacing();
    // Nothing runs yet as far as the dock knows: that comes with Phase 3.
    const ICON: Item = Item::Icon { running: false };
    let mut items: Vec<Item> = config
        .pinned
        .iter()
        .map(|id| {
            if is_separator_id(id) {
                Item::Separator
            } else {
                ICON
            }
        })
        .collect();
    if items.is_empty() {
        // Keeps the room of one icon, so that there is a dock to see.
        items.push(ICON);
    }
    Placement {
        edge: match config.dock_position_for(output) {
            DockPosition::Bottom => DockEdge::Bottom,
            DockPosition::Left => DockEdge::Left,
            DockPosition::Right => DockEdge::Right,
        },
        items,
        metrics: Metrics {
            icon: config.effective_icon_size() as f32,
            gap,
            padding,
            edge_padding: if config.show_indicators {
                DOT_ROOM
            } else {
                0.0
            },
            ..Metrics::DEFAULT
        },
        max_scale: config.max_scale(),
        edge_gap: config.dock_edge_gap,
        window_gap: config.dock_window_gap,
    }
}

#[cfg(test)]
mod tests {
    use muelle_config::DockDensity;

    use super::*;

    /// What the desktop says about itself reaches the look, and only what
    /// changes it counts as a change.
    #[cfg(feature = "dbus")]
    #[test]
    fn only_what_is_seen_causes_a_drawing() {
        let theme = |light, high_contrast| muelle_desktop::Theme {
            light,
            high_contrast,
            ..muelle_desktop::Theme::default()
        };
        let desktop = Desktop::default();
        let auto = Appearance::Auto;
        assert!(!desktop.take(&theme(false, false), auto));
        assert!(desktop.take(&theme(true, false), auto));
        assert!(desktop.look(auto).light);
        let mut accent = theme(true, false);
        accent.accent = Some([1.0, 0.0, 0.0]);
        accent.icon_theme = "breeze".to_owned();
        assert!(!desktop.take(&accent, auto));
        // Without blur it is opaque in any case.
        assert!(!desktop.take(&theme(true, true), auto));
        desktop.blur.set(true);
        assert!(!desktop.look(auto).glass.has_backdrop());
        assert!(desktop.take(&theme(true, false), auto));
        assert!(desktop.look(auto).glass.has_backdrop());
        // Always light.
        assert!(!desktop.take(&theme(false, false), Appearance::Light));
        assert!(desktop.take(&theme(false, true), Appearance::Light));
    }

    fn drawn(draw: &mut Draw, blur: bool) -> (Vec<u8>, Option<f32>) {
        let bar = muelle_wayland::Area {
            x: 50,
            y: 50,
            width: 100,
            height: 66,
        };
        let mut pixels = vec![0xA5; 200 * 170 * 4];
        let radius = draw(Canvas {
            pixels: &mut pixels,
            width: 200,
            height: 170,
            bar,
            items: &[],
            icon_sides: (48, 77),
            edge: DockEdge::Bottom,
            scale: 1.0,
            order: PixelOrder::Rgba,
            blur,
        });
        (pixels, radius)
    }

    #[test]
    fn glass_is_only_drawn_where_it_can_be_blurred() {
        let desktop = Rc::new(Desktop::default());
        let mut draw = drawing(Appearance::Frosted, Rc::clone(&desktop));
        let alpha = |pixels: &[u8]| pixels[(90 * 200 + 100) * 4 + 3];
        let (glass, radius) = drawn(&mut draw, true);
        assert_eq!((alpha(&glass), radius), (144, Some(66.0 * 0.36)));
        let (solid, radius) = drawn(&mut draw, false);
        assert_eq!((alpha(&solid), radius), (255, None));
        desktop.high_contrast.set(true);
        assert_eq!(drawn(&mut draw, true), (solid, None));
    }

    #[test]
    fn boxes_are_made_once_for_each_size() {
        let mut boxes = Vec::new();
        for _ in 0..2 {
            for sides in [(48, 77), (60, 97), (96, 154), (48, 48)] {
                assert!(neutral(&mut boxes, sides).is_for(sides.0, sides.1));
            }
            assert_eq!(boxes.len(), KEPT_BOXES);
        }
        for side in 1..20 {
            neutral(&mut boxes, (side, side));
            assert_eq!(boxes.len(), KEPT_BOXES);
        }
    }

    #[cfg(feature = "dbus")]
    #[test]
    fn the_theme_is_one_line() {
        let mut theme = muelle_desktop::Theme::default();
        assert_eq!(
            describe(&theme),
            "desktop theme: dark, accent none, contrast normal, icons hicolor"
        );
        theme.light = true;
        theme.accent = Some([0.0, 0.333, 1.0]);
        theme.high_contrast = true;
        assert_eq!(
            describe(&theme),
            "desktop theme: light, accent 0.00 0.33 1.00, contrast high, icons hicolor"
        );
    }

    #[test]
    fn the_dock_has_a_place_for_every_pin() {
        let mut config = Config {
            pinned: vec!["a".into(), "b".into(), "c".into()],
            ..Config::default()
        };
        let three = placement(&config, None);
        let metrics = Metrics {
            edge_padding: 9.0,
            ..Metrics::DEFAULT
        };
        assert_eq!((three.items.len(), three.metrics), (3, metrics));
        assert_eq!((three.edge_gap, three.window_gap), (8, 8));
        assert_eq!(three.max_scale, 77.0 / 48.0);
        config.pinned.clear();
        let icon = Item::Icon { running: false };
        assert_eq!(placement(&config, None).items, [icon]);
        config.pinned = vec!["a".into(), "muelle:separator:1".into()];
        assert_eq!(placement(&config, None).items, [icon, Item::Separator]);
    }

    #[test]
    fn the_dots_have_room_only_when_they_are_wanted() {
        let mut config = Config::default();
        assert_eq!(placement(&config, None).metrics.edge_padding, 9.0);
        config.show_indicators = false;
        assert_eq!(placement(&config, None).metrics.edge_padding, 0.0);
    }

    #[test]
    fn sizes_come_from_the_settings() {
        let config = Config {
            icon_size: 64,
            magnification: false,
            dock_density: DockDensity::Compact,
            ..Config::default()
        };
        let placement = placement(&config, None);
        assert_eq!(placement.metrics.icon, 64.0);
        assert_eq!(
            (placement.metrics.gap, placement.metrics.padding),
            (8.0, 6.0)
        );
        assert_eq!(placement.max_scale, 1.0);
    }

    #[test]
    fn an_output_has_its_own_edge_only_with_docks_everywhere() {
        let mut config = Config {
            dock_position: DockPosition::Right,
            ..Config::default()
        };
        config
            .dock_position_by_display
            .insert("DP-1".into(), DockPosition::Left);
        assert_eq!(placement(&config, Some("DP-1")).edge, DockEdge::Right);
        config.dock_all_displays = true;
        assert_eq!(placement(&config, Some("DP-1")).edge, DockEdge::Left);
        assert_eq!(placement(&config, Some("DP-2")).edge, DockEdge::Right);
        assert_eq!(placement(&config, None).edge, DockEdge::Right);
    }
}
