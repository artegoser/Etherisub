use std::time::Instant;

use crate::model::Project;

const SECONDS: f32 = 0.14;

#[derive(Clone, Copy)]
struct Slide {
    from: f32,
    to: f32,
    started: Instant,
}

impl Slide {
    fn at(row: usize, now: Instant) -> Self {
        Self {
            from: row as f32,
            to: row as f32,
            started: now,
        }
    }

    fn sample(self, now: Instant) -> f32 {
        let t = (now.saturating_duration_since(self.started).as_secs_f32() / SECONDS).min(1.0);
        self.to + (self.from - self.to) * (1.0 - t).powi(3)
    }

    fn retarget(&mut self, row: usize, now: Instant) {
        if self.to != row as f32 {
            *self = Self {
                from: self.sample(now),
                to: row as f32,
                started: now,
            };
        }
    }

    fn moving(self, now: Instant) -> bool {
        self.sample(now) != self.to
    }
}

#[derive(Default)]
pub(in crate::ui) struct DragMotion {
    rows: Vec<Slide>,
    clip: Option<(u64, Slide)>,
    pub scene: Option<Project>,
}

impl DragMotion {
    fn ensure_rows(&mut self, count: usize, now: Instant) {
        if self.rows.len() != count {
            self.rows = (0..count).map(|row| Slide::at(row, now)).collect();
        }
    }

    pub fn preview_rows(&mut self, count: usize, from: usize, to: usize, now: Instant) {
        self.ensure_rows(count, now);
        let mut order: Vec<_> = (0..count).collect();
        order.remove(from);
        order.insert(to, from);
        for (row, old) in order.into_iter().enumerate() {
            self.rows[old].retarget(row, now);
        }
    }

    pub fn open_row(&mut self, count: usize, top: bool, now: Instant) {
        self.ensure_rows(count, now);
        for (row, slide) in self.rows.iter_mut().enumerate() {
            slide.retarget(row + usize::from(top), now);
        }
    }

    pub fn commit_new_row(&mut self, top: bool, now: Instant) {
        let row = if top { 0 } else { self.rows.len() };
        self.rows.insert(row, Slide::at(row, now));
    }

    pub fn commit_rows(&mut self, from: usize, to: usize) {
        if from != to && from < self.rows.len() && to < self.rows.len() {
            let previous = self.rows.remove(from);
            self.rows.insert(to, previous);
        }
    }

    pub fn restore_rows(&mut self, now: Instant) {
        for (row, slide) in self.rows.iter_mut().enumerate() {
            slide.retarget(row, now);
        }
    }

    pub fn preview_clip(&mut self, id: u64, from: usize, to: usize, now: Instant) {
        let (cue, slide) = self.clip.get_or_insert((id, Slide::at(from, now)));
        if *cue != id {
            (*cue, *slide) = (id, Slide::at(from, now));
        }
        slide.retarget(to, now);
    }

    pub fn frame(&self, count: usize, now: Instant) -> (Vec<f32>, Option<(u64, f32)>, bool) {
        let mut moving = false;
        let rows = if self.rows.len() == count {
            self.rows
                .iter()
                .map(|&slide| {
                    moving |= slide.moving(now);
                    slide.sample(now)
                })
                .collect()
        } else {
            (0..count).map(|row| row as f32).collect()
        };
        let clip = self.clip.and_then(|(id, slide)| {
            if slide.moving(now) {
                moving = true;
                Some((id, slide.sample(now)))
            } else {
                None
            }
        });
        (rows, clip, moving)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn drag_retargets_the_visible_rows_and_commits_without_jumping() {
        let now = Instant::now();
        let during = now + Duration::from_millis(55);
        let mut motion = DragMotion::default();
        motion.preview_rows(4, 0, 3, now);
        let (rows, _, moving) = motion.frame(4, during);
        assert!(moving && (0.0..3.0).contains(&rows[0]));
        motion.preview_rows(4, 0, 2, during);
        assert_eq!(motion.frame(4, during).0, rows);

        motion.commit_rows(0, 2);
        assert_eq!(
            motion.frame(4, during).0,
            [rows[1], rows[2], rows[0], rows[3]]
        );
        let (rows, _, moving) = motion.frame(4, during + Duration::from_secs(1));
        assert_eq!(rows, [0.0, 1.0, 2.0, 3.0]);
        assert!(!moving);
    }
}
