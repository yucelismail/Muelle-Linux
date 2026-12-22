//! What the desktop's settings say about colors and icons. No D-Bus calls
//! here, only the meaning of the portal's answer.

use std::collections::HashMap;

use zbus::zvariant::{OwnedValue, Value};

/// The portal's answer: values by namespace and key.
pub type Settings = HashMap<String, HashMap<String, OwnedValue>>;

pub(crate) const APPEARANCE: &str = "org.freedesktop.appearance";
/// Where the name of the icon theme may be, the first one that has it wins:
/// Plasma's own setting, then the one of GNOME and GTK. The portal's standard
/// namespace has none.
pub(crate) const ICON_THEMES: [(&str, &str); 2] = [
    ("org.kde.kdeglobals.Icons", "Theme"),
    ("org.gnome.desktop.interface", "icon-theme"),
];

/// The longest name that a folder can have.
const LONGEST_NAME: usize = 255;

/// Every field has its default when the desktop says nothing, or nothing that
/// makes sense.
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    /// Dark without a preference, as on Windows.
    pub light: bool,
    /// Red, green and blue from 0 to 1.
    pub accent: Option<[f64; 3]>,
    pub high_contrast: bool,
    /// As the desktop spells it; not checked to be a safe file name.
    pub icon_theme: String,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            light: false,
            accent: None,
            high_contrast: false,
            icon_theme: "hicolor".to_owned(),
        }
    }
}

impl Theme {
    #[must_use]
    pub fn read(settings: &Settings) -> Self {
        let value = |namespace: &str, key: &str| -> Option<&Value<'_>> {
            settings.get(namespace)?.get(key).map(|value| &**value)
        };
        let is =
            |key, wanted| matches!(value(APPEARANCE, key), Some(Value::U32(got)) if *got == wanted);
        let icon_theme =
            ICON_THEMES
                .iter()
                .find_map(|(namespace, key)| match value(namespace, key) {
                    Some(Value::Str(name)) if (1..=LONGEST_NAME).contains(&name.len()) => {
                        Some(name.to_string())
                    }
                    _ => None,
                });
        let default = Self::default();
        Self {
            light: is("color-scheme", 2),
            accent: value(APPEARANCE, "accent-color").and_then(color),
            high_contrast: is("contrast", 1),
            icon_theme: icon_theme.unwrap_or(default.icon_theme),
        }
    }
}

/// Values outside 0 to 1 are how the portal says that there is no color.
fn color(value: &Value<'_>) -> Option<[f64; 3]> {
    let Value::Structure(parts) = value else {
        return None;
    };
    let [Value::F64(red), Value::F64(green), Value::F64(blue)] = parts.fields() else {
        return None;
    };
    let color = [*red, *green, *blue];
    // Not a number is in no range.
    color
        .iter()
        .all(|part| (0.0..=1.0).contains(part))
        .then_some(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KDE: (&str, &str) = ICON_THEMES[0];
    const GTK: (&str, &str) = ICON_THEMES[1];

    fn theme<const N: usize>(entries: [(&str, &str, Value<'_>); N]) -> Theme {
        let mut settings = Settings::new();
        for (namespace, key, value) in entries {
            if let Ok(value) = value.try_into_owned() {
                settings
                    .entry(namespace.to_owned())
                    .or_default()
                    .insert(key.to_owned(), value);
            }
        }
        Theme::read(&settings)
    }

    fn appearance(key: &str, value: Value<'_>) -> Theme {
        theme([(APPEARANCE, key, value)])
    }

    #[test]
    fn nothing_known_is_the_default() {
        assert_eq!(theme([]), Theme::default());
        assert!(!Theme::default().light);
        assert_eq!(Theme::default().icon_theme, "hicolor");
    }

    #[test]
    fn everything_is_read() {
        let read = theme([
            (APPEARANCE, "color-scheme", 2_u32.into()),
            (APPEARANCE, "accent-color", (0.0, 0.5, 1.0).into()),
            (APPEARANCE, "contrast", 1_u32.into()),
            (KDE.0, KDE.1, "breeze".into()),
        ]);
        let expected = Theme {
            light: true,
            accent: Some([0.0, 0.5, 1.0]),
            high_contrast: true,
            icon_theme: "breeze".to_owned(),
        };
        assert_eq!(read, expected);
    }

    #[test]
    fn only_the_light_scheme_is_light() {
        for (value, light) in [(0_u32, false), (1, false), (2, true), (3, false)] {
            assert_eq!(appearance("color-scheme", value.into()).light, light);
        }
        for wrong in [Value::from(2_i32), Value::from("2"), Value::from(true)] {
            assert_eq!(appearance("color-scheme", wrong), Theme::default());
        }
    }

    #[test]
    fn only_one_is_high_contrast() {
        for (value, high) in [(0_u32, false), (1, true), (2, false)] {
            assert_eq!(appearance("contrast", value.into()).high_contrast, high);
        }
        assert_eq!(appearance("contrast", true.into()), Theme::default());
    }

    #[test]
    fn colors_that_make_no_sense_are_left_out() {
        let accent = |value| appearance("accent-color", value).accent;
        assert_eq!(accent((1.0, 1.0, 1.0).into()), Some([1.0; 3]));
        for wrong in [-0.1, 1.1, f64::NAN, f64::INFINITY] {
            assert_eq!(accent((wrong, 0.5, 0.5).into()), None);
            assert_eq!(accent((0.5, 0.5, wrong).into()), None);
        }
        assert_eq!(accent((0.5, 0.5).into()), None);
        assert_eq!(accent((0.5, 0.5, 0.5, 0.5).into()), None);
        assert_eq!(accent((1_u32, 0_u32, 0_u32).into()), None);
        assert_eq!(accent("#ff0000".into()), None);
    }

    #[test]
    fn a_wrong_value_leaves_the_others() {
        let read = theme([
            (APPEARANCE, "color-scheme", 2_u32.into()),
            (APPEARANCE, "accent-color", "red".into()),
            (GTK.0, GTK.1, 7_u32.into()),
        ]);
        let expected = Theme {
            light: true,
            ..Theme::default()
        };
        assert_eq!(read, expected);
    }

    #[test]
    fn the_icon_theme_of_plasma_comes_first() {
        let icons = |kde: Value<'_>, gtk: Value<'_>| {
            theme([(KDE.0, KDE.1, kde), (GTK.0, GTK.1, gtk)]).icon_theme
        };
        assert_eq!(icons("breeze".into(), "Yaru".into()), "breeze");
        assert_eq!(icons("".into(), "Yaru".into()), "Yaru");
        assert_eq!(icons(1_u32.into(), "Yaru".into()), "Yaru");
        assert_eq!(icons("".into(), "".into()), "hicolor");
        let long = "x".repeat(LONGEST_NAME);
        assert_eq!(icons(long.as_str().into(), "Yaru".into()), long);
        let longer = long + "x";
        assert_eq!(icons(longer.as_str().into(), "Yaru".into()), "Yaru");
        assert_eq!(theme([(GTK.0, GTK.1, "Yaru".into())]).icon_theme, "Yaru");
    }
}
