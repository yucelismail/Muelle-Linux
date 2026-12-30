//! Whether a dock that hides itself is there, and how far it has slid away.
//! Only logic: the shell says where the pointers are and what time it is, and
//! wakes up when `next` says so. Nothing looks again and again.

use std::time::{Duration, Instant};

use muelle_core::{frame::DockEdge, spring::Spring};

use crate::{canvas::Area, geometry::Hiding};

/// How long the pointer rests at the edge before the dock comes (`DWELL` of
/// `apps/dock/src/edge_watch.rs`).
const DWELL: Duration = Duration::from_millis(180);
/// How long the dock stays once nothing keeps it (`HIDE_DELAY_MS` of
/// `apps/dock/src/app.rs`).
const DELAY: Duration = Duration::from_millis(300);
/// How long a new dock stays away at most while nobody can say whether a window
/// is where it is.
const DOUBT: Duration = Duration::from_millis(500);
/// How long it stays, before `DELAY`, for a pointer that has to cross a panel
/// to reach it.
const CROSSING: Duration = Duration::from_millis(1200);

/// A pointer at the edge under which the dock is hidden.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rest {
    pub pointer: u32,
    /// On the surface.
    pub at: (f64, f64),
    /// When it has rested long enough. `None` once that has been answered: it
    /// has to leave and come again.
    due: Option<Instant>,
    /// It is not on the dock's surface, but behind the panel, see `trigger`.
    /// `at` then says nothing.
    behind: bool,
}

#[derive(Debug)]
pub(crate) struct Hide {
    /// Whether it hides at all.
    hides: bool,
    /// Only while `covered`.
    smart: bool,
    /// A window is where the dock is.
    covered: bool,
    /// Whether that has never been known.
    unsure: bool,
    /// Until when the dock waits for it, once it is on the screen.
    doubts: Option<Instant>,
    /// From 0, where the dock is there, to 1.
    slide: Spring,
    /// The pointers at the edge while it is away.
    resting: Vec<Rest>,
    /// When it goes, if nothing keeps it until then.
    leaves: Option<Instant>,
    /// Until then it stays, though nothing keeps it.
    peeks: Option<Instant>,
    /// That is for a pointer on its way across a panel, and over once it is on
    /// the dock.
    crossing: bool,
    /// The buttons that went down on the dock, each with its pointer.
    pressing: Vec<(u32, u32)>,
}

impl Hide {
    /// Without `how` the dock is always there. Any other starts hidden: one
    /// that goes for windows would else be seen for a moment on top of them.
    pub fn new(how: Option<Hiding>) -> Self {
        let smart = how.is_some_and(|how| how.smart);
        let at = if how.is_some() { 1.0 } else { 0.0 };
        Self {
            hides: how.is_some(),
            smart,
            covered: false,
            unsure: smart,
            doubts: None,
            slide: Spring::at(at, how.map_or(1.0, |how| how.speed)),
            resting: Vec::new(),
            leaves: None,
            peeks: None,
            crossing: false,
            pressing: Vec::new(),
        }
    }

    pub const fn is_smart(&self) -> bool {
        self.smart
    }

    /// It is to hide in another way from now on. `decide` then lets it come if
    /// it no longer does.
    pub fn change(&mut self, how: Option<Hiding>) {
        self.hides = how.is_some();
        self.smart = how.is_some_and(|how| how.smart);
        self.unsure &= self.smart;
        self.covered &= self.smart;
        self.leaves = None;
        if let Some(how) = how {
            self.slide.omega = how.speed;
        }
    }

    /// Whether a window is where the dock is. It then goes at once, unless
    /// something keeps it, and comes back when that is over.
    pub fn cover(&mut self, now: Instant, covered: bool) {
        if self.smart && covered && !self.covered {
            self.leaves = Some(self.after_peek(now, Duration::ZERO));
        }
        self.covered = covered;
        self.unsure = false;
    }

