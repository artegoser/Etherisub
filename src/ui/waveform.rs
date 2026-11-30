use std::sync::Arc;
use std::time::Instant;

use gpui::{Bounds, PathBuilder, Pixels, Window, point, rgba};

use super::drawing::pixel_line;
use super::theme::Palette;
use super::timeline::Axis;
use crate::media::Waveform;

struct Envelope {
    source: Arc<Vec<f32>>,
    levels: Vec<Vec<f32>>,
}

impl Envelope {
    fn new(source: Arc<Vec<f32>>) -> Self {
        let mut levels: Vec<Vec<f32>> = Vec::new();
        let mut previous = source.as_slice();
        while previous.len() > 1 {
            levels.push(
                previous
                    .chunks(2)
                    .map(|pair| pair.iter().copied().fold(0.0, f32::max))
                    .collect(),
            );
            previous = levels.last().unwrap();
        }
        Self { source, levels }
    }

    fn level(&self, index: usize) -> &[f32] {
        if index == 0 {
            &self.source
        } else {
            &self.levels[index - 1]
        }
    }

    fn sample(&self, level: usize, index: f64) -> f32 {
        let values = self.level(level);
        let position = (index / (1_usize << level) as f64).clamp(0.0, (values.len() - 1) as f64);
        let first = position.floor() as usize;
        let next = (first + 1).min(values.len() - 1);
        values[first] + (values[next] - values[first]) * position.fract() as f32
    }

    fn peak(&self, from: f64, to: f64) -> f32 {
        let mut max = self.sample(0, from).max(self.sample(0, to));
        let mut start = from.ceil() as usize;
        let mut end = (to.ceil() as usize).min(self.source.len());
        let mut level = 0;
        while start < end {
            let peaks = self.level(level);
            if !start.is_multiple_of(2) {
                max = max.max(peaks[start]);
                start += 1;
            }
            if !end.is_multiple_of(2) {
                end -= 1;
                max = max.max(peaks[end]);
            }
            level += 1;
            start /= 2;
            end /= 2;
        }
        max
    }

    fn detail(&self, samples_per_column: f64) -> (usize, f32) {
        let detail = samples_per_column
            .log2()
            .clamp(0.0, self.levels.len() as f64);
        (detail.floor() as usize, detail.fract() as f32)
    }
}

#[derive(Default)]
pub(super) struct Renderer {
    envelope: Option<Envelope>,
    gain: Option<(f32, Instant)>,
}

impl Renderer {
    pub fn paint(
        &mut self,
        axis: Axis,
        signal: Bounds<Pixels>,
        source: &Waveform,
        window: &mut Window,
        p: Palette,
    ) {
        let center = signal.center().y;
        pixel_line(
            window,
            point(signal.left(), center),
            point(signal.right(), center),
            p.line,
            1.0,
        );
        if source.peaks.is_empty() || source.bins_per_second <= 0.0 {
            return;
        }

        let samples = source.bins_per_second;
        let first = axis.view.start * samples;
        let end = (axis.view.end() * samples).min(source.peaks.len() as f64);
        if end <= first {
            return;
        }
        if self
            .envelope
            .as_ref()
            .is_none_or(|env| !Arc::ptr_eq(&env.source, &source.peaks))
        {
            self.envelope = Some(Envelope::new(source.peaks.clone()));
        }

        let env = self.envelope.as_ref().unwrap();
        let pixels_per_point = f64::from(window.scale_factor());
        let samples_per_column = axis.view.span * samples * (2.0 / pixels_per_point) / axis.width();
        let (detail, blend) = env.detail(samples_per_column);
        let next_detail = (detail + 1).min(env.levels.len());
        let stride = (1_usize << detail) as f64;
        let peak = env.peak(first, end);
        let target = peak.max(0.02).recip();
        let now = Instant::now();
        let gain = self.gain.map_or(target, |(gain, updated)| {
            let elapsed = (now - updated).as_secs_f32().min(0.033);
            if (gain - target).abs() <= target * 0.004 {
                target
            } else {
                gain + (target - gain) * (1.0 - (-elapsed / 0.075).exp())
            }
        });
        self.gain = Some((gain, now));
        if gain != target {
            window.request_animation_frame();
        }

        // Align the vertices to audio samples. At the next detail level, the
        // finer vertices already lie on the coarser envelope.
        let start_bin = (first / stride).floor() as usize + 1;
        let end_bin = (end / stride).ceil() as usize;
        let points: Vec<_> = std::iter::once(first)
            .chain((start_bin..end_bin).map(|index| index as f64 * stride))
            .chain(std::iter::once(end))
            .map(|index| {
                let a = env.sample(detail, index);
                let b = env.sample(next_detail, index);
                let peak = a + (b - a) * blend;
                let amplitude = (peak * gain).min(1.0);
                (
                    axis.x(index / samples),
                    signal.size.height * amplitude * 0.48,
                )
            })
            .collect();
        let &(x, height) = &points[0];
        let mut path = PathBuilder::fill();
        path.move_to(point(x, center - height));
        for &(x, height) in &points[1..] {
            path.line_to(point(x, center - height));
        }
        for &(x, height) in points.iter().rev() {
            path.line_to(point(x, center + height));
        }
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, rgba((p.wave << 8) | 0x99));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Envelope;
    use std::sync::Arc;

    #[test]
    fn envelope_interpolates_and_keeps_peaks_in_visible_ranges() {
        let env = Envelope::new(Arc::new(vec![0.0, 1.0, 0.0, 0.5, 0.0]));
        assert!((env.peak(0.25, 0.40) - 0.40).abs() < 1e-6);
        assert!((env.peak(1.25, 1.40) - 0.75).abs() < 1e-6);
        assert_eq!(env.peak(0.0, 5.0), 1.0);
        assert_eq!(env.peak(2.0, 5.0), 0.5);
        assert_eq!(env.peak(4.0, 5.0), 0.0);
        assert_eq!(env.level(1), &[1.0, 0.5, 0.0]);
        assert_eq!(env.sample(1, 1.0), 0.75);
    }
}
