//! Which icons bounce, and until when. Only logic: `Launches` and `Apps` say
//! what happens, and the docks ask for each frame how high their icons are.
//! The numbers are those of `apps/dock/src/app.rs`.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use muelle_core::bounce::{HOP_SECONDS, end_of_hop, lift};

/// For an app that is starting and shows no window. Windows stops after 10 s,
/// in the air; this is the landing after that.
const LAUNCH_HOPS: u8 = 15;
/// For one more window of an open app, which may never come.
const RUNNING_HOPS: u8 = 2;
/// For an app that something else has started.
const OUTSIDE_HOPS: u8 = 1;
const ATTENTION_HOPS: u8 = 3;

/// So long after the windows of the start, those that come are taken for the
/// ones of a session that is being restored: nobody has just started them.
const CALM: Duration = Duration::from_secs(10);

#[derive(Debug)]
struct Bounce {
    start: Instant,
    /// In seconds after the start, always at a landing.
    until: f32,
    /// Ends when the window is there.
    launching: bool,
    /// The docks that show it; `None` for all.
    outputs: Option<Vec<String>>,
}

impl Bounce {
    fn age(&self, now: Instant) -> f32 {
        now.saturating_duration_since(self.start).as_secs_f32()
    }
}

#[derive(Debug, Default)]
pub struct Bounces {
    /// By app.
    all: HashMap<String, Bounce>,
    /// `bounce_on_open` of the settings. Attention is not for it to say.
    on_open: bool,
    /// Whether each dock has only what is on its output.
    by_output: bool,
    /// Until then nothing bounces that was started elsewhere. `None` before
    /// the windows of the start.
    calm: Option<Instant>,
}

/// How long an icon bounces for attention.
pub fn attention() -> Duration {
    Duration::from_secs_f32(f32::from(ATTENTION_HOPS) * HOP_SECONDS)
}

impl Bounces {
    pub fn new(on_open: bool, by_output: bool) -> Self {
        Self {
            on_open,
            by_output,
            ..Self::default()
        }
    }

    /// The windows of the start are there.
    pub fn started(&mut self, now: Instant) {
        self.calm = Some(now + CALM);
    }

    /// A click in the dock on this output starts the app.
    pub fn launch(&mut self, app: &str, output: Option<&str>, running: bool, now: Instant) {
        if self.on_open {
            let hops = if running { RUNNING_HOPS } else { LAUNCH_HOPS };
            let outputs: Vec<_> = output.map(Into::into).into_iter().collect();
            self.begin(app, &outputs, hops, true, now);
        }
    }

    /// An app has its first window, which is on these outputs.
    pub fn opened(&mut self, app: &str, outputs: &[String], now: Instant) {
        if self.on_open && self.calm.is_some_and(|calm| now >= calm) {
            self.begin(app, outputs, OUTSIDE_HOPS, false, now);
        }
    }

    /// A window on these outputs asks for attention.
    pub fn asks(&mut self, app: &str, outputs: &[String], now: Instant) {
        self.begin(app, outputs, ATTENTION_HOPS, false, now);
        // Another of its windows may have been first, elsewhere.
        let Some(bounce) = self.all.get_mut(app) else {
            return;
        };
        if outputs.is_empty() {
            bounce.outputs = None;
        } else if let Some(on) = &mut bounce.outputs {
            for output in outputs {
                if !on.contains(output) {
                    on.push(output.clone());
                }
            }
        }
    }

