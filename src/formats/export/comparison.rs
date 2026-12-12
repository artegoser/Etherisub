use crate::{
    formats::{self, Format},
    libass::{self, Renderer},
    model::Project,
};
use anyhow::Result;
use std::path::Path;

pub(crate) struct Comparison {
    pub caption: String,
    pub size: (u32, u32),
    pub panels: [Vec<u8>; 3],
}

fn raster(r: &Renderer, (width, height): (u32, u32)) -> Vec<u8> {
    let mut frame = vec![0; (width * height * 4) as usize];
    if let Some(layer) = r.overlay() {
        for y in 0..layer.height {
            let at = (((layer.y + y) * width + layer.x) * 4) as usize;
            let source = (y * layer.width * 4) as usize;
            let len = (layer.width * 4) as usize;
            frame[at..at + len].copy_from_slice(&layer.bgra[source..source + len]);
        }
    }
    frame
}

fn difference(a: &[u8], b: &[u8]) -> (f64, Vec<u8>) {
    let mut ink = 0;
    let mut changed = 0;
    let mut diff = Vec::with_capacity(a.len());
    for (a, b) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        let mut delta = a[3].abs_diff(b[3]);
        for i in 0..3 {
            let channel = |p: &[u8]| (u16::from(p[i]) * u16::from(p[3]) / 255) as u8;
            delta = delta.max(channel(a).abs_diff(channel(b)));
        }
        ink += usize::from(a[3] > 0 || b[3] > 0);
        changed += usize::from(delta > 8);
        diff.extend_from_slice(&[50, 110, 255, delta.saturating_mul(3)]);
    }
    (100. * changed as f64 / ink.max(1) as f64, diff)
}

/// A small, bounded sample of subtitle pixels, independent of the video background.
pub(super) fn compare(source: &Project, format: Format, path: &Path) -> Result<Comparison> {
    let bytes = std::fs::read(path)?;
    let raw = matches!(format, Format::Ass | Format::Ssa);
    let imported = if raw {
        None
    } else {
        let (p, w) = formats::decode_bytes(format, &bytes)?;
        let (mut p, _) = formats::for_editing(p, w);
        p.fit_video_canvas(source.canvas_size());
        Some(p)
    };
    let [w, h] = source.canvas_size().map(f64::from);
    let ratio = (640. / w).min(360. / h);
    let size = (
        (w * ratio).round().max(1.) as u32,
        (h * ratio).round().max(1.) as u32,
    );
    let mut original = Renderer::new(&[])?;
    let mut exported = Renderer::new(&[])?;
    let cues = source.sorted();
    let mut times = Vec::new();
    for i in 0..7 {
        let cue = cues[i * (cues.len() - 1) / 6];
        times.push(cue.start + (cue.end - cue.start) * [0.15, 0.5, 0.85][i % 3]);
    }
    times.sort_by(f64::total_cmp);
    times.dedup();
    let mut worst = None;
    let mut max = -1.;
    for &at in &times {
        original.render(&libass::snapshot(source, at), at, size)?;
        if let Some(project) = &imported {
            exported.render(&libass::snapshot(project, at), at, size)?;
        } else {
            exported.render_ass(&bytes, at, size)?;
        }
        let a = raster(&original, size);
        let b = raster(&exported, size);
        let (change, diff) = difference(&a, &b);
        if change > max {
            max = change;
            worst = Some(Comparison {
                caption: format!(
                    "{} samples · largest change {change:.1}% of subtitle pixels at {at:.3}s",
                    times.len()
                ),
                size,
                panels: [a, b, diff],
            });
        }
    }
    worst.ok_or_else(|| anyhow::anyhow!("No timed cues"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn compares_visible_pixels_only() {
        let (percent, _) =
            super::difference(&[1, 2, 3, 0, 0, 0, 0, 255], &[10, 90, 220, 0, 0, 0, 0, 255]);
        assert_eq!(percent, 0.);
        assert_eq!(super::difference(&[0, 0, 0, 255], &[0, 0, 0, 0]).0, 100.);
    }
}
