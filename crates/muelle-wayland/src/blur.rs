//! Asks the compositor to blur what is behind the glass: through
//! `ext-background-effect-v1`, or KWin's older protocol where that one is not
//! offered. Both can come and go while the dock runs, for example when the
//! user turns the effect off in Plasma.

use smithay_client_toolkit::{
    compositor::{CompositorState, Region},
    dispatch2::Dispatch2,
    error::GlobalError,
    reexports::protocols::ext::background_effect::v1::client::{
        ext_background_effect_manager_v1::{self, Capability, ExtBackgroundEffectManagerV1},
        ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
    },
    registry::RegistryState,
};
use wayland_client::{Connection, Proxy, QueueHandle, WEnum, protocol::wl_surface::WlSurface};
use wayland_protocols_plasma::blur::client::{
    org_kde_kwin_blur::OrgKdeKwinBlur, org_kde_kwin_blur_manager::OrgKdeKwinBlurManager,
};

use crate::{canvas::Area, scale::Scale, shell::Shell};

/// A global and the number under which the compositor lists it.
struct Offered<T> {
    name: u32,
    manager: T,
}

/// What the compositor offers at the moment.
#[derive(Default)]
pub(crate) struct Blur {
    ext: Option<Offered<ExtBackgroundEffectManagerV1>>,
    /// Whether `ext` can blur; `None` until the compositor has said so.
    capable: Option<bool>,
    kwin: Option<Offered<OrgKdeKwinBlurManager>>,
}

enum Way<'a> {
    Ext(&'a ExtBackgroundEffectManagerV1),
    Kwin(&'a OrgKdeKwinBlurManager),
}

impl Blur {
    pub fn bind(registry: &RegistryState, qh: &QueueHandle<Shell>) -> Self {
        let mut blur = Self::default();
        blur.look_for(registry, qh);
        blur
    }

    fn look_for(&mut self, registry: &RegistryState, qh: &QueueHandle<Shell>) {
        for global in registry.globals() {
            self.added(registry, qh, global.name, &global.interface);
        }
    }

    /// Takes a new global if it is one of the two.
    pub fn added(
        &mut self,
        registry: &RegistryState,
        qh: &QueueHandle<Shell>,
        name: u32,
        interface: &str,
    ) {
        if self.ext.is_none() && interface == ExtBackgroundEffectManagerV1::interface().name {
            let manager = registry.bind_specific(qh, name, 1..=1, BlurData);
            self.ext = manager.ok().map(|manager| Offered { name, manager });
        } else if self.kwin.is_none() && interface == OrgKdeKwinBlurManager::interface().name {
            let manager = registry.bind_specific(qh, name, 1..=1, BlurData);
            self.kwin = manager.ok().map(|manager| Offered { name, manager });
        }
    }

    /// Drops a global that is gone. Another of its kind may have come before
    /// it went, and was not needed until now.
    pub fn removed(&mut self, registry: &RegistryState, qh: &QueueHandle<Shell>, name: u32) {
        if let Some(ext) = self.ext.take_if(|ext| ext.name == name) {
            ext.manager.destroy();
            self.capable = None;
        }
        // This one has no request to destroy it.
        self.kwin.take_if(|kwin| kwin.name == name);
        self.look_for(registry, qh);
    }

    /// The newer protocol decides alone once it has said what it can do.
    fn way(&self) -> Option<Way<'_>> {
        match (&self.ext, self.capable) {
            (Some(ext), Some(capable)) => capable.then_some(Way::Ext(&ext.manager)),
            _ => self.kwin.as_ref().map(|kwin| Way::Kwin(&kwin.manager)),
        }
    }

    /// The protocol that would be used now.
    pub fn protocol(&self) -> Option<&'static str> {
        self.way().map(|way| match way {
            Way::Ext(_) => ExtBackgroundEffectManagerV1::interface().name,
            Way::Kwin(_) => OrgKdeKwinBlurManager::interface().name,
        })
    }

    /// The number of the global that would be used now: another one of the
    /// same protocol knows nothing of the docks yet.
    pub fn global(&self) -> Option<u32> {
        self.way().and_then(|way| match way {
            Way::Ext(_) => self.ext.as_ref().map(|ext| ext.name),
            Way::Kwin(_) => self.kwin.as_ref().map(|kwin| kwin.name),
        })
    }

    /// Blurs what is behind these boxes of the surface from its next commit
    /// on, or nothing any more. What is returned is KWin's, to be dropped
    /// after that commit, or it shows a frame without blur.
    pub fn apply(
        &self,
        effect: &mut Option<Effect>,
        surface: &WlSurface,
        boxes: &[Area],
        compositor: &CompositorState,
        qh: &QueueHandle<Shell>,
    ) -> Result<Option<Effect>, GlobalError> {
        // To KWin no region means the whole surface, so an empty one must
        // not get there.
        let way = self.way().filter(|_| !boxes.is_empty());
        let same = matches!(
            (&way, &effect),
            (Some(Way::Ext(manager)), Some(Effect::Ext(_, of))) if *manager == of
        ) || matches!(
            (&way, &effect),
            (Some(Way::Kwin(_)), Some(Effect::Kwin(..)))
        );
        let mut old = None;
        if !same {
            // The newer protocol's object takes its blur along with the
            // surface's next commit, so it has to go before that one.
            old = effect.take().filter(|old| matches!(old, Effect::Kwin(..)));
            if let Some(Effect::Kwin(_, manager)) = &old {
                manager.unset(surface);
            }
        }
        let Some(way) = way else {
            return Ok(old);
        };
        let region = Region::new(compositor)?;
        for area in boxes {
            region.add(
                area.x.cast_signed(),
                area.y.cast_signed(),
                area.width.cast_signed(),
                area.height.cast_signed(),
            );
        }
        match way {
            Way::Ext(manager) => {
                // A surface may have only one, so the one there is stays.
                let effect = effect.get_or_insert_with(|| {
                    let effect = manager.get_background_effect(surface, qh, BlurData);
                    Effect::Ext(effect, manager.clone())
                });
                if let Effect::Ext(effect, _) = effect {
                    effect.set_blur_region(Some(region.wl_region()));
                }
            }
            Way::Kwin(manager) => {
                // A new one each time: only its attachment waits for the
                // surface's commit, a change of its region does not.
                let blur = manager.create(surface, qh, BlurData);
                blur.set_region(Some(region.wl_region()));
                blur.commit();
                let last = effect.replace(Effect::Kwin(blur, manager.clone()));
                old = old.or(last);
            }
        }
        Ok(old)
    }
}

