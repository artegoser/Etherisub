use std::time::Instant;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(super) struct Position {
    // Measured in tabs, so the highlight stays aligned when the window resizes.
    pub first: f32,
    pub slot: f32,
}

impl Position {
    pub(super) fn centered(active: usize, total: usize, visible: usize) -> Self {
        let first = active.saturating_sub(visible / 2).min(total - visible);
        Self {
            first: first as f32,
            slot: (active - first) as f32,
        }
    }
}

#[derive(Default)]
pub(super) struct Slide {
    group: String,
    total: usize,
    visible: usize,
    target: Position,
    shown: Position,
    origin: Position,
    started: Option<Instant>,
    elapsed: f32,
    close_origins: Vec<f32>,
}

impl Slide {
    pub(super) fn update(
        &mut self,
        group: &str,
        total: usize,
        visible: usize,
        target: Position,
        now: Instant,
    ) -> Position {
        if self.group != group || self.total != total || self.visible != visible {
            self.group = group.to_owned();
            self.total = total;
            self.visible = visible;
            self.started = None;
            self.target = target;
        } else if self.target != target {
            // Retarget from the last painted frame. A wrap or a search jump
            // should not scroll a whole season through the viewport.
            self.close_origins = (0..total).map(|rank| self.close_extent(rank)).collect();
            self.origin = self.shown;
            if (self.origin.first - target.first).abs() >= visible as f32 {
                self.origin.first = target.first + (self.origin.first - target.first).signum();
            }
            self.target = target;
            self.started = Some(now);
        }
        self.shown = target;
        if let Some(started) = self.started {
            let time = now.duration_since(started).as_secs_f32() / 0.2;
            self.elapsed = time;
            if time < 1. {
                let remaining = (1. - time).powi(2);
                self.shown.first += (self.origin.first - target.first) * remaining;
                self.shown.slot += (self.origin.slot - target.slot) * remaining;
            } else {
                self.started = None;
            }
        }
        self.shown
    }

    // Retraction finishes first. Keep each glyph's last size on interruption
    // so reversing direction never makes a half-drawn cross suddenly full size.
    pub(super) fn close_extent(&self, rank: usize) -> f32 {
        let active = rank == (self.target.first + self.target.slot) as usize;
        if !self.moving() {
            return if active { 1. } else { 0. };
        }
        let from = self.close_origins[rank];
        if active {
            let t = ((self.elapsed - 0.1) / 0.9).clamp(0., 1.);
            from + (1. - from) * t * t * (3. - 2. * t)
        } else {
            from * (1. - self.elapsed * 1.8).max(0.).powi(2)
        }
    }

    pub(super) fn moving(&self) -> bool {
        self.started.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn close_icons_retract_and_grow_without_jumping_on_reversal() {
        let mut slide = Slide::default();
        let now = Instant::now();
        let a = Position::centered(1, 5, 3);
        let b = Position::centered(2, 5, 3);
        slide.update("A", 5, 3, a, now);
        slide.update("A", 5, 3, b, now);
        assert_eq!((slide.close_extent(1), slide.close_extent(2)), (1., 0.));
        let mid = now + Duration::from_millis(80);
        slide.update("A", 5, 3, b, mid);
        let extents = (slide.close_extent(1), slide.close_extent(2));
        assert!(extents.0 > 0. && extents.0 < extents.1 && extents.1 < 1.);
        slide.update("A", 5, 3, a, mid);
        assert_eq!((slide.close_extent(1), slide.close_extent(2)), extents);
        slide.update("A", 5, 3, a, mid + Duration::from_millis(210));
        assert_eq!((slide.close_extent(1), slide.close_extent(2)), (1., 0.));
    }

    #[test]
    fn highlight_reverses_from_the_last_displayed_slot() {
        let mut slide = Slide::default();
        let now = Instant::now();
        let start = Position::centered(0, 5, 5);
        let end = Position::centered(4, 5, 5);
        assert_eq!(slide.update("A", 5, 5, start, now), start);
        assert_eq!(slide.update("A", 5, 5, end, now), start);
        let mid = now + Duration::from_millis(60);
        let shown = slide.update("A", 5, 5, end, mid);
        assert!(shown.slot > 0. && shown.slot < 4.);
        assert_eq!(slide.update("A", 5, 5, start, mid), shown);
        assert_eq!(
            slide.update("A", 5, 5, start, mid + Duration::from_millis(210)),
            start
        );
        assert!(!slide.moving());
    }

    #[test]
    fn centered_switch_scrolls_labels_and_wrap_skips_distant_tabs() {
        let mut slide = Slide::default();
        let now = Instant::now();
        let start = Position::centered(5, 24, 5);
        let end = Position::centered(6, 24, 5);
        slide.update("A", 24, 5, start, now);
        slide.update("A", 24, 5, end, now);
        let mid = now + Duration::from_millis(55);
        let shown = slide.update("A", 24, 5, end, mid);
        assert_eq!(shown.slot, 2.);
        assert!(shown.first > 3. && shown.first < 4.);
        let last = Position::centered(23, 24, 5);
        assert_eq!(slide.update("A", 24, 5, last, mid).first, 18.);
        assert_eq!(slide.update("B", 24, 5, start, mid), start);
        assert!(!slide.moving());
    }
}
