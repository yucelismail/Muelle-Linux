//! How long the frames of magnification take, and how long a motion of the
//! pointer waits for the commit that shows it, for `scripts/linux/measure.sh`.
//! Also how long everything but drawing keeps the thread of the docks.
//! Only with the feature `frame-times`; without it nothing is measured.

#[cfg(feature = "frame-times")]
pub(crate) use on::{Frames, Motion};

#[cfg(not(feature = "frame-times"))]
pub(crate) struct Motion;

#[cfg(not(feature = "frame-times"))]
#[expect(clippy::unused_self, reason = "the other one measures")]
impl Motion {
    pub const fn new() -> Self {
        Self
    }

    pub const fn came(&mut self) {}

    pub const fn forget(&mut self) {}
}

#[cfg(not(feature = "frame-times"))]
pub(crate) struct Frames;

#[cfg(not(feature = "frame-times"))]
#[expect(clippy::unused_self, reason = "the other one measures")]
impl Frames {
    pub const fn bind(
        _: &wayland_client::globals::GlobalList,
        _: &wayland_client::QueueHandle<crate::Shell>,
    ) -> Self {
        Self
    }

    pub const fn begin(&mut self) {}

    pub const fn end(&mut self) {}

    pub const fn committing(
        &self,
        _: &wayland_client::protocol::wl_surface::WlSurface,
        _: &wayland_client::QueueHandle<crate::Shell>,
    ) {
    }

    pub const fn committed(&mut self) {}

    pub const fn answered(&mut self, _: &mut Motion) {}

    pub const fn report(&self) -> Option<String> {
        None
    }

    pub const fn delays(&self) -> Option<String> {
        None
    }

    #[expect(clippy::unnecessary_wraps, reason = "the other one can fail")]
    pub const fn watch(
        &self,
        _: &calloop::LoopHandle<'static, crate::Shell>,
    ) -> Result<(), calloop::Error> {
        Ok(())
    }

    pub const fn drawing(&mut self) {}

    pub const fn drew(&mut self) {}

    pub const fn slept(&mut self) {}

    pub const fn rounds(&self) -> Option<String> {
        None
    }
}

#[cfg(feature = "frame-times")]
mod on {
    use std::{
        cell::Cell,
        rc::Rc,
        time::{Duration, Instant},
    };

    use calloop::{
        EventIterator, EventSource, LoopHandle, Poll, PostAction, Readiness, Token, TokenFactory,
    };
    use smithay_client_toolkit::{
        dispatch2::Dispatch2,
        globals::GlobalData,
        reexports::protocols::wp::presentation_time::client::{
            wp_presentation::{self, WpPresentation},
            wp_presentation_feedback::{self, WpPresentationFeedback},
        },
    };
    use wayland_client::{
        Connection, QueueHandle, globals::GlobalList, protocol::wl_surface::WlSurface,
    };

    use crate::Shell;

    /// The motions of the pointer that a dock has not shown yet.
    pub(crate) struct Motion {
        first: Option<Instant>,
        last: Option<Instant>,
    }

    impl Motion {
        pub const fn new() -> Self {
            Self {
                first: None,
                last: None,
            }
        }

        /// The time of the event itself has no known clock, so it counts from
        /// here, where the dock has read it.
        pub fn came(&mut self) {
            let now = Instant::now();
            self.first.get_or_insert(now);
            self.last = Some(now);
        }

        /// They change nothing that is seen.
        pub fn forget(&mut self) {
            *self = Self::new();
        }
    }

