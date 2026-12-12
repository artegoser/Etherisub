//! Subaligner's 16 kHz, centered Hann STFT and Slaney-normalized MFCCs.
//! Retain log mel energies until the track-wide 80 dB floor is known.

use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::{f32::consts::PI, sync::Arc};

use crate::{SAMPLE_RATE, network::Network};

const FFT: usize = 2048;
const HOP: usize = 512;
const BANDS: usize = 128;
const COEFFS: usize = 13;
type Mel = [f32; BANDS];

pub(super) struct SpeechFeatures {
    fft: Arc<dyn Fft<f32>>,
    hann: Vec<f32>,
    input: Vec<f32>,
    buffer: Vec<Complex32>,
    scratch: Vec<Complex32>,
    filters: Vec<Vec<(usize, f32)>>,
    log_mel: Vec<Mel>,
}

impl Default for SpeechFeatures {
    fn default() -> Self {
        let fft = FftPlanner::new().plan_fft_forward(FFT);
        let scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
        let mut input = Vec::with_capacity(FFT);
        input.resize(FFT / 2, 0.);
        Self {
            fft,
            scratch,
            input,
            filters: mel_filters(),
            hann: (0..FFT)
                .map(|i| (PI * i as f32 / FFT as f32).sin().powi(2))
                .collect(),
            buffer: vec![Complex32::default(); FFT],
            log_mel: Vec::new(),
        }
    }
}

fn mel_filters() -> Vec<Vec<(usize, f32)>> {
    let log_step = 6.4_f64.ln() / 27.;
    let max = 15. + (SAMPLE_RATE as f64 / 2000.).ln() / log_step;
    let edges: Vec<_> = (0..BANDS + 2)
        .map(|i| {
            let mel = max * i as f64 / (BANDS + 1) as f64;
            if mel < 15. {
                mel * 1000. / 15.
            } else {
                1000. * ((mel - 15.) * log_step).exp()
            }
        })
        .collect();
    edges
        .windows(3)
        .map(|e| {
            (0..=FFT / 2)
                .filter_map(|bin| {
                    let f = bin as f64 * SAMPLE_RATE as f64 / FFT as f64;
                    let height = ((f - e[0]) / (e[1] - e[0])).min((e[2] - f) / (e[2] - e[1]));
                    (height > 0.).then_some((bin, (height * 2. / (e[2] - e[0])) as f32))
                })
                .collect()
        })
        .collect()
}

impl SpeechFeatures {
    pub fn push(&mut self, sample: f32) {
        self.input.push(sample);
        if self.input.len() != FFT {
            return;
        }
        for ((bin, &x), &h) in self.buffer.iter_mut().zip(&self.input).zip(&self.hann) {
            *bin = Complex32::new(h * x, 0.);
        }
        self.fft
            .process_with_scratch(&mut self.buffer, &mut self.scratch);
        self.log_mel.push(std::array::from_fn(|i| {
            let power = self.filters[i]
                .iter()
                .map(|&(bin, weight)| self.buffer[bin].norm_sqr() * weight)
                .sum::<f32>();
            10. * power.max(1e-10).log10()
        }));
        self.input.copy_within(HOP.., 0);
        self.input.truncate(FFT - HOP);
    }

    pub fn silence(&mut self, mut samples: usize) {
        // Flush the boundary, then skip the FFTs in a gap between packets.
        for _ in 0..samples.min(FFT) {
            self.push(0.);
            samples -= 1;
        }
        self.log_mel
            .resize(self.log_mel.len() + samples / HOP, [-100.; BANDS]);
        for _ in 0..samples % HOP {
            self.push(0.);
        }
    }

    fn mfcc(mut self) -> Vec<[f32; COEFFS]> {
        self.silence(FFT / 2);
        let floor = self.log_mel.iter().flatten().copied().fold(-100., f32::max) - 80.;
        let dct: [Mel; COEFFS] = std::array::from_fn(|k| {
            let gain = if k == 0 { 1. } else { 2. };
            std::array::from_fn(|i| {
                (gain / BANDS as f32).sqrt()
                    * (PI * k as f32 * (i as f32 + 0.5) / BANDS as f32).cos()
            })
        });
        self.log_mel
            .into_iter()
            .map(|mut frame| {
                for x in &mut frame {
                    *x = x.max(floor);
                }
                std::array::from_fn(|k| dct[k].iter().zip(&frame).map(|(a, b)| a * b).sum())
            })
            .collect()
    }

    pub fn probabilities(self) -> Vec<f32> {
        let frames = self.mfcc();
        if frames.len() < 3 {
            return Vec::new();
        }
        // 75 ms windows at 40 ms intervals, truncated to integer MFCC indices.
        let count = (frames.len() * HOP - 1200) / 640 + 1;
        let window = |i: usize| {
            let at = i * 640 / HOP;
            [frames[at + 1], frames[at]]
        };
        let mut mean = [[0_f64; COEFFS]; 2];
        for i in 0..count {
            for (sum, x) in mean
                .iter_mut()
                .flatten()
                .zip(window(i).into_iter().flatten())
            {
                *sum += f64::from(x);
            }
        }
        let mean = mean.map(|row| row.map(|v| (v / count as f64) as f32));
        let network = Network::load();
        let mut predictions = Vec::with_capacity(count);
        const BATCH: usize = 1024;
        for start in (0..count).step_by(BATCH) {
            let batch: Vec<_> = (start..count.min(start + BATCH))
                .map(|i| {
                    let mut w = window(i);
                    for (x, avg) in w.iter_mut().flatten().zip(mean.iter().flatten()) {
                        *x -= avg;
                    }
                    w
                })
                .collect();
            predictions.extend(network.predict(&batch));
        }
        predictions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn skipping_silence_preserves_windows_and_predictions() {
        let mut sparse = SpeechFeatures::default();
        let mut dense = SpeechFeatures::default();
        for n in [21, 513, 4000, 17081, 3] {
            for i in 0..2200 {
                let x = (i as f32 * 0.01).sin();
                dense.push(x);
                sparse.push(x);
            }
            sparse.silence(n);
            for _ in 0..n {
                dense.push(0.);
            }
        }
        assert_eq!(dense.probabilities(), sparse.probabilities());
    }

    #[test]
    fn matches_librosa_and_unfolded_keras_weights() {
        let mut features = SpeechFeatures::default();
        for i in 0..64_000 {
            features.push(if i / 7300 % 3 == 0 {
                0.
            } else {
                ((i * 37 % 1024) as f32 - 512.) / 2048.
            });
        }
        let p = features.probabilities();
        assert_eq!(p.len(), 99);
        for (i, expected) in [
            (0, 0.488664),
            (12, 0.567916),
            (18, 0.214635),
            (30, 0.393286),
            (78, 0.639272),
            (96, 0.214635),
        ] {
            assert!((p[i] - expected).abs() < 0.001, "at {i}: {}", p[i]);
        }
    }
}