/// The blur of one surface. Must go before the surface does.
pub(crate) enum Effect {
    Ext(ExtBackgroundEffectSurfaceV1, ExtBackgroundEffectManagerV1),
    Kwin(OrgKdeKwinBlur, OrgKdeKwinBlurManager),
}

impl Drop for Effect {
    fn drop(&mut self) {
        match self {
            Self::Ext(effect, _) => effect.destroy(),
            Self::Kwin(blur, _) => blur.release(),
        }
    }
}

/// The whole boxes of the surface that lie inside a bar with round corners.
/// `bar` and `radius` are in pixels of the buffer, the boxes in logical ones:
/// at the edge they rather leave something out than reach over it, where the
/// blur would show beside the glass.
pub(crate) fn rounded(bar: Area, radius: f32, scale: Scale) -> Vec<Area> {
    /// Less than any real distance, more than the error of the division.
    const NOTHING: f64 = 1e-6;
    let logical = |pixels: u32| f64::from(pixels) / scale.factor();
    let (left, right) = (logical(bar.x), logical(bar.x + bar.width));
    let (top, bottom) = (logical(bar.y), logical(bar.y + bar.height));
    let most = (right - left).min(bottom - top) / 2.0;
    let radius = (f64::from(radius) / scale.factor()).clamp(0.0, most);
    let up = |at: f64| (at - NOTHING).ceil() as u32;
    let down = |at: f64| (at + NOTHING).floor() as u32;
    // How far the corner cuts in at this distance from the top or bottom.
    let cut = |from_end: f64| {
        let height = (radius - from_end).clamp(0.0, radius);
        radius - (radius * radius - height * height).max(0.0).sqrt()
    };
    let mut boxes: Vec<Area> = Vec::new();
    for y in up(top)..down(bottom) {
        // The end of the row that is nearer to a corner decides.
        let nearest = (f64::from(y) - top).min(bottom - f64::from(y + 1));
        let cut = cut(nearest);
        let (x, end) = (up(left + cut), down(right - cut));
        if end <= x {
            continue;
        }
        let width = end - x;
        match boxes.last_mut() {
            Some(last) if (last.x, last.width, last.y + last.height) == (x, width, y) => {
                last.height += 1;
            }
            _ => boxes.push(Area {
                x,
                y,
                width,
                height: 1,
            }),
        }
    }
    boxes
}

/// Of all objects made here.
pub(crate) struct BlurData;

