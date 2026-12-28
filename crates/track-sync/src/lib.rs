//! Align audio and subtitle activity, with optional local subtitle corrections.

mod network;
mod speech;

const SAMPLE_RATE: u32 = 16_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Method {
    #[default]
    Subaligner,
    Classic,
}

impl Method {
    pub fn sample_rate(self) -> u32 {
        match self {
            Self::Subaligner => SAMPLE_RATE,
            Self::Classic => 8_000,
        }
    }
}

const FRAMES_PER_SECOND: usize = 50;
const COARSE_STEP: usize = 10;
const MAX_SHIFT: isize = 120 * FRAMES_PER_SECOND as isize;
const MIN_OVERLAP: usize = 3 * FRAMES_PER_SECOND;

/// A shift in 20 ms frames, to be added to the target track's timestamps.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Offset(i32);

impl Offset {
    pub fn milliseconds(self) -> i32 {
        self.0 * (1000 / FRAMES_PER_SECOND as i32)
    }
}

/// Collects compact audio features in the media timeline's sample coordinates.
pub struct AudioFeatures {
    speech: Option<speech::SpeechFeatures>,
    stride: usize,
    bands: Vec<[f32; 3]>,
    energy: [f32; 3],
    low: f32,
    mid: f32,
    cursor: usize,
}

impl AudioFeatures {
    pub fn new(method: Method) -> Self {
        Self {
            speech: (method == Method::Subaligner).then(speech::SpeechFeatures::default),
            stride: method.sample_rate() as usize / FRAMES_PER_SECOND,
            bands: Vec::new(),
            energy: [0.; 3],
            low: 0.,
            mid: 0.,
            cursor: 0,
        }
    }

    /// Interleaved stereo at the method's sample rate, with zero at the media origin.
    pub fn push(&mut self, start: i64, samples: &[[f32; 2]]) {
        let skip = (self.cursor as i64).saturating_sub(start);
        let skip = skip.max(0).min(samples.len() as i64) as usize;
        if skip == samples.len() {
            return;
        }
        let start = (start + skip as i64) as usize;
        while self.cursor < start && !self.cursor.is_multiple_of(self.stride) {
            self.sample(0.0);
        }
        if self.cursor < start {
            let first = start / self.stride;
            self.bands.resize(first, [0.0; 3]);
            if let Some(speech) = &mut self.speech {
                speech.silence(first * self.stride - self.cursor);
            }
            self.cursor = first * self.stride;
            self.low = 0.0;
            self.mid = 0.0;
            while self.cursor < start {
                self.sample(0.0);
            }
        }
        for &[left, right] in &samples[skip..] {
            let center = (left + right) * 0.5;
            self.sample(if center.is_finite() {
                center.clamp(-2.0, 2.0)
            } else {
                0.0
            });
        }
    }

    fn sample(&mut self, center: f32) {
        if let Some(speech) = &mut self.speech {
            speech.push(center);
        }
        self.low += (center - self.low) * 0.13;
        self.mid += (center - self.mid) * 0.62;
        for (sum, band) in
            self.energy
                .iter_mut()
                .zip([self.low, self.mid - self.low, center - self.mid])
        {
            *sum += band * band;
        }
        self.cursor += 1;
        if self.cursor.is_multiple_of(self.stride) {
            self.bands
                .push(self.energy.map(|sum| sum / self.stride as f32));
            self.energy = [0.0; 3];
        }
    }

    pub fn finish(mut self) -> AudioActivity {
        if !self.cursor.is_multiple_of(self.stride) {
            self.bands
                .push(self.energy.map(|sum| sum / self.stride as f32));
        }
        if let Some(speech) = self.speech {
            // The network emits one score per 40 ms. Keep both alignment grids at
            // 20 ms and mask digital silence (a centered MFCC can score as speech).
            let scores = speech.probabilities();
            let dialogue = self
                .bands
                .iter()
                .enumerate()
                .map(|(i, bands)| {
                    if bands.iter().sum::<f32>() < 1e-9 {
                        0.
                    } else {
                        scores
                            .get(i / 2)
                            .or_else(|| scores.last())
                            .copied()
                            .unwrap_or_default()
                    }
                })
                .collect();
            return AudioActivity {
                spectrum: None,
                dialogue,
            };
        }
        let mut dialogue = self
            .bands
            .iter()
            .map(|&[low, mid, high]| (mid + 0.55 * high) * (mid / (low + mid + high + 1e-8)).sqrt())
            .collect::<Vec<_>>();
        let mut levels = dialogue.clone();
        let floor = percentile(&mut levels, 15).max(1e-7);
        let peak = percentile(&mut levels, 90).max(floor * 10.0);
        let range = (peak / floor).ln();
        for frame in &mut dialogue {
            *frame = ((*frame / floor).ln() / range).clamp(0.0, 1.0);
        }
        let spectrum = self
            .bands
            .into_iter()
            .map(|bands| bands.map(|band| (band * 1e5).ln_1p()))
            .collect();
        AudioActivity {
            spectrum: Some(spectrum),
            dialogue,
        }
    }
}