    /// The app is there, or does not start: its icon comes down.
    pub fn land(&mut self, app: &str, now: Instant) {
        if let Some(bounce) = self.all.get_mut(app).filter(|bounce| bounce.launching) {
            bounce.until = bounce.until.min(end_of_hop(bounce.age(now)));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// How high the app's icon is in the dock on this output, from 0 to 1.
    /// `None` if it does not bounce, which is not the same as being down.
    pub fn lift(&self, app: &str, output: Option<&str>, now: Instant) -> Option<f32> {
        let bounce = self.all.get(app)?;
        let here = match (&bounce.outputs, output) {
            (Some(outputs), Some(output)) => outputs.iter().any(|on| on == output),
            _ => true,
        };
        let age = bounce.age(now);
        (here && age < bounce.until).then(|| lift(age, 1.0))
    }

    /// Those that are over must not keep the next one from starting.
    pub fn forget_old(&mut self, now: Instant) {
        self.all.retain(|_, bounce| bounce.age(now) < bounce.until);
    }

    /// One that bounces already goes on as it does.
    fn begin(&mut self, app: &str, outputs: &[String], hops: u8, launching: bool, now: Instant) {
        self.forget_old(now);
        if !self.all.contains_key(app) {
            // A window on no known output is in every dock.
            let some = self.by_output && !outputs.is_empty();
            let bounce = Bounce {
                start: now,
                until: f32::from(hops) * HOP_SECONDS,
                launching,
                outputs: some.then(|| outputs.to_vec()),
            };
            self.all.insert(app.to_owned(), bounce);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, hops: f32) -> Instant {
        start + Duration::from_secs_f32(hops * HOP_SECONDS)
    }

    /// After how many hops it is over.
    fn hops(bounces: &Bounces, app: &str, start: Instant) -> u8 {
        let bounces_at = |hops: f32| bounces.lift(app, None, at(start, hops)).is_some();
        let count = (0..40u8).take_while(|&hop| bounces_at(f32::from(hop) + 0.98));
        let count = count.map(|hop| hop + 1).last().unwrap_or(0);
        assert!(!bounces_at(f32::from(count) + 0.02), "it ends on the bar");
        count
    }

    fn new() -> (Bounces, Instant) {
        let start = Instant::now();
        let mut bounces = Bounces::new(true, false);
        bounces.started(start);
        (bounces, start + CALM)
    }

    #[test]
    fn each_reason_has_its_number_of_hops() {
        let (mut bounces, now) = new();
        bounces.launch("a", None, false, now);
        bounces.launch("b", None, true, now);
        bounces.opened("c", &[], now);
        bounces.asks("d", &[], now);
        for (app, expected) in [("a", 15), ("b", 2), ("c", 1), ("d", 3), ("e", 0)] {
            assert_eq!(hops(&bounces, app, now), expected, "{app}");
        }
        // Down is not over.
        assert_eq!(bounces.lift("a", None, now), Some(0.0));
        let top = bounces.lift("a", None, at(now, 0.5)).unwrap_or_default();
        assert!((top - 1.0).abs() < 1e-3);
    }

    #[test]
    fn it_comes_down_when_the_window_is_there() {
        let (mut bounces, now) = new();
        bounces.launch("a", None, false, now);
        bounces.land("a", at(now, 3.2));
        assert_eq!(hops(&bounces, "a", now), 4);
        // No later than it would have.
        bounces.launch("b", None, true, now);
        bounces.land("b", at(now, 2.1));
        assert_eq!(hops(&bounces, "b", now), 2);
        // The other ones have their number whatever comes.
        bounces.asks("c", &[], now);
        bounces.land("c", at(now, 0.5));
        assert_eq!(hops(&bounces, "c", now), 3);
    }

    #[test]
    fn a_bounce_is_not_started_again_until_it_is_over() {
        let (mut bounces, now) = new();
        bounces.opened("a", &[], now);
        bounces.asks("a", &[], at(now, 0.5));
        assert_eq!(hops(&bounces, "a", now), 1);
        // Though nobody has asked for a frame since.
        let later = at(now, 1.5);
        bounces.asks("a", &[], later);
        assert_eq!(hops(&bounces, "a", later), 3);
        bounces.forget_old(at(later, 3.1));
        assert!(bounces.is_empty());
    }

    #[test]
    fn the_settings_are_about_opening_only() {
        let now = Instant::now();
        let mut bounces = Bounces::new(false, false);
        bounces.started(now);
        let now = now + CALM;
        bounces.launch("a", None, false, now);
        bounces.opened("b", &[], now);
        assert!(bounces.is_empty());
        bounces.asks("c", &[], now);
        assert_eq!(hops(&bounces, "c", now), 3);
    }

    #[test]
    fn a_restored_session_does_not_bounce() {
        let start = Instant::now();
        let mut bounces = Bounces::new(true, false);
        bounces.opened("a", &[], start);
        bounces.started(start);
        bounces.opened("a", &[], start + CALM / 2);
        assert!(bounces.is_empty());
        // What the user does is something else.
        bounces.launch("b", None, false, start);
        assert!(!bounces.is_empty());
        bounces.opened("a", &[], start + CALM);
        assert!(bounces.lift("a", None, start + CALM).is_some());
    }

    #[test]
    fn one_that_asks_elsewhere_bounces_there_too() {
        let now = Instant::now();
        let mut bounces = Bounces::new(true, true);
        let on = |bounces: &Bounces, output| bounces.lift("a", Some(output), now).is_some();
        bounces.asks("a", &["DP-1".to_owned()], now);
        assert!(on(&bounces, "DP-1") && !on(&bounces, "DP-2"));
        bounces.asks("a", &["DP-2".to_owned()], now);
        assert!(on(&bounces, "DP-1") && on(&bounces, "DP-2"));
        assert!(!on(&bounces, "DP-3"));
        bounces.asks("a", &[], now);
        assert!(on(&bounces, "DP-3"));
    }

    #[test]
    fn docks_with_other_apps_bounce_apart() {
        let now = Instant::now();
        let one = ["DP-1".to_owned()];
        for (by_output, elsewhere) in [(true, false), (false, true)] {
            let mut bounces = Bounces::new(true, by_output);
            bounces.launch("a", Some("DP-1"), false, now);
            bounces.asks("b", &one, now);
            bounces.asks("c", &[], now);
            let on = |app, output| bounces.lift(app, output, now).is_some();
            for app in ["a", "b"] {
                assert!(on(app, Some("DP-1")) && on(app, None));
                assert_eq!(on(app, Some("DP-2")), elsewhere);
            }
            assert!(on("c", Some("DP-2")));
        }
    }
}