    /// Nobody can say whether a window is there. A dock that is on the screen
    /// waits for that, but not for long.
    pub fn doubt(&mut self, now: Instant) {
        if self.unsure {
            let ends = *self.doubts.get_or_insert(now + DOUBT);
            self.unsure = now < ends;
        }
    }

    /// Without the way there: nobody has seen the dock yet.
    pub fn skip(&mut self) {
        self.slide = Spring::at(self.slide.target, self.slide.omega);
    }

    const fn is_wanted(&self) -> bool {
        !self.hides || (self.smart && !self.covered && !self.unsure)
    }

    /// It is wholly there.
    pub fn is_out(&self) -> bool {
        self.slide.target == 0.0 && self.slide.is_settled()
    }

    /// Nothing of it is there.
    pub fn is_away(&self) -> bool {
        self.goes() && self.slide.is_settled()
    }

    /// It is away or on its way there.
    pub fn goes(&self) -> bool {
        self.slide.target > 0.0
    }

    pub fn is_moving(&self) -> bool {
        !self.slide.is_settled()
    }

    pub fn step(&mut self, seconds: f32) {
        self.slide.step(seconds);
    }

    /// How far it has slid of `distance` pixels.
    pub fn shift(&self, distance: u32) -> u32 {
        (self.slide.value.clamp(0.0, 1.0) * distance as f32).round() as u32
    }

    /// A pointer is where the hidden dock takes it. Moving along the edge does
    /// not start anew.
    pub fn at_edge(&mut self, pointer: u32, at: (f64, f64), now: Instant) {
        self.rests(pointer, at, false, now);
    }

    /// The same for one at the edge of the screen, with a panel between it and
    /// the dock.
    pub fn behind_panel(&mut self, pointer: u32, now: Instant) {
        self.rests(pointer, (0.0, 0.0), true, now);
    }

    fn rests(&mut self, pointer: u32, at: (f64, f64), behind: bool, now: Instant) {
        if let Some(rest) = self.resting.iter_mut().find(|rest| rest.pointer == pointer) {
            (rest.at, rest.behind) = (at, behind);
            return;
        }
        // One that holds a button has not come to rest.
        let due = (!self.is_pressed()).then(|| now + DWELL);
        self.resting.push(Rest {
            pointer,
            at,
            due,
            behind,
        });
    }

    /// A pointer is on the surface, but not at the edge.
    pub fn off_edge(&mut self, pointer: u32) {
        self.resting.retain(|rest| rest.pointer != pointer);
    }

    /// A button went down there. It is not counted as `pressed`: nobody may
    /// tell of its release once that surface is gone.
    pub fn pressed_behind(&mut self, pointer: u32) {
        for rest in &mut self.resting {
            if rest.pointer == pointer {
                rest.due = None;
            }
        }
    }

    /// The edge behind the panel no longer takes pointers.
    pub fn nothing_behind(&mut self) {
        self.resting.retain(|rest| !rest.behind);
    }

    pub const fn is_pressed(&self) -> bool {
        !self.pressing.is_empty()
    }

    /// A pointer has left the surface, or is gone altogether.
    pub fn left(&mut self, pointer: u32) {
        self.pressing.retain(|&(other, _)| other != pointer);
        self.off_edge(pointer);
    }

    /// A button went down on the surface. The dock does not come under it.
    pub fn pressed(&mut self, pointer: u32, button: u32) {
        if !self.pressing.contains(&(pointer, button)) {
            self.pressing.push((pointer, button));
        }
        for rest in &mut self.resting {
            rest.due = None;
        }
    }

    pub fn released(&mut self, pointer: u32, button: u32) {
        self.pressing.retain(|&other| other != (pointer, button));
    }

    /// The surface has another size, on which the same places of the screen are
    /// this much further.
    pub fn refit(&mut self, (right, down): (f64, f64)) {
        for rest in &mut self.resting {
            rest.at = (rest.at.0 + right, rest.at.1 + down);
        }
    }

    /// Comes back, also from halfway.
    pub fn show(&mut self) {
        self.slide.target = 0.0;
        self.leaves = None;
        self.resting.clear();
    }

