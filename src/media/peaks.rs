#[derive(Default)]
pub struct PeakEnvelope {
    source: Vec<f32>,
    levels: Vec<Vec<f32>>,
}

impl PeakEnvelope {
    pub(super) fn new(source: Vec<f32>) -> Self {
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

    pub fn len(&self) -> usize {
        self.source.len()
    }

    pub fn is_empty(&self) -> bool {
        self.source.is_empty()
    }

    pub fn coarsest_level(&self) -> usize {
        self.levels.len()
    }

    fn level(&self, index: usize) -> &[f32] {
        if index == 0 {
            &self.source
        } else {
            &self.levels[index - 1]
        }
    }

    pub fn sample(&self, level: usize, index: f64) -> f32 {
        let values = self.level(level);
        let position = (index / (1_usize << level) as f64).clamp(0.0, (values.len() - 1) as f64);
        let first = position.floor() as usize;
        let next = (first + 1).min(values.len() - 1);
        values[first] + (values[next] - values[first]) * position.fract() as f32
    }

    pub fn peak(&self, from: f64, to: f64) -> f32 {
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

    pub fn detail(&self, samples_per_column: f64) -> (usize, f32) {
        let detail = samples_per_column
            .log2()
            .clamp(0.0, self.levels.len() as f64);
        (detail.floor() as usize, detail.fract() as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::PeakEnvelope;

    #[test]
    fn envelope_interpolates_and_keeps_peaks_in_visible_ranges() {
        let env = PeakEnvelope::new(vec![0.0, 1.0, 0.0, 0.5, 0.0]);
        assert!((env.peak(0.25, 0.40) - 0.40).abs() < 1e-6);
        assert!((env.peak(1.25, 1.40) - 0.75).abs() < 1e-6);
        assert_eq!(env.peak(0.0, 5.0), 1.0);
        assert_eq!(env.peak(2.0, 5.0), 0.5);
        assert_eq!(env.peak(4.0, 5.0), 0.0);
        assert_eq!(env.level(1), &[1.0, 0.5, 0.0]);
        assert_eq!(env.sample(1, 1.0), 0.75);
    }
}
