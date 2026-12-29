//! Whether windows are where a dock is: the rules of the Windows dock
//! (`apps/dock/src/app/visibility.rs`). Only logic.

/// A box in the coordinates that the outputs share.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Spot {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Spot {
    pub fn middle(self) -> (i32, i32) {
        (
            self.x.saturating_add(self.width / 2),
            self.y.saturating_add(self.height / 2),
        )
    }

    /// It has a size: some compositors tell the place of a new window before
    /// that.
    pub const fn is_known(self) -> bool {
        self.width > 0 && self.height > 0
    }

    /// Whether the two have any place in common.
    fn meets(self, other: Self) -> bool {
        let along = |from: i32, length: i32, other: i32, others: i32| {
            let (from, other) = (i64::from(from), i64::from(other));
            length > 0
                && others > 0
                && from < other + i64::from(others)
                && other < from + i64::from(length)
        };
        along(self.x, self.width, other.x, other.width)
            && along(self.y, self.height, other.y, other.height)
    }
}

/// What the user works in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Front {
    /// The window of an app, and where it is if the compositor tells.
    App(Option<Spot>),
    /// Something that comes and goes over the app: a menu of the panel.
    Other,
    /// No window: the desktop. KWin does not tell of that nor of panels.
    Desktop,
}

/// Whether the dock at `bar` on `output` is to stay away. `shown` are the
/// windows that can be seen. `None` where that cannot be said: a dock then
/// stays as it was.
pub(crate) fn covers(
    front: Front,
    shown: impl IntoIterator<Item = Spot>,
    place: Option<(Spot, Spot)>,
) -> Option<bool> {
    Some(match (front, place) {
        // Sway and Hyprland do not tell places. A dock that keeps nothing free
        // would lie on their tiled windows, on every output.
        (Front::App(None), _) => true,
        (Front::Other, _) | (_, None) => return None,
        // On another output the user works there.
        (Front::App(Some(spot)), Some((output, bar))) => !spot.meets(output) || spot.meets(bar),
        (Front::Desktop, Some((_, bar))) => shown.into_iter().any(|spot| spot.meets(bar)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn spot(x: i32, y: i32, width: i32, height: i32) -> Spot {
        Spot {
            x,
            y,
            width,
            height,
        }
    }

    const PLACE: Option<(Spot, Spot)> = Some((spot(0, 0, 1280, 720), spot(547, 646, 186, 66)));

    #[test]
    fn the_app_in_front_decides() {
        let app = |at| covers(Front::App(Some(at)), [spot(0, 0, 1280, 720)], PLACE) == Some(true);
        assert!(!app(spot(10, 10, 300, 300)));
        assert!(app(spot(0, 0, 1280, 720)));
        // To the pixel.
        assert!(!app(spot(500, 546, 300, 100)));
        assert!(app(spot(500, 547, 300, 100)));
        assert!(!app(spot(247, 600, 300, 100)));
        // On the next output, and on both.
        assert!(app(spot(1280, 0, 300, 300)));
        assert!(!app(spot(1200, 0, 300, 300)));
        assert_eq!(covers(Front::App(None), [], PLACE), Some(true));
        assert_eq!(covers(Front::App(None), [], None), Some(true));
        let front = Front::App(Some(spot(0, 0, 1280, 720)));
        assert_eq!(covers(front, [], None), None);
    }

    #[test]
    fn on_the_desktop_any_window_that_is_seen_does() {
        let desktop =
            |shown: &[Spot]| covers(Front::Desktop, shown.iter().copied(), PLACE) == Some(true);
        assert!(!desktop(&[]));
        assert!(!desktop(&[
            spot(10, 10, 300, 300),
            spot(1280, 0, 1280, 720)
        ]));
        assert!(desktop(&[spot(10, 10, 300, 300), spot(0, 0, 1280, 720)]));
    }

    #[test]
    fn what_comes_over_the_app_changes_nothing() {
        assert_eq!(covers(Front::Other, [spot(0, 0, 1280, 720)], PLACE), None);
    }
}