    /// Comes back for something else than a pointer. Returns one that waits at
    /// the edge: it may not move again.
    fn come(&mut self) -> Option<Rest> {
        let rest = self.resting.last().copied();
        self.show();
        rest.filter(|rest| !rest.behind && !self.is_pressed())
    }

    /// Comes for a while, to show something. One that is there stays as it is,
    /// and none comes under a button.
    /// `filled` and what it returns are those of `decide`.
    pub fn peek(&mut self, now: Instant, lasts: Duration, filled: bool) -> Option<Rest> {
        if !self.goes() || filled || self.is_pressed() {
            return None;
        }
        self.peeks = Some(now + lasts);
        self.crossing = false;
        self.come()
    }

    /// `delay` from now, but not before `DELAY` after a peek.
    fn after_peek(&self, now: Instant, delay: Duration) -> Instant {
        let peeks = self.peeks.map(|until| until + DELAY);
        peeks.map_or(now + delay, |until| until.max(now + delay))
    }

    /// Starts or ends the time after which it goes, but does not let it go.
    /// `kept`: a pointer is on the dock.
    pub fn watch(&mut self, now: Instant, kept: bool) {
        if kept && std::mem::take(&mut self.crossing) {
            self.peeks = None;
        }
        if self.is_wanted() || self.goes() || kept || self.is_pressed() {
            self.leaves = None;
        } else {
            let leaves = self.after_peek(now, DELAY);
            self.leaves.get_or_insert(leaves);
        }
    }

    /// The one place that lets it come and go. `kept` as for `watch`.
    /// `filled`: a window fills the screen, over which the dock does not come.
    /// Returns the pointer for which it comes out now, if that is on it.
    pub fn decide(&mut self, now: Instant, kept: bool, filled: bool) -> Option<Rest> {
        if self.is_wanted() && self.goes() {
            // It comes to a pointer that may not move again.
            return self.come();
        }
        if !self.hides {
            return None;
        }
        if !self.goes() {
            self.watch(now, kept);
            if self.leaves.take_if(|at| now >= *at).is_some() {
                self.slide.target = 1.0;
                self.peeks = None;
            }
            return None;
        }
        let mut rested = None;
        for rest in &mut self.resting {
            if rest.due.take_if(|due| now >= *due).is_some() {
                rested = Some(*rest);
            }
        }
        let rest = rested.filter(|_| !filled && !self.is_pressed())?;
        self.show();
        if rest.behind {
            self.peeks = Some(now + CROSSING);
            self.crossing = true;
            return None;
        }
        Some(rest)
    }

    /// When `decide` is to be asked again if nothing happens until then.
    pub fn next(&self) -> Option<Instant> {
        if self.goes() {
            let doubts = self.doubts.filter(|_| self.unsure);
            let due = self.resting.iter().filter_map(|rest| rest.due);
            due.chain(doubts).min()
        } else {
            self.leaves
        }
    }
}

/// What is left of an area in a box of `size` that slides by `shift` towards
/// the edge and is cut there. In any unit, but all in the same.
pub(crate) fn slid(area: Area, edge: DockEdge, shift: u32, size: (u32, u32)) -> Area {
    let on = |at: u32, length: u32, most: u32| {
        let from = at.saturating_add(shift).min(most);
        let to = at.saturating_add(length).saturating_add(shift).min(most);
        (from, to - from)
    };
    match edge {
        DockEdge::Bottom => {
            let (y, height) = on(area.y, area.height, size.1);
            Area { y, height, ..area }
        }
        DockEdge::Right => {
            let (x, width) = on(area.x, area.width, size.0);
            Area { x, width, ..area }
        }
        DockEdge::Left => {
            let x = area.x.saturating_sub(shift);
            let end = area.x.saturating_add(area.width).saturating_sub(shift);
            Area {
                x,
                width: end - x,
                ..area
            }
        }
    }
}

