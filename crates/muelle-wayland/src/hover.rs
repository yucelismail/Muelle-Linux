//! Whether the pointer is on a dock, and how far magnification has come. Only
//! logic: the shell says where the pointer is and when a frame is drawn.
//!
//! Where the pointer is decides, not only what the compositor says about
//! entering and leaving: the dock changes its input region while the pointer
//! rests, and it is not known when each compositor looks at that again.

use muelle_core::spring::Spring;

/// Speed of magnification entry and exit, about 200 ms (`HOVER_OMEGA` of
/// `apps/dock/src/app.rs`, as the two distances below).
const OMEGA: f32 = 28.0;
/// The effect starts at the first distance from the bar and ends at the
/// second.
pub(crate) const ENTER_HALO: f32 = 5.0;
pub(crate) const LEAVE_HALO: f32 = 15.0;

/// The resting bar, and how far the largest one goes beyond it. In logical
/// pixels and the coordinates of `muelle_core::frame`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Reach {
    pub length: f32,
    /// At each end.
    pub side: f32,
    /// Of the icon under the pointer, away from the screen's edge.
    pub rise: f32,
}

/// What a frame shows of magnification.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Pose {
    /// Along the resting bar, from its start.
    pub cursor: f32,
    /// From 0 at rest to 1.
    pub amount: f32,
}

impl Pose {
    pub const REST: Self = Self {
        cursor: 0.0,
        amount: 0.0,
    };
}

#[derive(Debug)]
pub(crate) struct Hover {
    /// The pointer that is on the dock. With several, the last that entered.
    by: Option<u32>,
    /// Pointers on the surface, but not on the dock: its input region is
    /// larger than the zone in which the effect starts.
    beside: Vec<u32>,
    cursor: f32,
    /// Where the pointer was last on the dock, from the bar's inner side.
    across: f32,
    amount: Spring,
}

impl Default for Hover {
    fn default() -> Self {
        Self {
            by: None,
            beside: Vec::new(),
            cursor: 0.0,
            across: 0.0,
            amount: Spring::at(0.0, OMEGA),
        }
    }
}

impl Hover {
    /// A pointer is at `(along, across)` of the resting bar. `entered` is for
    /// the compositor's word that it has just come.
    pub fn moved(&mut self, pointer: u32, entered: bool, at: (f32, f32), reach: Reach) {
        let (along, across) = at;
        let within = |side: f32, inward: f32| {
            across >= -inward && along >= -side && along < reach.length + side
        };
        if self.by == Some(pointer) {
            // The icons carry the boundary with them as they grow.
            let rise = reach.rise * self.amount.value;
            if !within(reach.side + LEAVE_HALO, rise + LEAVE_HALO) {
                self.left(pointer);
                self.beside.push(pointer);
                return;
            }
        } else {
            let beside = self.beside.iter().position(|&other| other == pointer);
            if !within(ENTER_HALO, ENTER_HALO) {
                if beside.is_none() {
                    self.beside.push(pointer);
                }
                return;
            }
            // Coming from beside the dock is entering it, too.
            let came = beside.map(|index| self.beside.swap_remove(index)).is_some();
            if self.by.is_some() && !entered && !came {
                return;
            }
        }
        self.by = Some(pointer);
        self.cursor = along;
        self.across = across;
        // Where nothing grows, only the place counts.
        self.amount.target = if reach.rise > 0.0 { 1.0 } else { 0.0 };
    }

    /// The same for a pointer that drags something: another zone counts for it,
    /// whether it is in that knows the caller.
    pub fn dragged(&mut self, pointer: u32, inside: bool, at: (f32, f32), reach: Reach) {
        if !inside {
            if self.by == Some(pointer) {
                self.left(pointer);
            }
            if !self.beside.contains(&pointer) {
                self.beside.push(pointer);
            }
            return;
        }
        self.beside.retain(|&other| other != pointer);
        self.by = Some(pointer);
        (self.cursor, self.across) = at;
        self.amount.target = if reach.rise > 0.0 { 1.0 } else { 0.0 };
    }

    /// The bar is another one, which starts this much earlier and is this much
    /// thicker, while the pointer stays where it is on the screen.
    pub fn refit(&mut self, (earlier, thicker): (f32, f32), after: &Reach) {
        // Also after it has left: magnification fades around that place.
        self.cursor += earlier;
        self.across += thicker;
        let Some(pointer) = self.by else {
            return;
        };
        let side = after.side + LEAVE_HALO;
        let inward = after.rise * self.amount.value + LEAVE_HALO;
        let along = self.cursor >= -side && self.cursor < after.length + side;
        if !along || self.across < -inward {
            self.left(pointer);
            self.beside.push(pointer);
        } else {
            self.amount.target = if after.rise > 0.0 { 1.0 } else { 0.0 };
        }
    }

