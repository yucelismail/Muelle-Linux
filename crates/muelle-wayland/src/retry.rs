//! When to put back a surface that the compositor closed.

use std::time::Duration;

const FIRST_DELAY: Duration = Duration::from_millis(250);
const ATTEMPTS: u32 = 5;
/// A surface that stayed this long was fine; its end starts a new count.
const SETTLED: Duration = Duration::from_secs(10);

/// Bounds the attempts: a compositor that refuses the surface closes every
/// new one too, and putting it back at once would never end.
#[derive(Debug, Default)]
pub(crate) struct Retry {
    made: u32,
}

impl Retry {
    /// How long to wait before the next attempt, after a surface that lived
    /// for `lived` was closed. `None` once there were too many in a row.
    pub fn after(&mut self, lived: Duration) -> Option<Duration> {
        if lived >= SETTLED {
            self.made = 0;
        }
        if self.made == ATTEMPTS {
            return None;
        }
        let delay = FIRST_DELAY * 2_u32.pow(self.made);
        self.made += 1;
        Some(delay)
    }

    /// The outputs changed, so the reason to give up may be gone.
    pub fn reset(&mut self) {
        self.made = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: Duration = Duration::from_millis(5);

    #[test]
    fn attempts_slow_down_and_end() {
        let mut retry = Retry::default();
        let delays: Vec<_> = std::iter::from_fn(|| retry.after(SHORT))
            .take(20)
            .map(|delay| delay.as_millis())
            .collect();
        assert_eq!(delays, [250, 500, 1000, 2000, 4000]);
        assert_eq!(retry.after(SHORT), None);
    }

    #[test]
    fn a_surface_that_lasted_starts_a_new_count() {
        let mut retry = Retry::default();
        while retry.after(SHORT).is_some() {}
        assert_eq!(retry.after(SETTLED), Some(FIRST_DELAY));
        assert_eq!(retry.after(SHORT), Some(FIRST_DELAY * 2));
    }

    #[test]
    fn a_new_output_starts_a_new_count() {
        let mut retry = Retry::default();
        while retry.after(SHORT).is_some() {}
        retry.reset();
        assert_eq!(retry.after(SHORT), Some(FIRST_DELAY));
    }
}
