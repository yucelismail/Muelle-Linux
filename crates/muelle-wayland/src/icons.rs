//! Tells KWin where the icon of each window is, for the animation of
//! minimizing. KWin does not look at outputs: of all surfaces with a place for
//! a window it takes the one whose corner is nearest to the window's corner
//! (6.6, seen in spikes), which may be a dock on the next output. So a dock on
//! the window's own output is the only one that tells.

use std::{collections::HashMap, hash::Hash};

use crate::{canvas::Area, press::Key};

/// A dock as it was last drawn.
pub(crate) struct Teller<'a, S> {
    pub surface: S,
    /// The connector name of its output, if known.
    pub output: Option<String>,
    /// Its items and where they are on the surface, magnified or not. `None`
    /// while they are about to change: then it keeps what it has told of the
    /// windows that it still has.
    pub icons: Option<Vec<(&'a Key, Area)>>,
}

/// What KWin has been told.
#[derive(Debug)]
pub(crate) struct Told<W, S>(HashMap<(W, S), Area>);

impl<W, S> Default for Told<W, S> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<W: Copy + Eq + Hash, S: Clone + Eq + Hash> Told<W, S> {
    /// The places to tell. `windows_in` names each window that has an item in
    /// the dock on an output, with the key of that item, and `is_on` is whether
    /// a window is on an output.
    pub fn places(
        &self,
        docks: &[Teller<'_, S>],
        windows_in: impl Fn(Option<&str>, &mut dyn FnMut(&str, W)),
        is_on: impl Fn(W, &str) -> bool,
    ) -> HashMap<(W, S), Area> {
        let is_near = |window, dock: &Teller<'_, S>| {
            let output = dock.output.as_deref();
            output.is_some_and(|output| is_on(window, output))
        };
        let mut all: HashMap<W, Vec<(S, bool, Area)>> = HashMap::new();
        for dock in docks {
            let mut add = |window, area| {
                let place = (dock.surface.clone(), is_near(window, dock), area);
                all.entry(window).or_default().push(place);
            };
            let icons = dock.icons.as_ref().map(|icons| {
                let icons = icons.iter().map(|&(key, area)| (&**key, area));
                icons.collect::<HashMap<&str, Area>>()
            });
            windows_in(dock.output.as_deref(), &mut |key, window| {
                let area = match &icons {
                    Some(icons) => icons.get(key),
                    None => self.0.get(&(window, dock.surface.clone())),
                };
                if let Some(&area) = area {
                    add(window, area);
                }
            });
        }
        let mut chosen = HashMap::new();
        for (window, places) in all {
            let any_near = places.iter().any(|(_, near, _)| *near);
            for (surface, near, area) in places {
                if near || !any_near {
                    chosen.insert((window, surface), area);
                }
            }
        }
        chosen
    }

    /// What KWin knows of a window and a surface.
    pub fn get(&self, window: W, surface: &S) -> Option<Area> {
        self.0.get(&(window, surface.clone())).copied()
    }