    /// A pointer has left the surface, or is gone altogether.
    pub fn left(&mut self, pointer: u32) {
        self.beside.retain(|&other| other != pointer);
        if self.by == Some(pointer) {
            self.by = None;
            self.amount.target = 0.0;
        }
    }

    /// Where the pointer is along the resting bar, while it is on the dock.
    pub fn along(&self) -> Option<f32> {
        self.by.map(|_| self.cursor)
    }

    /// The same with that pointer.
    pub fn by(&self) -> Option<(u32, f32)> {
        self.by.map(|pointer| (pointer, self.cursor))
    }

    pub const fn is_inside(&self) -> bool {
        self.by.is_some()
    }

    pub fn step(&mut self, seconds: f32) {
        self.amount.step(seconds);
    }

    /// Whether time alone changes the pose.
    pub fn is_moving(&self) -> bool {
        !self.amount.is_settled()
    }

    /// The pose it ends in if the pointer stays.
    pub fn goal(&self) -> Pose {
        if self.amount.target == 0.0 {
            return Pose::REST;
        }
        Pose {
            cursor: self.cursor,
            amount: self.amount.target,
        }
    }

    pub fn pose(&self) -> Pose {
        if self.amount.value == 0.0 {
            // Wherever the pointer was, this is the same picture.
            return Pose::REST;
        }
        Pose {
            cursor: self.cursor,
            amount: self.amount.value,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REACH: Reach = Reach {
        length: 700.0,
        side: 55.0,
        rise: 29.0,
    };
    const FRAME: f32 = 1.0 / 60.0;

    fn settled(hover: &mut Hover) {
        for _ in 0..120 {
            hover.step(FRAME);
        }
        assert!(!hover.is_moving());
    }

    #[test]
    fn the_goal_is_there_before_the_pose() {
        let mut hover = Hover::default();
        assert_eq!(hover.goal(), Pose::REST);
        hover.moved(1, true, (50.0, 10.0), REACH);
        let goal = hover.goal();
        assert_ne!(hover.pose(), goal);
        settled(&mut hover);
        assert_eq!(hover.pose(), goal);
        hover.left(1);
        assert_eq!(hover.goal(), Pose::REST);
    }

    #[test]
    fn it_starts_within_five_pixels_of_the_bar() {
        let starts = |along, across| {
            let mut hover = Hover::default();
            hover.moved(1, true, (along, across), REACH);
            assert_eq!(hover.is_moving(), hover.is_inside());
            hover.is_inside()
        };
        assert!(starts(300.0, 30.0));
        assert!(starts(-5.0, 30.0) && !starts(-5.1, 30.0));
        assert!(starts(704.9, 30.0) && !starts(705.0, 30.0));
        assert!(starts(300.0, -5.0) && !starts(300.0, -5.1));
        // Down to the edge of the screen, wherever that is.
        assert!(starts(300.0, 500.0));
    }

    #[test]
    fn it_ends_fifteen_pixels_beyond_what_has_grown() {
        let stays = |amount: bool, along, across| {
            let mut hover = Hover::default();
            hover.moved(1, true, (300.0, 30.0), REACH);
            if amount {
                settled(&mut hover);
            }
            hover.moved(1, false, (along, across), REACH);
            hover.is_inside()
        };
        // Nothing has risen yet.
        assert!(stays(false, 300.0, -15.0) && !stays(false, 300.0, -15.1));
        assert!(stays(true, 300.0, -44.0) && !stays(true, 300.0, -44.1));
        assert!(stays(true, -70.0, 30.0) && !stays(true, -70.1, 30.0));
        assert!(stays(true, 769.9, 30.0) && !stays(true, 770.0, 30.0));
    }

    #[test]
    fn after_leaving_everything_is_as_before() {
        let mut hover = Hover::default();
        assert_eq!(hover.pose(), Pose::REST);
        hover.moved(1, true, (300.0, 30.0), REACH);
        settled(&mut hover);
        let grown = Pose {
            cursor: 300.0,
            amount: 1.0,
        };
        assert_eq!(hover.pose(), grown);
        // Outside the zone in which it starts, but not yet out.
        hover.moved(1, false, (310.0, -20.0), REACH);
        assert_eq!(hover.pose().cursor, 310.0);
        hover.left(1);
        hover.step(FRAME);
        // It shrinks around the place that the pointer left.
        assert_eq!(hover.pose().cursor, 310.0);
        assert!(hover.is_moving() && hover.pose().amount < 1.0);
        // Still on the surface, but no longer on the dock.
        hover.moved(1, false, (320.0, -20.0), REACH);
        assert!(!hover.is_inside());
        settled(&mut hover);
        assert_eq!(hover.pose(), Pose::REST);
    }

    #[test]
    fn without_magnification_only_the_place_is_known() {
        let still = Reach {
            side: 0.0,
            rise: 0.0,
            ..REACH
        };
        let mut hover = Hover::default();
        assert_eq!(hover.along(), None);
        hover.moved(1, true, (300.0, 30.0), still);
        assert_eq!(hover.along(), Some(300.0));
        assert!(!hover.is_moving());
        assert_eq!(hover.pose(), Pose::REST);
        hover.left(1);
        assert_eq!(hover.along(), None);
        assert!(!hover.is_moving());
    }

    #[test]
    fn the_last_pointer_that_entered_counts() {
        let mut hover = Hover::default();
        hover.moved(1, true, (100.0, 30.0), REACH);
        hover.moved(2, true, (600.0, 30.0), REACH);
        hover.moved(1, false, (110.0, 30.0), REACH);
        hover.left(1);
        hover.step(FRAME);
        assert_eq!((hover.by, hover.pose().cursor), (Some(2), 600.0));
        hover.left(2);
        assert!(!hover.is_inside());
        // The other one never left.
        hover.moved(1, false, (120.0, 30.0), REACH);
        assert_eq!(hover.by, Some(1));
    }

    #[test]
    fn a_resting_pointer_keeps_its_place_on_the_screen() {
        let shorter = Reach {
            length: 500.0,
            ..REACH
        };
        let mut hover = Hover::default();
        hover.moved(1, true, (300.0, 30.0), REACH);
        hover.refit((-100.0, 0.0), &shorter);
        assert_eq!(hover.along(), Some(200.0));
        hover.refit((100.0, 0.0), &REACH);
        assert_eq!(hover.along(), Some(300.0));
        // The end of the bar has gone from under it.
        hover.moved(1, false, (20.0, 30.0), REACH);
        hover.refit((-100.0, 0.0), &shorter);
        assert_eq!(hover.along(), None);
        // It is still on the surface, and may come back.
        hover.moved(1, false, (10.0, 30.0), shorter);
        assert_eq!(hover.along(), Some(10.0));
    }

    #[test]
    fn a_thinner_bar_leaves_the_pointer_behind() {
        let after = |across, thicker| {
            let mut hover = Hover::default();
            hover.moved(1, true, (300.0, 30.0), REACH);
            settled(&mut hover);
            hover.moved(1, false, (300.0, across), REACH);
            let small = Reach {
                rise: 15.0,
                ..REACH
            };
            hover.refit((0.0, thicker), &small);
            hover.is_inside()
        };
        assert!(after(-25.0, 0.0));
        assert!(!after(-25.0, -27.0));
        assert!(after(-3.0, -27.0) && !after(-3.1, -27.0));
    }

    #[test]
    fn a_pointer_that_comes_from_beside_the_dock_enters_it() {
        let mut hover = Hover::default();
        hover.moved(1, true, (100.0, 30.0), REACH);
        // Onto the surface, which is larger while the first is there.
        hover.moved(2, true, (600.0, -30.0), REACH);
        hover.moved(2, false, (600.0, -20.0), REACH);
        assert_eq!(hover.by, Some(1));
        hover.moved(2, false, (600.0, 30.0), REACH);
        assert_eq!((hover.by, hover.cursor), (Some(2), 600.0));
        // The first is still on the dock, and has to come again.
        hover.moved(1, false, (110.0, 30.0), REACH);
        assert_eq!(hover.by, Some(2));
        hover.moved(1, false, (110.0, -20.0), REACH);
        hover.moved(1, false, (110.0, 30.0), REACH);
        assert_eq!(hover.by, Some(1));
        // The one that counts goes out and comes back, without leaving the
        // surface, while the other takes its place.
        hover.moved(1, false, (110.0, -80.0), REACH);
        assert!(!hover.is_inside());
        hover.moved(2, false, (610.0, 30.0), REACH);
        hover.moved(1, false, (110.0, 30.0), REACH);
        assert_eq!(hover.by, Some(1));
        hover.left(1);
        hover.left(2);
        assert!(!hover.is_inside() && hover.beside.is_empty());
    }
}