    pub(crate) struct Frames {
        /// When the event came that the next frame answers.
        since: Option<Instant>,
        /// From there to the commit, in microseconds.
        spent: Vec<u32>,
        /// From the first motion that a commit shows to that commit, also in
        /// microseconds. It includes the wait for the frame callback.
        first_motion: Vec<u32>,
        /// The same from the last one: how old the shown place is.
        last_motion: Vec<u32>,
        presentation: Option<WpPresentation>,
        /// When the last frame was on the screen, in nanoseconds.
        last: Option<u64>,
        shown: u32,
        late: u32,
        /// Replaced by a newer one before it was on the screen.
        discarded: u32,
        woken: Rc<Cell<Option<Instant>>>,
        /// The drawing that goes on.
        drawing: Option<Instant>,
        /// All of this round.
        drawn: Duration,
        /// From waking up until the thread may sleep again, without drawing.
        busy: Vec<u32>,
    }

    /// Has no events of its own: the loop tells it when it has woken up.
    struct Woken(Rc<Cell<Option<Instant>>>);

    impl EventSource for Woken {
        type Event = ();
        type Metadata = ();
        type Ret = ();
        type Error = std::convert::Infallible;

        const NEEDS_EXTRA_LIFECYCLE_EVENTS: bool = true;

        fn process_events<F: FnMut((), &mut ())>(
            &mut self,
            _: Readiness,
            _: Token,
            _: F,
        ) -> Result<PostAction, Self::Error> {
            Ok(PostAction::Continue)
        }

        fn register(&mut self, _: &mut Poll, _: &mut TokenFactory) -> calloop::Result<()> {
            Ok(())
        }

        fn reregister(&mut self, _: &mut Poll, _: &mut TokenFactory) -> calloop::Result<()> {
            Ok(())
        }

        fn unregister(&mut self, _: &mut Poll) -> calloop::Result<()> {
            Ok(())
        }

        fn before_handle_events(&mut self, _: EventIterator<'_>) {
            self.0.set(Some(Instant::now()));
        }
    }

    impl Frames {
        pub fn bind(globals: &GlobalList, qh: &QueueHandle<Shell>) -> Self {
            Self {
                since: None,
                // A minute at 144 Hz, so that it does not grow meanwhile.
                spent: Vec::with_capacity(60 * 144),
                first_motion: Vec::with_capacity(60 * 144),
                last_motion: Vec::with_capacity(60 * 144),
                presentation: globals.bind(qh, 1..=1, GlobalData).ok(),
                last: None,
                shown: 0,
                late: 0,
                discarded: 0,
                woken: Rc::default(),
                drawing: None,
                drawn: Duration::ZERO,
                busy: Vec::with_capacity(60 * 144),
            }
        }

        pub fn watch(&self, handle: &LoopHandle<'static, Shell>) -> Result<(), calloop::Error> {
            let woken = Woken(Rc::clone(&self.woken));
            handle.insert_source(woken, |(), (), _| ())?;
            Ok(())
        }

        pub fn drawing(&mut self) {
            self.drawing = Some(Instant::now());
        }

        pub fn drew(&mut self) {
            self.drawn += self
                .drawing
                .take()
                .map_or(Duration::ZERO, |at| at.elapsed());
        }

        /// The loop is about to wait for the next events.
        pub fn slept(&mut self) {
            let drawn = std::mem::take(&mut self.drawn);
            if let Some(woken) = self.woken.take() {
                self.busy
                    .push(micros(woken.elapsed().saturating_sub(drawn)));
            }
        }

        pub fn rounds(&self) -> Option<String> {
            Some(format!(
                "rounds without drawing: {}, {}",
                self.busy.len(),
                summary(&self.busy)?
            ))
        }

        pub fn begin(&mut self) {
            self.since.get_or_insert_with(Instant::now);
        }

        /// Everything that has come is answered: what was not drawn for is
        /// not the start of a later frame.
        pub fn end(&mut self) {
            self.since = None;
        }

        pub fn committing(&self, surface: &WlSurface, qh: &QueueHandle<Shell>) {
            if let Some(presentation) = &self.presentation {
                presentation.feedback(surface, qh, GlobalData);
            }
        }

        pub fn committed(&mut self) {
            if let Some(since) = self.since.take() {
                self.spent.push(micros(since.elapsed()));
            }
        }

