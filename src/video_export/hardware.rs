use std::ptr;

use anyhow::{Context, Result, ensure};
use ffmpeg_next::{self as ff, encoder, ffi as raw, format::Pixel};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Backend {
    Cpu,
    X264,
    Vaapi,
    VideoToolbox,
    MediaFoundation,
    Nvenc,
}

impl Backend {
    pub fn label(self) -> &'static str {
        match self {
            Self::X264 => "CPU · H.264 (x264)",
            Self::Cpu => "CPU · MPEG-4",
            Self::Vaapi => "GPU · H.264 (VA-API)",
            Self::VideoToolbox => "GPU · H.264 (VideoToolbox)",
            Self::MediaFoundation => "GPU · H.264 (Media Foundation)",
            Self::Nvenc => "GPU · H.264 (NVENC)",
        }
    }

    fn codec_name(self) -> &'static str {
        match self {
            Self::Cpu => "mpeg4",
            Self::X264 => "libx264",
            Self::Vaapi => "h264_vaapi",
            Self::VideoToolbox => "h264_videotoolbox",
            Self::MediaFoundation => "h264_mf",
            Self::Nvenc => "h264_nvenc",
        }
    }

    pub(super) fn codec(self) -> Option<ff::Codec> {
        encoder::find_by_name(self.codec_name())
    }

    pub(super) fn input_format(self) -> Pixel {
        if matches!(self, Self::Cpu | Self::X264) {
            Pixel::YUV420P
        } else {
            Pixel::NV12
        }
    }
}

pub(super) fn candidates(platform: &str) -> &'static [Backend] {
    match platform {
        "linux" => &[Backend::Vaapi, Backend::Nvenc],
        "macos" => &[Backend::VideoToolbox],
        "windows" => &[Backend::MediaFoundation, Backend::Nvenc],
        _ => &[],
    }
}

pub(super) fn open(
    backend: Backend,
    mut encoder: encoder::video::Video,
    codec: ff::Codec,
    quality: u8,
    fps: f64,
) -> Result<encoder::video::Encoder> {
    encoder.set_format(backend.input_format());
    encoder.set_max_b_frames(0);
    let mut options = ff::Dictionary::new();
    let qp = (16 + 2 * u32::from(quality)).min(51).to_string();
    match backend {
        Backend::Vaapi => {
            encoder.set_format(Pixel::VAAPI);
            attach_frames(&mut encoder)?;
            options.set("rc_mode", "CQP");
            options.set("qp", &qp);
        }
        Backend::Nvenc => {
            options.set("rc", "constqp");
            options.set("qp", &qp);
        }
        Backend::VideoToolbox | Backend::MediaFoundation => {
            let bits_per_pixel = 0.14 / (f64::from(quality) / 4.0).sqrt();
            let pixels = f64::from(encoder.width()) * f64::from(encoder.height());
            let bit_rate = (pixels * fps * bits_per_pixel).clamp(128_000.0, 100_000_000.0);
            encoder.set_bit_rate(bit_rate as usize);
            if backend == Backend::VideoToolbox {
                options.set("allow_sw", "0");
            } else {
                options.set("hw_encoding", "1");
            }
        }
        Backend::Cpu | Backend::X264 => unreachable!("Software encoding is configured separately"),
    }
    encoder
        .open_as_with(codec, options)
        .with_context(|| format!("Open {}", backend.codec_name()))
}

fn attach_frames(encoder: &mut encoder::video::Video) -> Result<()> {
    // SAFETY: The unopened encoder takes ownership of the frame context. Its
    // reference keeps the device alive after the temporary reference is released.
    unsafe {
        let mut device = ptr::null_mut();
        check(raw::av_hwdevice_ctx_create(
            &mut device,
            raw::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
            ptr::null(),
            ptr::null_mut(),
            0,
        ))
        .context("Open VA-API render device")?;
        let frames = raw::av_hwframe_ctx_alloc(device);
        raw::av_buffer_unref(&mut device);
        ensure!(!frames.is_null(), "Allocate VA-API frame context");

        let context = encoder.as_mut_ptr();
        (*context).hw_frames_ctx = frames;
        let config = (*frames).data.cast::<raw::AVHWFramesContext>();
        (*config).format = raw::AVPixelFormat::AV_PIX_FMT_VAAPI;
        (*config).sw_format = raw::AVPixelFormat::AV_PIX_FMT_NV12;
        (*config).width = (*context).width;
        (*config).height = (*context).height;
        check(raw::av_hwframe_ctx_init(frames)).context("Initialize VA-API frame pool")
    }
}

pub(super) fn upload(
    encoder: &ff::encoder::video::Encoder,
    frame: &ff::frame::Video,
) -> Result<ff::frame::Video> {
    let mut surface = ff::frame::Video::empty();
    // SAFETY: The VA-API encoder owns a live frame context. Both frames remain
    // valid during transfer and the returned frame owns its surface reference.
    unsafe {
        check(raw::av_hwframe_get_buffer(
            (*encoder.as_ptr()).hw_frames_ctx,
            surface.as_mut_ptr(),
            0,
        ))
        .context("Allocate VA-API surface")?;
        check(raw::av_hwframe_transfer_data(
            surface.as_mut_ptr(),
            frame.as_ptr(),
            0,
        ))
        .context("Upload video frame to GPU")?;
    }
    surface.set_pts(frame.pts());
    Ok(surface)
}

fn check(code: i32) -> Result<(), ff::Error> {
    if code < 0 {
        Err(ff::Error::from(code))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_encoder_order_prefers_native_hardware() {
        assert_eq!(candidates("linux"), [Backend::Vaapi, Backend::Nvenc]);
        assert_eq!(candidates("macos"), [Backend::VideoToolbox]);
        assert_eq!(
            candidates("windows"),
            [Backend::MediaFoundation, Backend::Nvenc]
        );
        assert!(candidates("freebsd").is_empty());
        assert_eq!(Backend::VideoToolbox.codec_name(), "h264_videotoolbox");
        assert_eq!(Backend::MediaFoundation.codec_name(), "h264_mf");
        assert_eq!(Backend::Nvenc.codec_name(), "h264_nvenc");
    }
}
