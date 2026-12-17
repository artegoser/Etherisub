use std::{collections::BTreeMap, time::Instant};

/// The clip for each tab run is a fraction of its full width. Keeping the
/// displayed fractions lets a second click reverse a partially open group.
#[derive(Default)]
pub(super) struct Reveal {
    from: BTreeMap<String, f32>,
    started: Option<Instant>,
    progress: f32,
}

impl Reveal {
    pub(super) fn fraction(&self, name: &str, expanded: bool) -> f32 {
        let target = if expanded { 1. } else { 0. };
        if self.started.is_none() {
            return target;
        }
        let start = self.from.get(name).copied().unwrap_or_default();
        start + (target - start) * self.progress
    }

    pub(super) fn begin(&mut self, open: Option<&str>, now: Instant) {
        if let Some(name) = open {
            self.from.entry(name.to_owned()).or_default();
        }
        let progress = if self.started.is_none() {
            1.
        } else {
            self.progress
        };
        self.from.retain(|name, fraction| {
            let target = if open == Some(name) { 1. } else { 0. };
            *fraction += (target - *fraction) * progress;
            *fraction > 0.001
        });
        self.progress = 0.;
        self.started = Some(now);
    }

    pub(super) fn advance(&mut self, now: Instant, opening: bool) -> bool {
        let Some(started) = self.started else {
            return false;
        };
        let duration = if opening { 0.205 } else { 0.155 };
        let t = (now.duration_since(started).as_secs_f32() / duration).min(1.);
        self.progress = 1. - (1. - t).powi(3);
        if t >= 1. {
            self.from.clear();
            self.started = None;
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn switching_and_reversing_keep_the_current_tab_widths() {
        let mut reveal = Reveal::default();
        let now = Instant::now();
        reveal.begin(Some("A"), now);
        let mid = now + Duration::from_millis(55);
        assert!(reveal.advance(mid, true));
        let a = reveal.fraction("A", false);
        let b = reveal.fraction("B", true);
        assert!(a > 0. && a < 1.);
        assert!((a + b - 1.).abs() < 0.001);
        reveal.begin(Some("B"), mid);
        assert_eq!(a, reveal.fraction("A", true));
        assert_eq!(b, reveal.fraction("B", false));
        assert!(!reveal.advance(mid + Duration::from_millis(210), true));
        assert_eq!(1., reveal.fraction("A", true));
        assert_eq!(0., reveal.fraction("B", false));
    }

    #[test]
    fn collapsing_then_reopening_does_not_jump() {
        let mut reveal = Reveal::default();
        let now = Instant::now();
        reveal.begin(Some("A"), now);
        let mid = now + Duration::from_millis(50);
        assert!(reveal.advance(mid, false));
        let width = reveal.fraction("A", false);
        reveal.begin(None, mid);
        assert_eq!(width, reveal.fraction("A", true));
        assert!(!reveal.advance(mid + Duration::from_millis(220), true));
        reveal.begin(Some("A"), mid + Duration::from_millis(250));
        assert!(!reveal.advance(mid + Duration::from_millis(410), false));
        assert_eq!(0., reveal.fraction("A", false));
    }
}
