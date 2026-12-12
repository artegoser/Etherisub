use std::time::Instant;

use gpui::{Bounds, PathBuilder, Pixels, Window, point, rgba};

use super::drawing::pixel_line;
use super::theme::Palette;
use super::timeline::Axis;
use crate::media::Waveform;

#[derive(Default)]
pub(super) struct Renderer {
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
        let first = (axis.view.start * samples).max(0.);
        let end = (axis.view.end() * samples).min(source.peaks.len() as f64);
        if end <= first {
            return;
        }
        let env = &source.peaks;
        let pixels_per_point = f64::from(window.scale_factor());
        let samples_per_column = axis.view.span * samples * (2.0 / pixels_per_point) / axis.width();
        let (detail, blend) = env.detail(samples_per_column);
        let next_detail = (detail + 1).min(env.coarsest_level());
        let stride = (1_usize << detail) as f64;
        let peak = env.peak(0.0, env.len() as f64);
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