    /// Takes the places there are now. Returns those that are not what KWin
    /// knows; `None` is for one that is no more.
    pub fn update(&mut self, places: HashMap<(W, S), Area>) -> Vec<(W, S, Option<Area>)> {
        let gone = self.0.keys().filter(|key| !places.contains_key(key));
        let mut changes: Vec<_> = gone
            .map(|(window, surface)| (*window, surface.clone(), None))
            .collect();
        for (key, &area) in &places {
            if self.0.get(key) != Some(&area) {
                changes.push((key.0, key.1.clone(), Some(area)));
            }
        }
        self.0 = places;
        changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn area(x: u32) -> Area {
        Area {
            x,
            y: 5,
            width: 48,
            height: 48,
        }
    }

    fn dock<'a>(surface: u32, output: &str, icons: &[(&'a Key, u32)]) -> Teller<'a, u32> {
        Teller {
            surface,
            output: (!output.is_empty()).then(|| output.to_owned()),
            icons: Some(icons.iter().map(|&(key, x)| (key, area(x))).collect()),
        }
    }

    /// Windows 1 and 2 are of `a`, on the outputs `A` and `B`; 3 is of `b`, on
    /// `C`; 4 is of `b`, on none that is known.
    fn all(docks: &[Teller<'_, u32>]) -> Vec<(u32, u32, u32)> {
        let windows_in = |_: Option<&str>, tell: &mut dyn FnMut(&str, u32)| {
            for (key, window) in [("a", 1), ("a", 2), ("b", 3), ("b", 4)] {
                tell(key, window);
            }
        };
        let is_on =
            |window, output: &str| matches!((window, output), (1, "A") | (2, "B") | (3, "C"));
        let places = Told::default().places(docks, windows_in, is_on);
        let mut places: Vec<_> = places
            .iter()
            .map(|(key, area)| (key.0, key.1, area.x))
            .collect();
        places.sort_unstable();
        places
    }

    #[test]
    fn the_dock_on_the_output_of_a_window_is_the_only_one_that_tells() {
        let (a, b) = (&Key::from("a"), &Key::from("b"));
        let docks = [
            dock(10, "A", &[(a, 0), (b, 60)]),
            dock(20, "B", &[(b, 1), (a, 61)]),
        ];
        // No dock is where 3 and 4 are: both tell.
        let expected = [
            (1, 10, 0),
            (2, 20, 61),
            (3, 10, 60),
            (3, 20, 1),
            (4, 10, 60),
            (4, 20, 1),
        ];
        assert_eq!(all(&docks), expected);
        // A single dock tells for every output, also when it knows none.
        let expected = [(1, 10, 0), (2, 10, 0)];
        assert_eq!(all(&[dock(10, "A", &[(a, 0)])]), expected);
        assert_eq!(all(&[dock(10, "", &[(a, 0)])]), expected);
    }

    #[test]
    fn a_window_on_two_outputs_has_a_place_on_both() {
        let a = &Key::from("a");
        let docks = [
            dock(10, "A", &[(a, 0)]),
            dock(20, "B", &[(a, 7)]),
            // Nobody knows where this one is.
            dock(30, "", &[(a, 9)]),
        ];
        let places = Told::default().places(&docks, |_, tell| tell("a", 1), |_, _| true);
        let expected = HashMap::from([((1, 10), area(0)), ((1, 20), area(7))]);
        assert_eq!(places, expected);
    }

    #[test]
    fn a_dock_without_the_app_does_not_silence_the_others() {
        let a = &Key::from("a");
        let docks = [dock(10, "A", &[]), dock(20, "B", &[(a, 7)])];
        assert_eq!(all(&docks), [(1, 20, 7), (2, 20, 7)]);
    }

    #[test]
    fn each_dock_asks_for_the_windows_on_its_output() {
        let a = &Key::from("a");
        let docks = [dock(10, "A", &[(a, 0)]), dock(20, "", &[(a, 7)])];
        let windows_in = |output: Option<&str>, tell: &mut dyn FnMut(&str, u32)| {
            tell("a", if output == Some("A") { 1 } else { 2 });
        };
        let places = Told::default().places(&docks, windows_in, |_, _| false);
        assert_eq!(
            places,
            HashMap::from([((1, 10), area(0)), ((2, 20), area(7))])
        );
    }

    #[test]
    fn a_dock_that_changes_keeps_its_places_and_silences_no_other() {
        let a = &Key::from("a");
        // Window 1 is on `A`, 2 and 4 on `B`, 3 on `A` and not told of yet.
        let is_on = |window, output: &str| (window % 2 == 1) == (output == "A");
        let mut told = Told::default();
        told.update(HashMap::from([((1, 10), area(0)), ((2, 20), area(7))]));
        let changing = Teller {
            icons: None,
            ..dock(10, "A", &[])
        };
        let docks = [changing, dock(20, "B", &[(a, 9)])];
        let all = |_: Option<&str>, tell: &mut dyn FnMut(&str, u32)| {
            (1..=4).for_each(|window| tell("a", window));
        };
        let places = told.places(&docks, all, is_on);
        let expected = [
            ((1, 10), area(0)),
            ((2, 20), area(9)),
            ((3, 20), area(9)),
            ((4, 20), area(9)),
        ];
        assert_eq!(places, HashMap::from(expected));
        // Window 1 goes to `B` meanwhile.
        let places = told.places(&docks, |_, tell| tell("a", 1), |_, output| output == "B");
        assert_eq!(places.get(&(1, 20)), Some(&area(9)));
        assert_eq!(places.get(&(1, 10)), None);
        // Or it closes, or goes to another desktop.
        let places = told.places(&docks, |_, tell| tell("a", 2), is_on);
        assert_eq!(places, HashMap::from([((2, 20), area(9))]));
    }

    #[test]
    fn only_what_is_new_is_told() {
        let mut told = Told::default();
        let mut update = |places: &[((u32, u32), Area)]| {
            let mut changes = told.update(places.iter().copied().collect());
            changes.sort_unstable_by_key(|&(window, surface, _)| (window, surface));
            changes
        };
        let (one, two) = (((1, 10), area(0)), ((2, 10), area(60)));
        let expected = [(1, 10, Some(area(0))), (2, 10, Some(area(60)))];
        assert_eq!(update(&[one, two]), expected);
        assert_eq!(update(&[two, one]), []);
        // One moves, one goes to another dock.
        let changes = update(&[((1, 10), area(3)), ((2, 20), area(60))]);
        let expected = [
            (1, 10, Some(area(3))),
            (2, 10, None),
            (2, 20, Some(area(60))),
        ];
        assert_eq!(changes, expected);
        assert_eq!(update(&[]), [(1, 10, None), (2, 20, None)]);
        assert_eq!(update(&[]), []);
        // Told again after it was taken back.
        assert_eq!(update(&[one]), [(1, 10, Some(area(0)))]);
    }
}