fn percentile(values: &mut [f32], percent: usize) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let index = (values.len() - 1) * percent / 100;
    *values.select_nth_unstable_by(index, f32::total_cmp).1
}

pub struct AudioActivity {
    spectrum: Option<Vec<[f32; 3]>>,
    dialogue: Vec<f32>,
}

#[derive(Debug)]
pub struct Alignment {
    pub global: Offset,
    pub sections: Vec<Section>,
}

#[derive(Debug)]
pub struct Section {
    pub start: f64,
    pub end: f64,
    pub offset: Offset,
}

impl AudioActivity {
    /// Dialogue scores in chronological order, one per 20 ms analysis frame.
    pub fn dialogue_scores(&self) -> &[f32] {
        &self.dialogue
    }

    pub fn align_audio(&self, target: &Self) -> Option<Offset> {
        self.spectrum
            .as_ref()
            .zip(target.spectrum.as_ref())
            .and_then(|(a, b)| estimate(a, b, 0.43))
            .or_else(|| estimate(&self.dialogue, &target.dialogue, 0.52))
    }

    pub fn align_subtitles(&self, cues: impl IntoIterator<Item = (f64, f64)>) -> Option<Offset> {
        let target = self.subtitle_activity(cues);
        estimate(&self.dialogue, &target, 0.24)
    }

    fn subtitle_activity(&self, cues: impl IntoIterator<Item = (f64, f64)>) -> Vec<f32> {
        let mut target = vec![0.0_f32; self.dialogue.len() + MAX_SHIFT as usize];
        let mut end = 0;
        for (start, stop) in cues {
            let start = ((start * FRAMES_PER_SECOND as f64).round() as usize).min(target.len());
            let stop = ((stop * FRAMES_PER_SECOND as f64).round() as usize).min(target.len());
            if stop > start {
                target[start..stop].fill(1.0);
                end = end.max(stop);
            }
        }
        target.truncate(end.max(self.dialogue.len()));
        target
    }

    /// Keep a common offset across overlapping captions. Only refine on
    /// either side of a pause long enough to absorb both local adjustments.
    pub fn align_sections(&self, mut cues: Vec<(f64, f64)>) -> Option<Alignment> {
        cues.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let target = self.subtitle_activity(cues.iter().copied());
        let global = estimate(&self.dialogue, &target, 0.24)?;
        let mut sections = Vec::new();
        let mut first = 0;
        let mut end = 0.0_f64;
        for (i, &(_, stop)) in cues.iter().enumerate() {
            end = end.max(stop);
            let start = cues[first].0;
            if cues
                .get(i + 1)
                .is_some_and(|next| next.0 - end < 2.5 || end - start < 12.)
            {
                continue;
            }
            if i + 1 - first >= 3
                && let Some(offset) = self.refine(&target, start, end, global)
            {
                sections.push(Section { start, end, offset });
            }
            first = i + 1;
        }
        Some(Alignment { global, sections })
    }

    fn refine(&self, target: &[f32], start: f64, end: f64, global: Offset) -> Option<Offset> {
        let radius = FRAMES_PER_SECOND as isize;
        let center = global.0 as isize;
        let from = ((start * FRAMES_PER_SECOND as f64).round() as isize - radius)
            .max(0)
            .max(radius - center);
        let to = ((end * FRAMES_PER_SECOND as f64).round() as isize)
            .saturating_add(radius)
            .min(target.len() as isize)
            .min(self.dialogue.len() as isize - center - radius);
        if to - from < MIN_OVERLAP as isize {
            return None;
        }
        let window = &target[from as usize..to as usize];
        let similarity = |offset: isize| {
            let at = (from + offset) as usize;
            score(
                &self.dialogue[at..at + window.len()],
                window,
                0,
                MIN_OVERLAP,
            )
        };
        let initial = similarity(center)?;
        let scores: Vec<_> = (center - radius..=center + radius)
            .filter_map(|offset| Some((offset, similarity(offset)?)))
            .collect();
        let &(best, value) = scores.iter().max_by(|a, b| a.1.total_cmp(&b.1))?;
        // Weak evidence, competing peaks and tiny improvements stay global.
        if value < 0.50
            || value - initial < 0.055
            || scores
                .iter()
                .any(|&(at, other)| at.abs_diff(best) > COARSE_STEP && value - other < 0.025)
        {
            return None;
        }
        Some(Offset(best as i32))
    }
}

