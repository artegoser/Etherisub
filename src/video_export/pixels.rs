use anyhow::{Context, Result};
use ffmpeg_next::{
    self as ff, color, decoder, encoder, ffi, format::Pixel, frame, software::scaling,
};

use crate::libass::{Overlay, Region};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Matrix {
    Bt601,
    Bt709,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct YuvColor {
    matrix: Matrix,
    full_range: bool,
}

impl YuvColor {
    fn from_video(
        format: Pixel,
        space: color::Space,
        range: color::Range,
        transfer: color::TransferCharacteristic,
        default: Option<Self>,
    ) -> Option<Self> {
        use color::{Space, TransferCharacteristic};
        if matches!(
            transfer,
            TransferCharacteristic::SMPTE2084 | TransferCharacteristic::ARIB_STD_B67
        ) {
            return None;
        }
        let matrix = match space {
            Space::BT709 => Matrix::Bt709,
            Space::BT470BG | Space::SMPTE170M => Matrix::Bt601,
            // Preserve the software scaler's default for untagged sources.
            Space::Unspecified => default.map_or(Matrix::Bt601, |color| color.matrix),
            _ => return None,
        };
        let full_range = format == Pixel::YUVJ420P
            || match range {
                color::Range::JPEG => true,
                color::Range::MPEG => false,
                color::Range::Unspecified => default.is_some_and(|color| color.full_range),
            };
        Some(Self { matrix, full_range })
    }

    fn range(self) -> color::Range {
        if self.full_range {
            color::Range::JPEG
        } else {
            color::Range::MPEG
        }
    }

    fn swscale_matrix(self) -> i32 {
        match self.matrix {
            Matrix::Bt601 => ffi::SWS_CS_ITU601 as i32,
            Matrix::Bt709 => ffi::SWS_CS_ITU709 as i32,
        }
    }

    fn coefficients(self) -> [[i32; 3]; 3] {
        let (red, blue): (f64, f64) = match self.matrix {
            Matrix::Bt601 => (0.299, 0.114),
            Matrix::Bt709 => (0.2126, 0.0722),
        };
        let green = 1.0 - red - blue;
        let (y, c) = if self.full_range {
            (1.0, 1.0)
        } else {
            (219.0 / 255.0, 224.0 / 255.0)
        };
        let u = c * 0.5 / (1.0 - blue);
        let v = c * 0.5 / (1.0 - red);
        [
            [red * y, green * y, blue * y],
            [-red * u, -green * u, (1.0 - blue) * u],
            [(1.0 - red) * v, -green * v, -blue * v],
        ]
        .map(|row| row.map(|value| (value * 65_536.0).round() as i32))
    }
}

fn is_yuv420(format: Pixel) -> bool {
    matches!(format, Pixel::YUV420P | Pixel::YUVJ420P | Pixel::NV12)
}

pub(super) struct Frames {
    width: u32,
    height: u32,
    output_format: Pixel,
    color: Option<YuvColor>,
    source_color: Option<YuvColor>,
    source_scale: Option<scaling::Context>,
    rgb_scale: Option<scaling::Context>,
    rgb: frame::Video,
    yuv: frame::Video,
    overlay: Option<Vec<YuvRegion>>,
}

impl Frames {
    pub(super) fn new(
        decoder: &decoder::Video,
        encoder: &mut encoder::video::Video,
        width: u32,
        height: u32,
        output_format: Pixel,
    ) -> Self {
        let color = is_yuv420(decoder.format())
            .then(|| {
                YuvColor::from_video(
                    decoder.format(),
                    decoder.color_space(),
                    decoder.color_range(),
                    decoder.color_transfer_characteristic(),
                    None,
                )
            })
            .flatten();
        if let Some(color) = color {
            encoder.set_colorspace(decoder.color_space());
            encoder.set_color_range(color.range());
            encoder.set_color_primaries(decoder.color_primaries());
            encoder.set_color_transfer_characteristic(decoder.color_transfer_characteristic());
        }
        Self {
            width,
            height,
            output_format,
            color,
            source_color: None,
            source_scale: None,
            rgb_scale: None,
            rgb: frame::Video::empty(),
            yuv: frame::Video::empty(),
            overlay: None,
        }
    }

    pub(super) fn convert(
        &mut self,
        source: &frame::Video,
        overlay: Option<&Overlay>,
        overlay_changed: bool,
    ) -> Result<&mut frame::Video> {
        if overlay_changed {
            self.overlay = None;
        }
        let source_color = self.color.and_then(|color| {
            YuvColor::from_video(
                source.format(),
                source.color_space(),
                source.color_range(),
                source.color_transfer_characteristic(),
                Some(color),
            )
        });
        let native =
            is_yuv420(source.format()) && self.color.is_some() && self.color == source_color;
        let intermediate = if native {
            self.output_format
        } else {
            Pixel::BGRA
        };
        if self.source_scale.as_ref().is_none_or(|scale| {
            let input = scale.input();
            input.format != source.format()
                || input.width != source.width()
                || input.height != source.height()
                || scale.output().format != intermediate
                || self.source_color != source_color
        }) {
            let mut scaler = scaling::Context::get(
                source.format(),
                source.width(),
                source.height(),
                intermediate,
                self.width,
                self.height,
                scaling::Flags::BICUBIC,
            )?;
            if let Some(color) = source_color.or(self.color) {
                set_scaler_color(&mut scaler, color)?;
            }
            self.source_scale = Some(scaler);
            self.source_color = source_color;
        }
        // The encoder can retain a reference after submission. A new frame
        // avoids copying pixels that the scaler is about to overwrite.
        // SAFETY: The owned AVFrame stays valid during the writability check.
        if unsafe { ffi::av_frame_is_writable(self.yuv.as_mut_ptr()) } == 0 {
            self.yuv = frame::Video::empty();
        }
        let scaler = self
            .source_scale
            .as_mut()
            .expect("configured source scaler");
        if native {
            scaler.run(source, &mut self.yuv)?;
            if let Some(overlay) = overlay {
                let color = self.color.expect("known YUV colors");
                let regions = self.overlay.get_or_insert_with(|| {
                    overlay
                        .regions()
                        .map(|region| YuvRegion::new(overlay, region, color))
                        .collect()
                });
                for region in regions {
                    region.blend(&mut self.yuv);
                }
            }
        } else {
            scaler.run(source, &mut self.rgb)?;
            if let Some(overlay) = overlay {
                let stride = self.rgb.stride(0);
                overlay.blend_onto(self.rgb.data_mut(0), stride);
            }
            if self.rgb_scale.is_none() {
                let mut scaler = scaling::Context::get(
                    Pixel::BGRA,
                    self.width,
                    self.height,
                    self.output_format,
                    self.width,
                    self.height,
                    scaling::Flags::BILINEAR,
                )?;
                if let Some(color) = self.color {
                    set_scaler_color(&mut scaler, color)?;
                }
                self.rgb_scale = Some(scaler);
            }
            self.rgb_scale
                .as_mut()
                .expect("configured RGB scaler")
                .run(&self.rgb, &mut self.yuv)?;
        }
        if let Some(color) = self.color {
            self.yuv.set_color_range(color.range());
        }
        Ok(&mut self.yuv)
    }
}

fn set_scaler_color(scaler: &mut scaling::Context, color: YuvColor) -> Result<()> {
    // SAFETY: FFmpeg provides the constant coefficient table and the scaler
    // owns its context throughout the call.
    let result = unsafe {
        let table = ffi::sws_getCoefficients(color.swscale_matrix());
        let range = i32::from(color.full_range);
        ffi::sws_setColorspaceDetails(
            scaler.as_mut_ptr(),
            table,
            range,
            table,
            range,
            0,
            1 << 16,
            1 << 16,
        )
    };
    if result < 0 {
        return Err(ff::Error::from(result)).context("Configure export color conversion");
    }
    Ok(())
}

#[derive(Clone, Copy, Default)]
struct Chroma {
    u: u32,
    v: u32,
    alpha: u32,
}

struct YuvRegion {
    x: usize,
    y: usize,
    width: usize,
    chroma_width: usize,
    luma: Vec<[u8; 2]>,
    chroma: Vec<Chroma>,
}

impl YuvRegion {
    fn new(overlay: &Overlay, region: Region, color: YuvColor) -> Self {
        let (x, y) = (region.left, region.top);
        let (width, height) = (region.right - x, region.bottom - y);
        let (x_phase, y_phase) = (x % 2, y % 2);
        let chroma_width = (x_phase + width).div_ceil(2);
        let chroma_height = (y_phase + height).div_ceil(2);
        let mut luma = Vec::with_capacity(width * height);
        let mut chroma = vec![Chroma::default(); chroma_width * chroma_height];
        let coeff = color.coefficients();
        let y_offset = if color.full_range { 0 } else { 16 };
        for (row, pixels) in overlay.rows(region).enumerate() {
            let chroma_row = (y_phase + row) / 2 * chroma_width;
            for (column, &[b, g, r, a]) in pixels.iter().enumerate() {
                if a == 0 {
                    luma.push([0, 0]);
                    continue;
                }
                let rgb = [i32::from(r), i32::from(g), i32::from(b)];
                let component = |row: [i32; 3], offset: i32| {
                    let weighted = row[0] * rgb[0] + row[1] * rgb[1] + row[2] * rgb[2];
                    (((weighted + 32_768) >> 16) + offset).clamp(0, 255) as u8
                };
                luma.push([component(coeff[0], y_offset), a]);
                let sample = &mut chroma[chroma_row + (x_phase + column) / 2];
                let alpha = u32::from(a);
                sample.alpha += alpha;
                sample.u += alpha * u32::from(component(coeff[1], 128));
                sample.v += alpha * u32::from(component(coeff[2], 128));
            }
        }
        Self {
            x,
            y,
            width,
            chroma_width,
            luma,
            chroma,
        }
    }

    fn blend(&self, frame: &mut frame::Video) {
        let stride = frame.stride(0);
        let y = frame.data_mut(0);
        for (row, samples) in self.luma.chunks_exact(self.width).enumerate() {
            let start = (self.y + row) * stride + self.x;
            for (dst, &[value, alpha]) in y[start..start + self.width].iter_mut().zip(samples) {
                if alpha != 0 {
                    let alpha = u32::from(alpha);
                    *dst = blend::<255>(*dst, u32::from(value) * alpha, alpha);
                }
            }
        }
        if frame.format() == Pixel::NV12 {
            let stride = frame.stride(1);
            let uv = frame.data_mut(1);
            for (row, samples) in self.chroma.chunks_exact(self.chroma_width).enumerate() {
                let start = (self.y / 2 + row) * stride + (self.x / 2) * 2;
                let uv = &mut uv[start..start + self.chroma_width * 2];
                for (pair, sample) in uv.as_chunks_mut::<2>().0.iter_mut().zip(samples) {
                    if sample.alpha != 0 {
                        pair[0] = blend::<1020>(pair[0], sample.u, sample.alpha);
                        pair[1] = blend::<1020>(pair[1], sample.v, sample.alpha);
                    }
                }
            }
        } else {
            for plane in 1..=2 {
                let stride = frame.stride(plane);
                let data = frame.data_mut(plane);
                for (row, samples) in self.chroma.chunks_exact(self.chroma_width).enumerate() {
                    let start = (self.y / 2 + row) * stride + self.x / 2;
                    for (dst, sample) in data[start..start + self.chroma_width]
                        .iter_mut()
                        .zip(samples)
                    {
                        if sample.alpha != 0 {
                            let value = if plane == 1 { sample.u } else { sample.v };
                            *dst = blend::<1020>(*dst, value, sample.alpha);
                        }
                    }
                }
            }
        }
    }
}

// For chroma, the overlay contribution is summed across the whole 2×2 block.
fn blend<const SCALE: u32>(background: u8, overlay: u32, alpha: u32) -> u8 {
    ((u32::from(background) * (SCALE - alpha) + overlay + SCALE / 2) / SCALE) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_overlay_coordinates_only_blend_the_covered_luma_and_chroma() {
        let overlay = Overlay {
            bgra: vec![0, 0, 255, 255, 0, 255, 0, 0],
            x: 3,
            y: 1,
            width: 2,
            height: 1,
            ink_bands: Vec::new(),
            coverage: None,
        };
        let color = YuvColor {
            matrix: Matrix::Bt709,
            full_range: false,
        };
        let overlay = YuvRegion::new(&overlay, overlay.regions().next().unwrap(), color);
        for format in [Pixel::NV12, Pixel::YUV420P] {
            let mut frame = frame::Video::new(format, 8, 4);
            for plane in 0..frame.planes() {
                frame
                    .data_mut(plane)
                    .fill(if plane == 0 { 40 } else { 128 });
            }
            overlay.blend(&mut frame);

            let mut expected_y = vec![40; frame.data(0).len()];
            expected_y[frame.stride(0) + 3] = 63;
            assert_eq!(frame.data(0), expected_y);
            if format == Pixel::NV12 {
                let mut expected_uv = vec![128; frame.data(1).len()];
                expected_uv[2..4].copy_from_slice(&[122, 156]);
                assert_eq!(frame.data(1), expected_uv);
            } else {
                let mut expected_u = vec![128; frame.data(1).len()];
                let mut expected_v = vec![128; frame.data(2).len()];
                expected_u[1] = 122;
                expected_v[1] = 156;
                assert_eq!(frame.data(1), expected_u);
                assert_eq!(frame.data(2), expected_v);
            }
        }
    }

    #[test]
    fn subtitle_colors_follow_the_video_matrix_and_range() {
        let overlay = Overlay {
            bgra: vec![0, 0, 255, 255, 0, 0, 0, 255],
            x: 0,
            y: 0,
            width: 2,
            height: 1,
            ink_bands: Vec::new(),
            coverage: None,
        };
        let color = |matrix, full_range| {
            YuvRegion::new(
                &overlay,
                overlay.regions().next().unwrap(),
                YuvColor { matrix, full_range },
            )
        };
        assert_eq!(color(Matrix::Bt601, false).luma, [[81, 255], [16, 255]]);
        assert_eq!(color(Matrix::Bt709, false).luma, [[63, 255], [16, 255]]);
        assert_eq!(color(Matrix::Bt709, true).luma, [[54, 255], [0, 255]]);
    }
}
