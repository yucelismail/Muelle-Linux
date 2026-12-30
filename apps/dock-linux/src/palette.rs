//! The colors of the dock's plate. The numbers are those of `Theme::new` and
//! the lens tables above it in `apps/dock/src/scene.rs`; what only panels use
//! is left out.

use muelle_config::{Appearance, Glass, Look, Material, resolve};

/// Red, green, blue and alpha, not premultiplied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub [u8; 4]);

pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color([r, g, b, a])
}

pub const fn white(alpha: u8) -> Color {
    rgba(255, 255, 255, alpha)
}

/// Places from 0 to 1 and the colors there.
pub type Stops = [(f32, Color)];

/// `LENS_COATING_LIGHT`
const COATING_LIGHT: [(f32, Color); 6] = [
    (0.0, white(108)),
    (0.14, white(26)),
    (0.42, white(0)),
    (0.76, rgba(16, 24, 38, 18)),
    (0.92, white(28)),
    (1.0, white(86)),
];

/// `LENS_COATING_DARK`
const COATING_DARK: [(f32, Color); 6] = [
    (0.0, rgba(235, 245, 255, 72)),
    (0.15, rgba(225, 238, 255, 14)),
    (0.44, rgba(225, 238, 255, 0)),
    (0.76, rgba(0, 4, 12, 34)),
    (0.92, rgba(215, 234, 255, 22)),
    (1.0, rgba(235, 246, 255, 60)),
];

/// `LENS_BEVEL_LIGHT`
const BEVEL_LIGHT: [(f32, Color); 5] = [
    (0.0, white(118)),
    (0.28, white(14)),
    (0.55, rgba(0, 0, 0, 0)),
    (0.80, rgba(12, 20, 34, 24)),
    (1.0, white(84)),
];

/// `LENS_BEVEL_DARK`
const BEVEL_DARK: [(f32, Color); 5] = [
    (0.0, rgba(232, 244, 255, 86)),
    (0.28, rgba(220, 236, 255, 10)),
    (0.55, rgba(0, 0, 0, 0)),
    (0.80, rgba(0, 0, 0, 44)),
    (1.0, rgba(222, 238, 255, 64)),
];

/// What makes liquid glass look like a lens. Both gradients follow the depth
/// of the dock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lens {
    pub coating: &'static Stops,
    /// A second, thicker ring inside the rim.
    pub bevel: &'static Stops,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub tint: Color,
    pub lens: Option<Lens>,
    /// Alpha of the white light at the top, which fades downward; on a lens
    /// from the side that faces the screen.
    pub sheen: u8,
    /// Alpha of the white rim, from the top left corner to the bottom right.
    pub rim: [u8; 4],
    pub separator: Color,
    pub shadow: Color,
    pub indicator: Color,
    /// Around each dot; none in the colors of Windows.
    pub ring: Color,
}

/// The plate of an app's name, and its letters (`label_brush` in
/// `apps/dock/src/gfx.rs`).
pub const fn label(light: bool) -> (Color, Color) {
    if light {
        (rgba(245, 245, 247, 235), rgba(0, 0, 0, 224))
    } else {
        (rgba(33, 33, 36, 219), white(242))
    }
}

/// Of a menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MenuColors {
    pub panel: Palette,
    pub line: Color,
    pub ink: Color,
    /// Under the row that the pointer is on, and its text.
    pub highlight: Color,
    pub on_highlight: Color,
}