trait Features: Copy + Default {
    fn channels(self) -> [f32; 3];
    fn average(frames: &[Self]) -> Self;
}

impl Features for f32 {
    fn channels(self) -> [f32; 3] {
        [self, 0.0, 0.0]
    }

    fn average(frames: &[Self]) -> Self {
        frames.iter().sum::<f32>() / frames.len() as f32
    }
}

impl Features for [f32; 3] {
    fn channels(self) -> [f32; 3] {
        self
    }

    fn average(frames: &[Self]) -> Self {
        std::array::from_fn(|band| {
            frames.iter().map(|frame| frame[band]).sum::<f32>() / frames.len() as f32
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Correlation {
    x: f64,
    y: f64,
    xx: f64,
    yy: f64,
    xy: f64,
}

impl Correlation {
    fn add(&mut self, x: f32, y: f32) {
        let (x, y) = (f64::from(x), f64::from(y));
        self.x += x;
        self.y += y;
        self.xx += x * x;
        self.yy += y * y;
        self.xy += x * y;
    }

    fn coefficient(self, n: f64) -> Option<f64> {
        let vx = self.xx - self.x * self.x / n;
        let vy = self.yy - self.y * self.y / n;
        (vx > n * 1e-5 && vy > n * 1e-5).then(|| (self.xy - self.x * self.y / n) / (vx * vy).sqrt())
    }
}

fn score<F: Features>(reference: &[F], target: &[F], shift: isize, minimum: usize) -> Option<f64> {
    let i = shift.max(0) as usize;
    let j = (-shift).max(0) as usize;
    let len = reference
        .len()
        .saturating_sub(i)
        .min(target.len().saturating_sub(j));
    let shorter = reference.len().min(target.len());
    if len < minimum.max(shorter / 2) {
        return None;
    }
    let step = (len / 30_000).max(1);
    let mut bands = [Correlation::default(); 3];
    for offset in (0..len).step_by(step) {
        let x = reference[i + offset].channels();
        let y = target[j + offset].channels();
        for (band, (x, y)) in bands.iter_mut().zip(x.into_iter().zip(y)) {
            band.add(x, y);
        }
    }
    let n = len.div_ceil(step) as f64;
    let mut count = 0;
    let total = bands
        .into_iter()
        .filter_map(|band| band.coefficient(n))
        .inspect(|_| count += 1)
        .sum::<f64>();
    (count != 0).then(|| (total / f64::from(count)) * (len as f64 / shorter as f64).sqrt())
}

fn estimate<F: Features>(reference: &[F], target: &[F], minimum_score: f64) -> Option<Offset> {
    if reference.len().min(target.len()) < MIN_OVERLAP {
        return None;
    }
    let coarse = |frames: &[F]| {
        frames
            .chunks(COARSE_STEP)
            .map(F::average)
            .collect::<Vec<_>>()
    };
    let (a, b) = (coarse(reference), coarse(target));
    let max = MAX_SHIFT / COARSE_STEP as isize;
    let mut candidates = (-max..=max)
        .filter_map(|shift| {
            score(&a, &b, shift, MIN_OVERLAP / COARSE_STEP).map(|score| (shift, score))
        })
        .collect::<Vec<_>>();
    candidates.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.abs().cmp(&b.0.abs())));
    let mut peaks = Vec::new();
    for (shift, _) in candidates {
        if peaks.iter().any(|&peak: &isize| peak.abs_diff(shift) <= 3) {
            continue;
        }
        peaks.push(shift);
        if peaks.len() == 6 {
            break;
        }
    }
    let radius = COARSE_STEP as isize;
    let mut refined = peaks
        .into_iter()
        .filter_map(|peak| {
            let center = peak * radius;
            ((center - radius).max(-MAX_SHIFT)..=(center + radius).min(MAX_SHIFT))
                .filter_map(|shift| {
                    score(reference, target, shift, MIN_OVERLAP).map(|score| (shift, score))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.abs().cmp(&a.0.abs())))
        })
        .collect::<Vec<_>>();
    refined.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.abs().cmp(&b.0.abs())));
    let &(shift, similarity) = refined.first()?;
    if similarity < minimum_score
        || refined.iter().skip(1).any(|&(alternative, score)| {
            alternative.abs_diff(shift) > 2 * COARSE_STEP && similarity - score < 0.025
        })
    {
        return None;
    }
    Some(Offset(shift as i32))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audio(delay: usize, pitch: f32) -> AudioActivity {
        let mut features = AudioFeatures::new(Method::Subaligner);
        let mut frames = vec![[0.0; 2]; 18 * SAMPLE_RATE as usize];
        for (start, end) in [
            (0.8, 1.4),
            (2.1, 4.1),
            (6.2, 6.7),
            (7.7, 9.3),
            (10.4, 12.5),
            (14.2, 15.1),
        ] {
            let start = (start * SAMPLE_RATE as f32) as usize;
            let end = (end * SAMPLE_RATE as f32) as usize;
            for (i, sample) in frames[start..end].iter_mut().enumerate() {
                let t = i as f32 / SAMPLE_RATE as f32;
                let wave = (t * pitch * std::f32::consts::TAU).sin() * 0.25;
                *sample = [wave; 2];
            }
        }
        for (i, chunk) in frames.chunks(321).enumerate() {
            features.push((delay + i * 321) as i64, chunk);
        }
        features.finish()
    }