/// How much further a place of the screen is on a dock of the size `to` than on
/// one of the size `from`: both are in the middle of the same edge.
pub(crate) fn further(edge: DockEdge, from: (u32, u32), to: (u32, u32)) -> (f64, f64) {
    let (wider, higher) = (
        f64::from(to.0) - f64::from(from.0),
        f64::from(to.1) - f64::from(from.1),
    );
    match edge {
        DockEdge::Bottom => (wider / 2.0, higher),
        DockEdge::Left => (0.0, higher / 2.0),
        DockEdge::Right => (wider, higher / 2.0),
    }
}

/// Where a place in that box is without the slide. `None` for one outside: a
/// button that is held tells of those too.
pub(crate) fn unslid(
    (x, y): (f64, f64),
    edge: DockEdge,
    shift: f64,
    size: (u32, u32),
) -> Option<(f64, f64)> {
    let within = (0.0..f64::from(size.0)).contains(&x) && (0.0..f64::from(size.1)).contains(&y);
    within.then_some(match edge {
        DockEdge::Bottom => (x, y - shift),
        DockEdge::Left => (x + shift, y),
        DockEdge::Right => (x - shift, y),
    })
}

/// The same for the pixels of a buffer of `size`, four bytes each. What comes
/// from beyond the other side is transparent.
pub(crate) fn slide_pixels(pixels: &mut [u8], edge: DockEdge, shift: u32, size: (u32, u32)) {
    let stride = size.0 as usize * 4;
    let whole = stride * size.1 as usize;
    if shift == 0 || whole == 0 {
        return;
    }
    let pixels = &mut pixels[..whole];
    if edge == DockEdge::Bottom {
        let by = (shift as usize * stride).min(whole);
        pixels.copy_within(..whole - by, by);
        pixels[..by].fill(0);
        return;
    }
    let by = (shift as usize * 4).min(stride);
    for row in pixels.chunks_exact_mut(stride) {
        if edge == DockEdge::Left {
            row.copy_within(by.., 0);
            row[stride - by..].fill(0);
        } else {
            row.copy_within(..stride - by, by);
            row[..by].fill(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: (f64, f64) = (100.0, 119.0);
    const ALWAYS: Option<Hiding> = Some(Hiding {
        speed: 36.0,
        smart: false,
    });

    fn after(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    fn settle(hide: &mut Hide) {
        for _ in 0..120 {
            hide.step(1.0 / 60.0);
        }
        assert!(!hide.is_moving());
    }

    /// Out, with nothing that keeps it.
    fn out(start: Instant) -> Hide {
        let mut hide = Hide::new(ALWAYS);
        hide.at_edge(1, AT, start);
        assert!(hide.decide(after(start, 180), false, false).is_some());
        settle(&mut hide);
        assert!(hide.is_out());
        hide
    }

    #[test]
    fn a_dock_that_does_not_hide_is_always_there() {
        let mut hide = Hide::new(None);
        let now = Instant::now();
        assert!(hide.is_out());
        assert_eq!(hide.decide(now, false, false), None);
        assert_eq!(hide.decide(after(now, 9000), false, false), None);
        assert!(hide.is_out() && hide.next().is_none());
    }

    #[test]
    fn it_comes_for_a_pointer_that_rests_at_the_edge() {
        let now = Instant::now();
        let mut hide = Hide::new(ALWAYS);
        assert!(hide.is_away() && hide.next().is_none());
        hide.at_edge(1, AT, now);
        // Along the edge.
        hide.at_edge(1, (120.0, 119.0), after(now, 100));
        assert_eq!(hide.next(), Some(after(now, 180)));
        assert_eq!(hide.decide(after(now, 179), false, false), None);
        let rest = hide.decide(after(now, 180), false, false);
        assert_eq!(
            rest.map(|rest| (rest.pointer, rest.at)),
            Some((1, (120.0, 119.0)))
        );
        assert!(!hide.goes() && hide.is_moving());
    }

    #[test]
    fn it_waits_for_one_that_has_to_cross_a_panel() {
        let now = Instant::now();
        let mut hide = Hide::new(ALWAYS);
        hide.behind_panel(1, now);
        assert_eq!(hide.next(), Some(after(now, 180)));
        // Nothing is on the dock yet.
        assert_eq!(hide.decide(after(now, 180), false, false), None);
        assert!(!hide.goes());
        settle(&mut hide);
        hide.watch(after(now, 200), false);
        hide.decide(after(now, 480), false, false);
        assert!(hide.is_out());
        // It got there: from then on all is as always.
        hide.decide(after(now, 500), true, false);
        hide.decide(after(now, 600), false, false);
        assert_eq!(hide.next(), Some(after(now, 900)));
        hide.decide(after(now, 900), false, false);
        assert!(hide.goes());
        // This one does not come.
        settle(&mut hide);
        hide.behind_panel(1, after(now, 6000));
        hide.decide(after(now, 6180), false, false);
        hide.watch(after(now, 6180), false);
        assert_eq!(hide.next(), Some(after(now, 7680)));
        hide.decide(after(now, 7680), false, false);
        assert!(hide.goes());
        // One that presses there asks for nothing, and leaves nothing behind.
        settle(&mut hide);
        hide.behind_panel(1, after(now, 7800));
        hide.pressed_behind(1);
        hide.decide(after(now, 7990), false, false);
        assert!(hide.goes() && !hide.is_pressed());
        hide.nothing_behind();
        // Nor does the dock come over a window that fills the screen.
        settle(&mut hide);
        hide.behind_panel(1, after(now, 8000));
        hide.decide(after(now, 9000), false, true);
        assert!(hide.goes());
    }

    #[test]
    fn it_does_not_come_for_one_that_passes_or_presses() {
        let now = Instant::now();
        let mut hide = Hide::new(ALWAYS);
        hide.at_edge(1, AT, now);
        hide.left(1);
        assert!(hide.next().is_none());
        assert_eq!(hide.decide(after(now, 500), false, false), None);
        hide.at_edge(1, AT, now);
        hide.pressed(1, 0x110);
        hide.released(1, 0x110);
        hide.at_edge(1, AT, after(now, 300));
        assert_eq!(hide.decide(after(now, 900), false, false), None);
        // Only when it comes again.
        hide.left(1);
        hide.at_edge(1, AT, after(now, 1000));
        assert!(hide.decide(after(now, 1180), false, false).is_some());
    }

    #[test]
    fn it_does_not_come_for_one_that_brings_a_button() {
        let now = Instant::now();
        let mut hide = out(now);
        // Pressed beside the dock while that goes.
        hide.slide.target = 1.0;
        hide.pressed(1, 0x110);
        settle(&mut hide);
        hide.at_edge(1, AT, now);
        assert!(hide.next().is_none());
        assert_eq!(hide.decide(after(now, 500), false, false), None);
        // Nor for another one meanwhile.
        hide.at_edge(2, AT, now);
        assert_eq!(hide.decide(after(now, 500), false, false), None);
        assert!(hide.is_away());
    }

    #[test]
    fn each_pointer_rests_for_itself() {
        let now = Instant::now();
        let mut hide = Hide::new(ALWAYS);
        hide.at_edge(1, AT, now);
        hide.at_edge(2, AT, after(now, 100));
        hide.at_edge(1, AT, after(now, 110));
        hide.left(2);
        assert_eq!(hide.next(), Some(after(now, 180)));
        let rest = hide.decide(after(now, 180), false, false);
        assert_eq!(rest.map(|rest| rest.pointer), Some(1));
    }

    #[test]
    fn what_changes_while_it_is_drawn_only_starts_the_time() {
        let now = Instant::now();
        let mut hide = out(now);
        hide.watch(now, false);
        assert_eq!(hide.next(), Some(after(now, 300)));
        hide.watch(after(now, 900), false);
        assert!(!hide.goes() && hide.next().is_some());
        hide.watch(after(now, 900), true);
        assert!(hide.next().is_none());
    }

    #[test]
    fn it_does_not_come_over_a_window_that_fills_the_screen() {
        let now = Instant::now();
        let mut hide = Hide::new(ALWAYS);
        hide.at_edge(1, AT, now);
        assert_eq!(hide.decide(after(now, 180), false, true), None);
        assert!(hide.is_away() && hide.next().is_none());
    }

    #[test]
    fn it_goes_a_moment_after_the_last_that_keeps_it() {
        let now = Instant::now();
        let mut hide = out(now);
        hide.decide(after(now, 1000), true, false);
        assert!(hide.next().is_none());
        hide.pressed(1, 0x110);
        hide.pressed(1, 0x111);
        hide.released(1, 0x111);
        hide.decide(after(now, 2000), false, false);
        assert!(hide.next().is_none());
        hide.released(1, 0x110);
        hide.decide(after(now, 3000), false, false);
        assert_eq!(hide.next(), Some(after(now, 3300)));
        // Asked for something else meanwhile.
        hide.decide(after(now, 3200), false, false);
        assert!(!hide.goes());
        hide.decide(after(now, 3300), false, false);
        assert!(hide.goes() && !hide.is_away());
        hide.show();
        assert!(!hide.goes());
        hide.decide(after(now, 3400), false, false);
        assert_eq!(hide.next(), Some(after(now, 3700)));
    }

    #[test]
    fn a_smart_one_goes_only_for_a_window() {
        let now = Instant::now();
        let mut hide = Hide::new(Some(Hiding {
            speed: 36.0,
            smart: true,
        }));
        hide.cover(now, false);
        hide.decide(now, false, false);
        settle(&mut hide);
        hide.decide(after(now, 9000), false, false);
        assert!(hide.is_out() && hide.next().is_none());
        // At once.
        hide.cover(now, true);
        hide.decide(now, false, false);
        assert!(hide.goes());
        settle(&mut hide);
        // The edge brings it over the window, for a while.
        hide.at_edge(1, AT, now);
        assert!(hide.decide(after(now, 180), false, false).is_some());
        hide.decide(after(now, 200), false, false);
        hide.cover(after(now, 300), true);
        hide.decide(after(now, 300), false, false);
        assert!(!hide.goes());
        hide.decide(after(now, 500), false, false);
        assert!(hide.goes());
        // Without the window it comes by itself.
        hide.cover(after(now, 510), false);
        hide.decide(after(now, 510), false, false);
        assert!(!hide.goes() && hide.next().is_none());
    }

    #[test]
    fn it_peeks_for_a_while() {
        let now = Instant::now();
        let second = Duration::from_secs(1);
        let mut hide = Hide::new(ALWAYS);
        // Not over a window that fills the screen.
        assert_eq!(hide.peek(now, second, true), None);
        assert!(hide.goes());
        hide.at_edge(1, AT, now);
        hide.pressed(1, 272);
        assert_eq!(hide.peek(now, second, false), None);
        assert!(hide.goes());
        hide.released(1, 272);
        assert!(hide.peek(now, second, false).is_some());
        assert!(!hide.goes());
        hide.decide(now, false, false);
        assert_eq!(hide.next(), Some(after(now, 1300)));
        // The next one does not make it longer, a visit no shorter.
        hide.peek(after(now, 500), second, false);
        hide.decide(after(now, 600), true, false);
        assert_eq!(hide.next(), None);
        hide.decide(after(now, 700), false, false);
        assert_eq!(hide.next(), Some(after(now, 1300)));
        hide.decide(after(now, 1300), false, false);
        assert!(hide.goes());
        // It is over: the pointer brings it for the usual time.
        settle(&mut hide);
        hide.at_edge(1, AT, after(now, 1400));
        hide.decide(after(now, 1580), false, false);
        hide.decide(after(now, 1600), false, false);
        assert_eq!(hide.next(), Some(after(now, 1900)));
    }

    #[test]
    fn a_window_does_not_end_a_peek() {
        let now = Instant::now();
        let mut hide = Hide::new(Some(Hiding {
            speed: 36.0,
            smart: true,
        }));
        hide.cover(now, true);
        hide.decide(now, false, false);
        hide.peek(now, Duration::from_secs(1), false);
        hide.cover(after(now, 100), false);
        hide.decide(after(now, 100), false, false);
        hide.cover(after(now, 200), true);
        hide.decide(after(now, 200), false, false);
        assert_eq!(hide.next(), Some(after(now, 1300)));
        // One that never hides.
        let mut stays = Hide::new(None);
        assert_eq!(stays.peek(now, Duration::from_secs(1), false), None);
        assert_eq!(stays.next(), None);
    }

    const SMART: Option<Hiding> = Some(Hiding {
        speed: 36.0,
        smart: true,
    });

    #[test]
    fn a_smart_one_stays_away_until_it_is_known_what_is_there() {
        let now = Instant::now();
        let mut hide = Hide::new(SMART);
        assert_eq!(hide.decide(now, false, false), None);
        assert!(hide.is_away() && hide.next().is_none());
        hide.cover(now, false);
        hide.decide(now, false, false);
        assert!(!hide.goes());
        // Under a window it never comes.
        let mut hide = Hide::new(SMART);
        hide.doubt(now);
        hide.cover(now, true);
        hide.decide(after(now, 900), false, false);
        assert!(hide.is_away() && hide.next().is_none());
    }

    #[test]
    fn a_smart_one_does_not_wait_forever() {
        let now = Instant::now();
        let mut hide = Hide::new(SMART);
        hide.doubt(now);
        hide.decide(now, false, false);
        assert!(hide.is_away());
        assert_eq!(hide.next(), Some(after(now, 500)));
        hide.doubt(after(now, 499));
        hide.decide(after(now, 499), false, false);
        assert!(hide.is_away());
        hide.doubt(after(now, 500));
        hide.decide(after(now, 500), false, false);
        assert!(!hide.goes());
        // Later doubts leave it as it is.
        hide.cover(after(now, 600), true);
        hide.decide(after(now, 600), false, false);
        settle(&mut hide);
        hide.doubt(after(now, 9000));
        hide.decide(after(now, 9000), false, false);
        assert!(hide.is_away());
    }

    #[test]
    fn one_that_no_longer_hides_comes_back_for_good() {
        let now = Instant::now();
        let mut hide = Hide::new(SMART);
        hide.cover(now, true);
        hide.decide(now, false, false);
        assert!(hide.is_away());
        hide.change(None);
        hide.decide(now, false, false);
        settle(&mut hide);
        assert!(hide.is_out());
        hide.decide(after(now, 9000), false, false);
        assert!(hide.is_out() && hide.next().is_none());
    }

    #[test]
    fn it_comes_to_a_pointer_that_waits_at_the_edge() {
        let now = Instant::now();
        let mut hide = Hide::new(Some(Hiding {
            speed: 36.0,
            smart: true,
        }));
        hide.cover(now, true);
        hide.decide(now, false, false);
        hide.skip();
        assert!(hide.is_away());
        hide.at_edge(1, AT, now);
        hide.cover(after(now, 50), false);
        let rest = hide.decide(after(now, 50), false, false);
        assert_eq!(rest.map(|rest| (rest.pointer, rest.at)), Some((1, AT)));
        assert!(!hide.goes());
    }

    #[test]
    fn a_window_does_not_take_it_from_under_the_pointer() {
        let now = Instant::now();
        let mut hide = Hide::new(Some(Hiding {
            speed: 36.0,
            smart: true,
        }));
        hide.cover(now, false);
        hide.decide(now, true, false);
        hide.cover(now, true);
        hide.decide(now, true, false);
        assert!(!hide.goes() && hide.next().is_none());
        hide.decide(after(now, 100), false, false);
        assert_eq!(hide.next(), Some(after(now, 400)));
        hide.cover(after(now, 200), false);
        hide.decide(after(now, 200), false, false);
        assert!(hide.next().is_none());
    }

    #[test]
    fn a_place_is_found_again_on_the_dock_that_slides() {
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            let icon = Area {
                x: 60,
                y: 60,
                width: 20,
                height: 20,
            };
            let slid = slid(icon, edge, 30, (200, 200));
            let seen = (f64::from(slid.x) + 5.0, f64::from(slid.y) + 5.0);
            let size = (200, 200);
            assert_eq!(
                unslid(seen, edge, 30.0, size),
                Some((65.0, 65.0)),
                "{edge:?}"
            );
            // Beyond the edge of the screen, from where the slide would bring
            // it back.
            let beyond = match edge {
                DockEdge::Bottom => (70.0, 210.0),
                DockEdge::Left => (-10.0, 70.0),
                DockEdge::Right => (210.0, 70.0),
            };
            assert_eq!(unslid(beyond, edge, 30.0, size), None, "{edge:?}");
        }
    }

    #[test]
    fn a_place_stays_where_it_is_on_a_screen_when_the_size_changes() {
        let (small, large) = ((200, 60), (260, 100));
        let of = |edge| further(edge, small, large);
        assert_eq!(of(DockEdge::Bottom), (30.0, 40.0));
        assert_eq!(of(DockEdge::Left), (0.0, 20.0));
        assert_eq!(of(DockEdge::Right), (60.0, 20.0));
        assert_eq!(further(DockEdge::Bottom, large, small), (-30.0, -40.0));
    }

    #[test]
    fn it_comes_to_where_the_pointer_is_after_another_size() {
        let start = Instant::now();
        let mut hide = Hide::new(ALWAYS);
        hide.at_edge(1, (100.0, 59.0), start);
        hide.refit(further(DockEdge::Bottom, (200, 60), (260, 100)));
        let rest = hide.decide(start + DWELL, false, false);
        assert_eq!(rest.map(|rest| rest.at), Some((130.0, 99.0)));
    }

    #[test]
    fn the_slide_ends_at_its_ends() {
        let mut hide = out(Instant::now());
        assert_eq!(hide.shift(118), 0);
        hide.slide.target = 1.0;
        hide.step(1.0 / 60.0);
        assert!((1..118).contains(&hide.shift(118)));
        settle(&mut hide);
        assert!(hide.is_away());
        assert_eq!(hide.shift(118), 118);
    }

    #[test]
    fn areas_are_cut_at_the_edge() {
        let area = Area {
            x: 10,
            y: 20,
            width: 30,
            height: 40,
        };
        let cut = |edge, shift| {
            let Area {
                x,
                y,
                width,
                height,
            } = slid(area, edge, shift, (50, 70));
            (x, y, width, height)
        };
        assert_eq!(cut(DockEdge::Bottom, 0), (10, 20, 30, 40));
        assert_eq!(cut(DockEdge::Bottom, 20), (10, 40, 30, 30));
        assert_eq!(cut(DockEdge::Bottom, 90), (10, 70, 30, 0));
        assert_eq!(cut(DockEdge::Right, 15), (25, 20, 25, 40));
        assert_eq!(cut(DockEdge::Left, 5), (5, 20, 30, 40));
        assert_eq!(cut(DockEdge::Left, 15), (0, 20, 25, 40));
        assert_eq!(cut(DockEdge::Left, 90), (0, 20, 0, 40));
    }

    #[test]
    fn pixels_slide_towards_the_edge() {
        let slide = |edge, shift| {
            // Three wide and two high; more in the buffer is left alone.
            let mut pixels: Vec<u8> = (1..=7).flat_map(|n| [n; 4]).collect();
            slide_pixels(&mut pixels, edge, shift, (3, 2));
            pixels.iter().step_by(4).copied().collect::<Vec<_>>()
        };
        assert_eq!(slide(DockEdge::Bottom, 0), [1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(slide(DockEdge::Bottom, 1), [0, 0, 0, 1, 2, 3, 7]);
        assert_eq!(slide(DockEdge::Right, 1), [0, 1, 2, 0, 4, 5, 7]);
        assert_eq!(slide(DockEdge::Left, 2), [3, 0, 0, 6, 0, 0, 7]);
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            assert_eq!(slide(edge, 9), [0, 0, 0, 0, 0, 0, 7]);
        }
    }
}