/// The panel of `Theme::for_popup_look`, and the rows of `Popup::open` in
/// `apps/dock/src/menu.rs`. `accent` is that of the desktop.
pub fn menu(look: Look, accent: Option<[u8; 3]>) -> MenuColors {
    let own = Palette::new(look);
    let tint = match (look.material, look.light) {
        _ if !look.glass.is_translucent() => own.tint,
        (Material::Standard, true) => rgba(246, 246, 248, 140),
        (Material::Standard, false) => rgba(40, 40, 44, 128),
        (Material::Frosted, true) => rgba(246, 248, 252, 160),
        (Material::Frosted, false) => rgba(38, 42, 50, 148),
        (Material::Clear, _) => rgba(24, 24, 28, 112),
        (Material::LiquidGlass, true) => rgba(246, 250, 255, 124),
        (Material::LiquidGlass, false) => rgba(22, 28, 38, 114),
    };
    let panel = Palette {
        tint,
        // Without a lens it would be a second milky coating.
        sheen: if own.lens.is_some() { own.sheen } else { 0 },
        shadow: rgba(0, 0, 0, 92),
        ..own
    };
    let (line, ink) = if look.light {
        (rgba(0, 0, 0, 28), rgba(0, 0, 0, 224))
    } else {
        (white(32), white(242))
    };
    let accent = accent.unwrap_or(ACCENT);
    let [red, green, blue] = accent;
    MenuColors {
        panel,
        line,
        ink,
        highlight: rgba(red, green, blue, 255),
        // White as on Windows, unless that could not be read.
        on_highlight: if brightness(accent) > 180 {
            rgba(0, 0, 0, 224)
        } else {
            white(255)
        },
    }
}

/// The tile of a group (`Theme::group_style`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileColors {
    pub fill: Color,
    /// Alpha of the white light in two corners.
    pub sheen: u8,
    /// In the same corners, and between them.
    pub rim: (Color, Color),
    /// The place of an icon that is not there.
    pub slot: Color,
    pub ink: Color,
}

pub fn tile(look: Look) -> TileColors {
    let palette = Palette::new(look);
    let pick = |light, dark| if look.light { light } else { dark };
    TileColors {
        fill: palette.tint,
        sheen: palette.sheen,
        rim: (
            white(palette.rim[0]),
            pick(rgba(0, 0, 0, 38), white(palette.rim[2])),
        ),
        slot: pick(rgba(0, 0, 0, 20), white(22)),
        ink: pick(rgba(0, 0, 0, 200), white(230)),
    }
}

/// Of a desktop that tells none.
const ACCENT: [u8; 3] = [10, 132, 255];

/// From 0 to 255, as the eye sees it.
fn brightness([red, green, blue]: [u8; 3]) -> u32 {
    (299 * u32::from(red) + 587 * u32::from(green) + 114 * u32::from(blue)) / 1000
}

/// The dots of open apps, and the thin ring around each: in the accent of the
/// desktop, where Windows has them gray. The glass may be so clear that what
/// is behind it counts more than the theme. So the dot is neither dark nor
/// pale, which shows on dark, and the ring is dark, which shows on light.
/// With high contrast they are in black and white.
pub fn dot(light: bool, high_contrast: bool, accent: Option<[u8; 3]>) -> (Color, Color) {
    if high_contrast {
        let (dark, bright) = (rgba(0, 0, 0, 255), white(255));
        return if light {
            (dark, bright)
        } else {
            (bright, dark)
        };
    }
    let accent = accent.unwrap_or(ACCENT);
    let from = brightness(accent);
    let limit = from.clamp(115, 190);
    let ink: u8 = if from > limit { 0 } else { 255 };
    // How much of the ink it takes to get there.
    let share = from.abs_diff(limit) as f32 / from.abs_diff(u32::from(ink)).max(1) as f32;
    let [red, green, blue] = accent.map(|part| {
        let part = f32::from(part);
        (part + (f32::from(ink) - part) * share).round() as u8
    });
    (rgba(red, green, blue, 255), rgba(0, 0, 0, 130))
}

/// The dot of an app that asks for attention, and the line around it.
pub const fn attention(light: bool) -> (Color, Color) {
    if light {
        (rgba(255, 59, 48, 255), white(245))
    } else {
        (rgba(255, 69, 58, 255), rgba(38, 38, 40, 245))
    }
}

/// What is in the frame around an item that another one would join, and its
/// line (`merge_fill` and `MERGE_ACCENT` in `apps/dock/src/scene`).
pub const fn frame(light: bool) -> (Color, Color) {
    let fill = white(if light { 120 } else { 46 });
    (fill, rgba(80, 150, 255, 230))
}

/// What the dock is drawn for. Unlike on Windows every theme is opaque where
/// nothing blurs what is behind it, and with high contrast.
pub fn look(choice: Appearance, system_light: bool, high_contrast: bool, blur: bool) -> Look {
    let glass = if blur && !high_contrast {
        Glass::Blurred
    } else {
        Glass::Solid
    };
    Look {
        glass,
        ..resolve(choice, system_light, blur)
    }
}

