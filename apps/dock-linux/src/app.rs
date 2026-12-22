//! Puts the settings, the signals and the compositor together.

use anyhow::{Context, Result, anyhow};
use calloop::{EventLoop, signals::Signals};
use muelle_config::{Appearance, Config, DockPosition, resolve};
use muelle_core::{frame::DockEdge, layout::Metrics};
use muelle_wayland::{Options, Placement, Shell};

use crate::log;

/// Opaque, until the materials of `muelle-config::look` are drawn.
const DARK: u32 = 0xFF1C_1C22;
/// The solid color of the light theme on Windows (`apps/dock/src/scene.rs`).
const LIGHT: u32 = 0xFFE2_E2E4;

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
    // Before the compositor is asked: the answer may then be there for the
    // first drawing, which does not wait for it.
    #[cfg(feature = "dbus")]
    follow_theme(event_loop, appearance)?;
    let options = Options {
        every_output: config.dock_all_displays,
        placement: Box::new(move |output| placement(&config, output)),
        color: color(appearance, false),
        log: log::line,
    };
    Shell::connect(&event_loop.handle(), options)?.run(event_loop)?;
    Ok(())
}

/// Dark until the desktop says something else, as on Windows.
fn color(appearance: Appearance, system_light: bool) -> u32 {
    if resolve(appearance, system_light, false).light {
        LIGHT
    } else {
        DARK
    }
}

/// Keeps the docks in the desktop's colors. Without a session bus there is
/// nothing to follow, and no thread for it.
#[cfg(feature = "dbus")]
fn follow_theme(event_loop: &EventLoop<'static, Shell>, appearance: Appearance) -> Result<()> {
    use calloop::channel::{Event, sync_channel};

    let Some(bus) = muelle_desktop::Bus::session() else {
        log::line("no session bus: default theme");
        return Ok(());
    };
    let (sender, themes) = sync_channel(1);
    event_loop
        .handle()
        .insert_source(themes, move |event, (), shell| {
            if let Event::Msg(theme) = event {
                log::line(&describe(&theme));
                shell.set_color(color(appearance, theme.light));
            }
        })
        .map_err(|error| anyhow!("cannot watch for the theme: {error}"))?;
    let send = move |theme| {
        // An error means that the dock is about to end.
        let _ = sender.send(theme);
    };
    if let Err(error) = muelle_desktop::watch(bus, send, log::line) {
        log::line(&format!("default theme used: {error}"));
    }
    Ok(())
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
    Placement {
        edge: match config.dock_position_for(output) {
            DockPosition::Bottom => DockEdge::Bottom,
            DockPosition::Left => DockEdge::Left,
            DockPosition::Right => DockEdge::Right,
        },
        // An empty dock keeps the room of one icon, so that there is one to
        // see.
        icons: config.pinned.len().max(1),
        metrics: Metrics {
            icon: config.effective_icon_size() as f32,
            gap,
            padding,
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

    #[test]
    fn the_users_choice_wins_over_the_desktop() {
        for (appearance, on_dark, on_light) in [
            (Appearance::Auto, DARK, LIGHT),
            (Appearance::Light, LIGHT, LIGHT),
            (Appearance::Dark, DARK, DARK),
            (Appearance::Frosted, DARK, LIGHT),
            (Appearance::Clear, DARK, DARK),
            (Appearance::LiquidGlass, DARK, LIGHT),
        ] {
            assert_eq!(color(appearance, false), on_dark, "{appearance:?}");
            assert_eq!(color(appearance, true), on_light, "{appearance:?}");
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
        assert_eq!((three.icons, three.metrics), (3, Metrics::DEFAULT));
        assert_eq!((three.edge_gap, three.window_gap), (8, 8));
        assert_eq!(three.max_scale, 77.0 / 48.0);
        config.pinned.clear();
        assert_eq!(placement(&config, None).icons, 1);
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