        /// The dock has committed what these motions changed. With
        /// magnification off, or when the theme changes meanwhile, that may be
        /// nothing: then they count all the same.
        pub fn answered(&mut self, motion: &mut Motion) {
            let now = Instant::now();
            let waited = |since| micros(now.duration_since(since));
            self.first_motion.extend(motion.first.map(waited));
            self.last_motion.extend(motion.last.map(waited));
            motion.forget();
        }

        fn presented(&mut self, at: u64, refresh: u64) {
            /// Between two frames; after a longer time the dock was at rest.
            const PAUSE: u64 = 100_000_000;
            self.shown += 1;
            let since = self.last.replace(at).map(|last| at.saturating_sub(last));
            if since.is_some_and(|since| refresh > 0 && since < PAUSE && since > refresh * 3 / 2) {
                self.late += 1;
            }
        }

        pub fn report(&self) -> Option<String> {
            Some(format!(
                "frame times: {} frames, {}; {} shown, {} late, {} discarded",
                self.spent.len(),
                summary(&self.spent)?,
                self.shown,
                self.late,
                self.discarded,
            ))
        }

        /// From the pointer to the commit.
        pub fn delays(&self) -> Option<String> {
            Some(format!(
                "motion to commit: {} commits; first motion {}; last motion {}",
                self.first_motion.len(),
                summary(&self.first_motion)?,
                summary(&self.last_motion)?,
            ))
        }
    }

    fn micros(time: Duration) -> u32 {
        u32::try_from(time.as_micros()).unwrap_or(u32::MAX)
    }

    fn summary(times: &[u32]) -> Option<String> {
        let mut times = times.to_vec();
        times.sort_unstable();
        let most = times.last()?;
        let at = |part: usize| f64::from(times[(times.len() - 1) * part / 100]) / 1000.0;
        Some(format!(
            "p50 {:.2} ms, p99 {:.2} ms, most {:.2} ms",
            at(50),
            at(99),
            f64::from(*most) / 1000.0,
        ))
    }

    impl Dispatch2<WpPresentation, Shell> for GlobalData {
        fn event(
            &self,
            _: &mut Shell,
            _: &WpPresentation,
            _: wp_presentation::Event,
            _: &Connection,
            _: &QueueHandle<Shell>,
        ) {
        }
    }

    impl Dispatch2<WpPresentationFeedback, Shell> for GlobalData {
        fn event(
            &self,
            shell: &mut Shell,
            _: &WpPresentationFeedback,
            event: wp_presentation_feedback::Event,
            _: &Connection,
            _: &QueueHandle<Shell>,
        ) {
            match event {
                wp_presentation_feedback::Event::Presented {
                    tv_sec_hi,
                    tv_sec_lo,
                    tv_nsec,
                    refresh,
                    ..
                } => {
                    let seconds = u64::from(tv_sec_hi) << 32 | u64::from(tv_sec_lo);
                    let at = seconds * 1_000_000_000 + u64::from(tv_nsec);
                    shell.frames().presented(at, refresh.into());
                }
                wp_presentation_feedback::Event::Discarded => shell.frames().discarded += 1,
                _ => {}
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_motion_waits_from_the_first_to_the_commit() {
            let mut motion = Motion::new();
            motion.came();
            let first = motion.first;
            std::thread::sleep(std::time::Duration::from_millis(2));
            motion.came();
            assert_eq!(motion.first, first);
            assert!(motion.last > first);
            motion.forget();
            assert!(motion.first.is_none() && motion.last.is_none());
        }

        #[test]
        fn a_summary_is_in_milliseconds() {
            let times: Vec<u32> = (1..=101).rev().map(|time| time * 1000).collect();
            let expected = "p50 51.00 ms, p99 100.00 ms, most 101.00 ms";
            assert_eq!(summary(&times).as_deref(), Some(expected));
            assert_eq!(summary(&[]), None);
        }
    }
}