impl Palette {
    pub fn new(look: Look) -> Self {
        let Look {
            material,
            light,
            glass,
        } = look;
        let translucent = glass.is_translucent();
        let pick = |clear, solid| if translucent { clear } else { solid };
        let tint = match (material, light) {
            (Material::Standard, true) => pick(white(46), rgba(226, 226, 228, 255)),
            (Material::Standard, false) => pick(rgba(28, 28, 30, 82), rgba(44, 44, 46, 255)),
            (Material::Frosted, true) => pick(rgba(250, 251, 253, 104), rgba(236, 238, 242, 255)),
            (Material::Frosted, false) => pick(rgba(34, 38, 46, 144), rgba(40, 44, 52, 255)),
            (Material::Clear, _) => pick(white(14), rgba(38, 40, 46, 255)),
            (Material::LiquidGlass, true) => {
                pick(rgba(246, 250, 255, 24), rgba(230, 234, 240, 255))
            }
            (Material::LiquidGlass, false) => pick(rgba(18, 24, 34, 46), rgba(34, 40, 50, 255)),
        };
        let (sheen, rim) = match (material, light) {
            (Material::Standard, _) => (38, [150, 40, 30, 105]),
            (Material::Frosted, true) => (46, [190, 60, 50, 135]),
            (Material::Frosted, false) => (30, [115, 35, 28, 90]),
            (Material::Clear, _) => (56, [235, 80, 60, 190]),
            (Material::LiquidGlass, _) if !translucent => (0, [100, 30, 25, 70]),
            (Material::LiquidGlass, true) => (64, [255, 68, 24, 235]),
            (Material::LiquidGlass, false) => (48, [245, 56, 20, 205]),
        };
        let lens = if light {
            Lens {
                coating: &COATING_LIGHT,
                bevel: &BEVEL_LIGHT,
            }
        } else {
            Lens {
                coating: &COATING_DARK,
                bevel: &BEVEL_DARK,
            }
        };
        let dark_or_light = |dark, bright| if light { bright } else { dark };
        Self {
            tint,
            lens: (material == Material::LiquidGlass && translucent).then_some(lens),
            sheen,
            rim,
            separator: dark_or_light(white(64), rgba(0, 0, 0, 56)),
            shadow: dark_or_light(rgba(0, 0, 0, 96), rgba(0, 0, 0, 56)),
            indicator: dark_or_light(white(215), rgba(0, 0, 0, 170)),
            ring: rgba(0, 0, 0, 0),
        }
    }
}

/// Every material with the colors it comes in: clear glass has only one.
#[cfg(test)]
pub const PAIRS: [(Material, bool); 7] = [
    (Material::Standard, true),
    (Material::Standard, false),
    (Material::Frosted, true),
    (Material::Frosted, false),
    (Material::Clear, false),
    (Material::LiquidGlass, true),
    (Material::LiquidGlass, false),
];

#[cfg(test)]
mod tests {
    use super::*;

    const CHOICES: [Appearance; 6] = [
        Appearance::Auto,
        Appearance::Light,
        Appearance::Dark,
        Appearance::Frosted,
        Appearance::Clear,
        Appearance::LiquidGlass,
    ];

    fn palette((material, light): (Material, bool), glass: Glass) -> Palette {
        Palette::new(Look {
            material,
            light,
            glass,
        })
    }

    #[test]
    fn glass_needs_blur_and_normal_contrast() {
        for choice in CHOICES {
            for light in [false, true] {
                assert_eq!(look(choice, light, false, true).glass, Glass::Blurred);
                for (contrast, blur) in [(false, false), (true, false), (true, true)] {
                    let look = look(choice, light, contrast, blur);
                    assert_eq!(look.glass, Glass::Solid, "{choice:?}");
                    assert_eq!(Palette::new(look).tint.0[3], 255, "{choice:?}");
                }
            }
        }
    }

