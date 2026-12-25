//! Whether a dock that hides itself is there, and how far it has slid away.
//! Only logic: the shell says where the pointers are and what time it is, and
//! wakes up when `next` says so. Nothing looks again and again.

use std::time::{Duration, Instant};

use muelle_core::{frame::DockEdge, spring::Spring};

use crate::canvas::Area;

/// How long the pointer rests at the edge before the dock comes (`DWELL` of
/// `apps/dock/src/edge_watch.rs`).
const DWELL: Duration = Duration::from_millis(180);
/// How long the dock stays once nothing keeps it (`HIDE_DELAY_MS` of
/// `apps/dock/src/app.rs`).
const DELAY: Duration = Duration::from_millis(300);

/// A pointer at the edge under which the dock is hidden.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rest {
    pub pointer: u32,
    /// On the surface.
    pub at: (f64, f64),
    /// When it has rested long enough. `None` once that has been answered: it
    /// has to leave and come again.
    due: Option<Instant>,
}

#[derive(Debug)]
pub(crate) struct Hide {
    /// Whether it hides at all.
    hides: bool,
    /// From 0, where the dock is there, to 1.
    slide: Spring,
    rest: Option<Rest>,
    /// When it goes, if nothing keeps it until then.
    leaves: Option<Instant>,
    /// Pointers with a button that went down on the dock.
    pressing: Vec<u32>,
}

impl Hide {
    /// `speed` is that of the slide; without one the dock is always there.
    /// One that hides itself starts hidden.
    pub fn new(speed: Option<f32>) -> Self {
        let at = if speed.is_some() { 1.0 } else { 0.0 };
        Self {
            hides: speed.is_some(),
            slide: Spring::at(at, speed.unwrap_or(1.0)),
            rest: None,
            leaves: None,
            pressing: Vec::new(),
        }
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
        match &mut self.rest {
            Some(rest) if rest.pointer == pointer => rest.at = at,
            _ => {
                self.rest = Some(Rest {
                    pointer,
                    at,
                    due: Some(now + DWELL),
                });
            }
        }
    }

    /// A pointer has left the surface, or is gone altogether.
    pub fn left(&mut self, pointer: u32) {
        self.pressing.retain(|&other| other != pointer);
        self.rest = self.rest.filter(|rest| rest.pointer != pointer);
    }

    /// A button went down on the surface. The dock does not come under it.
    pub fn pressed(&mut self, pointer: u32) {
        if !self.pressing.contains(&pointer) {
            self.pressing.push(pointer);
        }
        if let Some(rest) = &mut self.rest {
            rest.due = None;
        }
    }

    pub fn released(&mut self, pointer: u32) {
        self.pressing.retain(|&other| other != pointer);
    }

    /// Comes back, also from halfway.
    pub fn show(&mut self) {
        self.slide.target = 0.0;
        self.leaves = None;
        self.rest = None;
    }

    /// The one place that decides. `kept`: a pointer is on the dock.
    /// `covered`: a window fills the screen, over which the dock does not come.
    /// Returns the pointer for which it comes out now.
    pub fn decide(&mut self, now: Instant, kept: bool, covered: bool) -> Option<Rest> {
        if !self.hides {
            return None;
        }
        if !self.goes() {
            if kept || !self.pressing.is_empty() {
                self.leaves = None;
            } else if now >= *self.leaves.get_or_insert(now + DELAY) {
                self.leaves = None;
                self.slide.target = 1.0;
            }
            return None;
        }
        let rest = self.rest.as_mut()?;
        rest.due.take_if(|due| now >= *due)?;
        if covered {
            return None;
        }
        let rest = *rest;
        self.show();
        Some(rest)
    }

    /// When `decide` is to be asked again if nothing happens until then.
    pub fn next(&self) -> Option<Instant> {
        if self.goes() {
            self.rest.and_then(|rest| rest.due)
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
            let end = (area.x + area.width).saturating_sub(shift);
            Area {
                x,
                width: end - x,
                ..area
            }
        }
    }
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
        let mut hide = Hide::new(Some(36.0));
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
        let mut hide = Hide::new(Some(36.0));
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
    fn it_does_not_come_for_one_that_passes_or_presses() {
        let now = Instant::now();
        let mut hide = Hide::new(Some(36.0));
        hide.at_edge(1, AT, now);
        hide.left(1);
        assert!(hide.next().is_none());
        assert_eq!(hide.decide(after(now, 500), false, false), None);
        hide.at_edge(1, AT, now);
        hide.pressed(1);
        hide.released(1);
        hide.at_edge(1, AT, after(now, 300));
        assert_eq!(hide.decide(after(now, 900), false, false), None);
        // Only when it comes again.
        hide.left(1);
        hide.at_edge(1, AT, after(now, 1000));
        assert!(hide.decide(after(now, 1180), false, false).is_some());
    }

    #[test]
    fn it_does_not_come_over_a_window_that_fills_the_screen() {
        let now = Instant::now();
        let mut hide = Hide::new(Some(36.0));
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
        hide.pressed(1);
        hide.decide(after(now, 2000), false, false);
        assert!(hide.next().is_none());
        hide.released(1);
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
