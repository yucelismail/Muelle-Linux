//! How long the frames of magnification take, for `scripts/linux/measure.sh`.
//! Only with the feature `frame-times`; without it nothing is measured.

#[cfg(feature = "frame-times")]
pub(crate) use on::Frames;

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

    pub const fn report(&self) -> Option<String> {
        None
    }
}

#[cfg(feature = "frame-times")]
mod on {
    use std::time::Instant;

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

    pub(crate) struct Frames {
        /// When the event came that the next frame answers.
        since: Option<Instant>,
        /// From there to the commit, in microseconds.
        spent: Vec<u32>,
        presentation: Option<WpPresentation>,
        /// When the last frame was on the screen, in nanoseconds.
        last: Option<u64>,
        shown: u32,
        late: u32,
        /// Replaced by a newer one before it was on the screen.
        discarded: u32,
    }

    impl Frames {
        pub fn bind(globals: &GlobalList, qh: &QueueHandle<Shell>) -> Self {
            Self {
                since: None,
                // A minute at 144 Hz, so that it does not grow meanwhile.
                spent: Vec::with_capacity(60 * 144),
                presentation: globals.bind(qh, 1..=1, GlobalData).ok(),
                last: None,
                shown: 0,
                late: 0,
                discarded: 0,
            }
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
                let spent = since.elapsed().as_micros();
                self.spent.push(u32::try_from(spent).unwrap_or(u32::MAX));
            }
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
            let mut spent = self.spent.clone();
            spent.sort_unstable();
            let most = spent.last()?;
            let at = |part: usize| f64::from(spent[(spent.len() - 1) * part / 100]) / 1000.0;
            Some(format!(
                "frame times: {} frames, p50 {:.2} ms, p99 {:.2} ms, most {:.2} ms; \
                 {} shown, {} late, {} discarded",
                spent.len(),
                at(50),
                at(99),
                f64::from(*most) / 1000.0,
                self.shown,
                self.late,
                self.discarded,
            ))
        }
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
}