    #[test]
    fn second_pass_corrects_local_drift_without_moving_aligned_sections() {
        let mut dialogue = vec![0.; 80 * FRAMES_PER_SECOND];
        let mut cues = Vec::new();
        for section in 0..4 {
            for (a, b) in [(1, 2), (4, 6), (8, 9), (10, 11), (12, 14)] {
                let start = section * 20 + a;
                let end = section * 20 + b;
                dialogue[start * FRAMES_PER_SECOND..end * FRAMES_PER_SECOND].fill(1.);
                let delay = if section == 2 { 1.4 } else { 1. };
                cues.push((start as f64 + delay, end as f64 + delay));
            }
        }
        let audio = AudioActivity {
            spectrum: None,
            dialogue,
        };
        let alignment = audio.align_sections(cues).unwrap();
        assert_eq!(alignment.global.milliseconds(), -1000);
        assert_eq!(alignment.sections.len(), 1);
        assert_eq!(alignment.sections[0].offset.milliseconds(), -1400);
        assert!(alignment.sections[0].start > 40. && alignment.sections[0].end < 60.);
        assert!(audio.align_sections(vec![]).is_none());
    }

    #[test]
    fn detects_signed_audio_delays_and_rejects_silence() {
        let reference = audio(0, 440.0);
        let delayed = audio(SAMPLE_RATE as usize * 2, 440.0);
        assert_eq!(
            reference.align_audio(&delayed).unwrap().milliseconds(),
            -2000
        );
        assert_eq!(
            delayed.align_audio(&reference).unwrap().milliseconds(),
            2000
        );
        let mut silence = AudioFeatures::new(Method::Subaligner);
        silence.push(0, &vec![[0.0; 2]; 6 * SAMPLE_RATE as usize]);
        assert!(reference.align_audio(&silence.finish()).is_none());
    }

    #[test]
    fn audio_alignment_works_when_speech_energy_has_a_different_pitch() {
        let reference = audio(0, 440.0);
        let target = audio(SAMPLE_RATE as usize, 620.0);
        let shift = reference.align_audio(&target).unwrap().milliseconds();
        assert!((shift + 1000).abs() <= 20);
    }

    #[test]
    fn aligns_subtitle_activity_to_speech_with_overlapping_cues() {
        let reference = audio(0, 440.0);
        let actual = [
            (0.8, 1.4),
            (2.1, 3.2),
            (2.8, 4.1),
            (6.2, 6.7),
            (7.7, 9.3),
            (10.4, 12.5),
            (14.2, 15.1),
        ];
        let offset = reference
            .align_subtitles(actual.map(|(start, end)| (start + 1.2, end + 1.2)))
            .unwrap();
        assert!((offset.milliseconds() + 1200).abs() <= 20);
        assert!(reference.align_subtitles([]).is_none());
    }
}