    #[test]
    fn the_users_choice_wins_over_the_desktop() {
        for (choice, on_dark, on_light) in [
            (Appearance::Auto, false, true),
            (Appearance::Light, true, true),
            (Appearance::Dark, false, false),
            (Appearance::Frosted, false, true),
            (Appearance::Clear, false, false),
            (Appearance::LiquidGlass, false, true),
        ] {
            for blur in [false, true] {
                assert_eq!(look(choice, false, false, blur).light, on_dark);
                assert_eq!(look(choice, true, false, blur).light, on_light);
            }
        }
    }

    /// The table of Windows, once more: a changed number must be on purpose.
    #[test]
    fn every_pair_has_the_colors_of_windows() {
        type Row = ([u8; 4], [u8; 4], u8, [u8; 4]);
        let rows: [Row; 7] = [
            (
                [255, 255, 255, 46],
                [226, 226, 228, 255],
                38,
                [150, 40, 30, 105],
            ),
            ([28, 28, 30, 82], [44, 44, 46, 255], 38, [150, 40, 30, 105]),
            (
                [250, 251, 253, 104],
                [236, 238, 242, 255],
                46,
                [190, 60, 50, 135],
            ),
            ([34, 38, 46, 144], [40, 44, 52, 255], 30, [115, 35, 28, 90]),
            (
                [255, 255, 255, 14],
                [38, 40, 46, 255],
                56,
                [235, 80, 60, 190],
            ),
            (
                [246, 250, 255, 24],
                [230, 234, 240, 255],
                64,
                [255, 68, 24, 235],
            ),
            ([18, 24, 34, 46], [34, 40, 50, 255], 48, [245, 56, 20, 205]),
        ];
        for (pair, (clear, solid, sheen, rim)) in PAIRS.into_iter().zip(rows) {
            let liquid = pair.0 == Material::LiquidGlass;
            let glass = palette(pair, Glass::Blurred);
            assert_eq!(glass.tint, Color(clear), "{pair:?}");
            assert_eq!((glass.sheen, glass.rim), (sheen, rim), "{pair:?}");
            assert_eq!(glass.lens.is_some(), liquid, "{pair:?}");
            let flat = palette(pair, Glass::Solid);
            assert_eq!(flat.tint, Color(solid), "{pair:?}");
            let expected = if liquid {
                (0, [100, 30, 25, 70])
            } else {
                (sheen, rim)
            };
            assert_eq!((flat.sheen, flat.rim), expected, "{pair:?}");
            assert_eq!(flat.lens, None, "{pair:?}");
            for palette in [glass, flat] {
                let rest = [palette.separator, palette.shadow, palette.indicator];
                let expected = if pair.1 {
                    [rgba(0, 0, 0, 56), rgba(0, 0, 0, 56), rgba(0, 0, 0, 170)]
                } else {
                    [white(64), rgba(0, 0, 0, 96), white(215)]
                };
                assert_eq!(rest, expected, "{pair:?}");
            }
        }
    }

    #[test]
    fn the_dots_have_the_accent_and_stand_out() {
        // As it is, unless it is dark or pale.
        let breeze = [61, 174, 233];
        for light in [true, false] {
            let (dot, _) = dot(light, false, Some(breeze));
            assert_eq!(dot, rgba(61, 174, 233, 255));
        }
        for accent in [None, Some([0; 3]), Some([255; 3]), Some([200, 0, 0])] {
            let (Color([red, green, blue, alpha]), ring) = dot(true, false, accent);
            assert_eq!(alpha, 255);
            let seen = brightness([red, green, blue]);
            assert!((114..=191).contains(&seen), "{accent:?}: {seen}");
            assert_eq!(ring, rgba(0, 0, 0, 130));
        }
        let (dark, bright) = (rgba(0, 0, 0, 255), white(255));
        assert_eq!(dot(true, true, Some(breeze)), (dark, bright));
        assert_eq!(dot(false, true, Some(breeze)), (bright, dark));
    }

    #[test]
    fn the_lens_follows_the_light() {
        let lens = |light| palette((Material::LiquidGlass, light), Glass::Blurred).lens;
        let first = |lens: Option<Lens>| lens.map(|lens| (lens.coating[0].1, lens.bevel[0].1));
        assert_eq!(first(lens(true)), Some((white(108), white(118))));
        let dark = (rgba(235, 245, 255, 72), rgba(232, 244, 255, 86));
        assert_eq!(first(lens(false)), Some(dark));
    }
}