impl Dispatch2<ExtBackgroundEffectManagerV1, Shell> for BlurData {
    fn event(
        &self,
        shell: &mut Shell,
        manager: &ExtBackgroundEffectManagerV1,
        event: ext_background_effect_manager_v1::Event,
        _: &Connection,
        _: &QueueHandle<Shell>,
    ) {
        if let ext_background_effect_manager_v1::Event::Capabilities { flags } = event {
            let flags = match flags {
                WEnum::Value(flags) => flags,
                WEnum::Unknown(bits) => Capability::from_bits_retain(bits),
            };
            shell.change_blur(|blur, _, _| {
                // Not from one that has gone.
                if blur.ext.as_ref().is_some_and(|ext| &ext.manager == manager) {
                    blur.capable = Some(flags.contains(Capability::Blur));
                }
            });
        }
    }
}

/// These have no events.
macro_rules! no_events {
    ($($interface:ty),+) => {$(
        impl Dispatch2<$interface, Shell> for BlurData {
            fn event(
                &self,
                _: &mut Shell,
                _: &$interface,
                _: <$interface as Proxy>::Event,
                _: &Connection,
                _: &QueueHandle<Shell>,
            ) {
            }
        }
    )+};
}
no_events!(
    ExtBackgroundEffectSurfaceV1,
    OrgKdeKwinBlurManager,
    OrgKdeKwinBlur
);

#[cfg(test)]
mod tests {
    use super::*;

    fn at(scale: f64) -> Scale {
        Scale::from_120ths((scale * 120.0).round() as u32).unwrap_or(Scale::ONE)
    }

    /// Whether a point in pixels is in the outline that the dock draws.
    fn inside(bar: Area, radius: f64, x: f64, y: f64) -> bool {
        let from_core = |at: f64, start: u32, length: u32| {
            let half = f64::from(length) / 2.0;
            ((at - f64::from(start) - half).abs() - half + radius).max(0.0)
        };
        let (x, y) = (
            from_core(x, bar.x, bar.width),
            from_core(y, bar.y, bar.height),
        );
        x.hypot(y) <= radius + 1e-4
    }

    #[test]
    fn the_blur_never_leaves_the_plate_and_misses_little_of_it() {
        for scale in [1.0, 1.05, 1.25, 1.5, 1.75, 2.0, 3.0] {
            for (x, y, width, height) in [(99, 53, 726, 66), (8, 99, 66, 727), (3, 5, 40, 41)] {
                let scale = at(scale);
                let (left, top) = (scale.pixels(x), scale.pixels(y));
                let bar = Area {
                    x: left,
                    y: top,
                    width: scale.pixels(x + width) - left,
                    height: scale.pixels(y + height) - top,
                };
                let radius = bar.width.min(bar.height) as f32 * 0.36;
                let boxes = rounded(bar, radius, scale);
                let case = format!("{bar:?} at {}", scale.factor());
                let mut covered = 0.0;
                for area in &boxes {
                    let factor = scale.factor();
                    for x in [area.x, area.x + area.width] {
                        for y in [area.y, area.y + area.height] {
                            let (x, y) = (f64::from(x) * factor, f64::from(y) * factor);
                            assert!(inside(bar, radius.into(), x, y), "{case}: {area:?}");
                        }
                    }
                    covered += f64::from(area.width * area.height) * factor * factor;
                }
                for pair in boxes.windows(2) {
                    assert_eq!(pair[0].y + pair[0].height, pair[1].y, "{case}");
                }
                let radius = f64::from(radius);
                let whole = f64::from(bar.width * bar.height)
                    - (4.0 - std::f64::consts::PI) * radius * radius;
                // At most about one logical pixel all around.
                let edge = 2.0 * f64::from(bar.width + bar.height) * scale.factor();
                assert!(whole - covered <= edge, "{case}: {covered} of {whole}");
            }
        }
    }

    #[test]
    fn at_whole_scales_the_straight_sides_are_blurred_to_the_edge() {
        let bar = Area {
            x: 10,
            y: 20,
            width: 300,
            height: 66,
        };
        let boxes = rounded(bar, 66.0 * 0.36, Scale::ONE);
        let middle = boxes.iter().max_by_key(|area| area.height);
        let expected = Area {
            x: 10,
            y: 20 + 24,
            width: 300,
            height: 66 - 48,
        };
        assert_eq!(middle, Some(&expected));
        let last = boxes.last().map(|area| area.y + area.height);
        assert_eq!((boxes[0].y, last), (20, Some(86)));
    }

    #[test]
    fn nothing_is_left_of_a_bar_smaller_than_a_pixel() {
        let tiny = Area {
            x: 1,
            y: 1,
            width: 1,
            height: 1,
        };
        assert_eq!(rounded(tiny, 0.5, at(2.0)), []);
        assert_eq!(rounded(Area::default(), 0.0, Scale::ONE), []);
    }
}
